//! The Sound page's doors: each output with the sound it gets, a device's choices, and the AutoEQ
//! browser. Choices go through the core's `device_*` calls, as Android's `DeviceSound`.

use std::ffi::c_char;

use nori_core::profiles::{device_rows, output_port, sheet, ChoiceKind, OutputPort};
use nori_core::client::{Client, NetResult};
use nori_core::settings::SoundError;
use nori_core::transport::{block_on, NetError};
use nori_core::{AutoEqEntry, Core};
use serde_json::{json, Value};

use crate::pages::{action, owned};
use crate::output::route_key;
use crate::session::{c_text, server, with_session};

/// AutoEQ curves a device's sheet offers.
const SHEET_CURVES: u32 = 5;

fn port_code(p: OutputPort) -> i32 {
    match p {
        OutputPort::Speaker => 0,
        OutputPort::Wired => 1,
        OutputPort::Usb => 2,
        OutputPort::Bluetooth => 3,
        OutputPort::Other => 4,
    }
}

fn choice_code(c: ChoiceKind) -> i32 {
    match c {
        ChoiceKind::Automatic => 0,
        ChoiceKind::Quiet => 1,
        ChoiceKind::Flat => 2,
        ChoiceKind::Profile => 3,
        ChoiceKind::Bypass => 4,
    }
}

fn choice_of(code: i32) -> Option<ChoiceKind> {
    Some(match code {
        0 => ChoiceKind::Automatic,
        1 => ChoiceKind::Quiet,
        2 => ChoiceKind::Flat,
        3 => ChoiceKind::Profile,
        4 => ChoiceKind::Bypass,
        _ => return None,
    })
}

fn entry_json(e: &AutoEqEntry) -> Value {
    json!({ "name": e.name, "source": e.source, "form": e.form, "target": e.target, "path": e.path })
}

/// The outputs seen (the speaker always), the current one and every output something was chosen for.
fn devices_json(core: &Core, current: &str) -> Value {
    let profiles = core.profiles().unwrap_or_default();
    let quiet = core.device_quiet();
    let mut known = nori_core::outputs::outputs_known(core.session.settings.clone());
    known.extend(profiles.iter().flat_map(|p| p.outputs.iter().cloned()));
    known.extend(quiet.iter().cloned());
    let rows = device_rows(known, current.to_string(), profiles, quiet);
    Value::Array(
        rows.iter()
            .map(|r| {
                json!({
                    "output": r.output, "port": port_code(r.port), "name": r.name, "current": r.current,
                    "choice": choice_code(r.choice), "profile": r.profile,
                })
            })
            .collect(),
    )
}

/// What `output`'s sheet offers: saved profiles, AutoEQ curves its name points at, and whether it can
/// be taken out of the list.
fn sheet_json(core: &Core, output: &str, current: &str) -> Value {
    let names: Vec<String> = core
        .profiles()
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.name)
        .collect();
    let s = sheet(output, output == current, &names);
    let curves = core.autoeq_for_output(output.to_string(), SHEET_CURVES);
    json!({
        "port": port_code(output_port(output.to_string())),
        "profiles": s.profiles,
        "forget": s.can_forget,
        "curves": curves.iter().map(entry_json).collect::<Vec<_>>(),
    })
}

fn browse_json(core: &Core, query: String) -> Value {
    let found = core.autoeq_browse(query);
    json!({
        "short": found.too_short,
        "count": core.autoeq_count().unwrap_or(0),
        "hits": found.hits.iter().map(entry_json).collect::<Vec<_>>(),
    })
}

const ERROR_NO_FILTERS: i32 = 19;

/// The action's value is true when applied and false when AutoEQ has no curve for the entry.
fn fetched(result: NetResult<Option<String>>, apply: impl FnOnce(String) -> Option<Result<(), SoundError>>) -> *mut c_char {
    match result {
        Ok(Some(text)) => match apply(text) {
            Some(Ok(())) => action(Ok(true)),
            Some(Err(SoundError::NoFilters)) => owned(&json!({ "error": ERROR_NO_FILTERS })),
            Some(Err(SoundError::Db(reason))) => action(Err::<bool, _>(NetError::Db { reason })),
            None => std::ptr::null_mut(),
        },
        Ok(None) => action(Ok(false)),
        Err(error) => action(Err::<bool, _>(error)),
    }
}

/// # Safety
/// Every pointer is NUL-terminated UTF-8.
unsafe fn entry_of(
    name: *const c_char,
    source: *const c_char,
    form: *const c_char,
    target: *const c_char,
    path: *const c_char,
) -> AutoEqEntry {
    AutoEqEntry {
        name: c_text(name),
        source: c_text(source),
        form: c_text(form),
        target: c_text(target),
        path: c_text(path),
    }
}

/// The player's output button for the output playing now (`outputs::output_look`), as JSON to free:
/// `{glyph, port, name}`, `glyph` 0 this device's speaker, 1 headphones, 2 Bluetooth, 3 anything else;
/// `port` as the Sound page codes it; `name` the device's own, when it gave one.
#[no_mangle]
pub extern "C" fn nori_ios_output_look() -> *mut c_char {
    nori_core::door::door(|| {
        owned(&output_look_json(&route_key()))
    })
}

fn output_look_json(output: &str) -> Value {
    use nori_core::outputs::{output_look, OutputGlyph};
    let o = output_look(output.to_string());
    let glyph = match o.glyph {
        OutputGlyph::Phone => 0,
        OutputGlyph::Headphones => 1,
        OutputGlyph::Bluetooth => 2,
        OutputGlyph::Cast => 3,
    };
    json!({ "glyph": glyph, "port": port_code(o.port), "name": o.name })
}

/// The outputs and the sound each gets, as JSON to free:
/// `{current, rows: [{output, port, name, current, choice, profile}]}`.
#[no_mangle]
pub extern "C" fn nori_ios_devices() -> *mut c_char {
    nori_core::door::door(|| {
        let current = route_key();
        with_session(|s| owned(&json!({ "current": current, "rows": devices_json(&s.core, &current) })))
            .unwrap_or(std::ptr::null_mut())
    })
}

/// `output`'s choices, as JSON to free: `{port, profiles, forget, curves}`.
///
/// # Safety
/// `output` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_device_sheet(output: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let output = c_text(output);
        let current = route_key();
        with_session(|s| owned(&sheet_json(&s.core, &output, &current))).unwrap_or(std::ptr::null_mut())
    })
}

/// Gives `output` choice `choice` (`profile` names a saved profile for choice 3); loaded at once when it
/// is the output playing. 1 when kept.
///
/// # Safety
/// Both strings are NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_device_assign(
    output: *const c_char,
    choice: i32,
    profile: *const c_char,
) -> i32 {
    nori_core::door::door(|| {
        let Some(choice) = choice_of(choice) else { return 0 };
        let (output, profile) = (c_text(output), c_text(profile));
        let live = output == route_key();
        with_session(|s| match s.core.device_assign(output.clone(), choice, profile, live) {
            Ok(effect) => {
                s.device_effect(&output, effect);
                1
            }
            Err(_) => 0,
        })
        .unwrap_or(0)
    })
}

/// Fetches AutoEQ curve (name, source, form, target, path) and saves it as `output`'s own sound,
/// loaded at once when it is the output playing. Blocks on the network: call it off the main thread.
/// The action value says whether a curve was applied.
///
/// # Safety
/// Every string is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_device_adopt(
    output: *const c_char,
    name: *const c_char,
    source: *const c_char,
    form: *const c_char,
    target: *const c_char,
    path: *const c_char,
) -> *mut c_char {
    nori_core::door::door(|| {
        let output = c_text(output);
        let entry = unsafe { entry_of(name, source, form, target, path) };
        pick_curve(output, entry.name.clone(), route_key, |client| block_on(client.autoeq_curve(entry)))
    })
}

pub(crate) fn pick_curve(output: String, name: String, route: impl Fn() -> String, fetch: impl FnOnce(&Client) -> NetResult<Option<String>>) -> *mut c_char {
    // Keep the originating session, even if the user reopens while the request is away.
    with_session(|s| {
        let Some(arrival) = s.core.output_arrival() else { return std::ptr::null_mut() };
        let live = output == route();
        fetched(fetch(&s.client), |text| {
            // The system can switch routes before the engine receives its device command.
            if live && output != route() {
                return None;
            }
            s.adopt_curve(output, name, text, live.then_some(&arrival))
        })
    }).unwrap_or(std::ptr::null_mut())
}

/// Takes `output` out of the list with whatever was chosen for it.
///
/// # Safety
/// `output` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_device_forget(output: *const c_char) {
    nori_core::door::door(|| {
        let output = c_text(output);
        with_session(|s| {
            let effect = s.core.device_forget(output.clone());
            s.device_effect(&output, effect);
        });
    })
}

/// Answer the [`crate::session::REPORT_CURVE`] for this arrival. The session fetches offers asynchronously.
#[no_mangle]
pub extern "C" fn nori_ios_curve_answer(arrival: u64) {
    nori_core::door::door(|| {
        with_session(|s| s.curve_answer(arrival));
    })
}

/// The yes to the last [`crate::session::REPORT_ANALYSIS_OFFER`]: the downloads are read back, under the
/// Downloads page's progress.
#[no_mangle]
pub extern "C" fn nori_ios_analyse_downloads() {
    nori_core::door::door(|| {
        with_session(|s| s.analyse_downloads());
    })
}

/// The AutoEQ list's hits for `query`, as JSON to free: `{short, count, hits}`.
///
/// # Safety
/// `query` is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_autoeq_browse(query: *const c_char) -> *mut c_char {
    nori_core::door::door(|| {
        let query = c_text(query);
        with_session(|s| owned(&browse_json(&s.core, query))).unwrap_or(std::ptr::null_mut())
    })
}

/// Downloads the AutoEQ list now. Blocks on the network. The action's value is the count kept.
#[no_mangle]
pub extern "C" fn nori_ios_autoeq_update() -> *mut c_char {
    nori_core::door::door(|| {
        let Some((client, core)) = server() else { return std::ptr::null_mut() };
        action(block_on(client.autoeq_update(true, false)).and_then(|count| match count {
            Some(n) => Ok(n),
            // An update is already running.
            None => core.autoeq_count().map_err(Into::into),
        }))
    })
}

/// Fetches an AutoEQ curve and applies it to the current sound. Blocks on the network.
/// The action value says whether a curve was applied.
///
/// # Safety
/// Every string is NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_autoeq_apply(
    name: *const c_char,
    source: *const c_char,
    form: *const c_char,
    target: *const c_char,
    path: *const c_char,
) -> *mut c_char {
    nori_core::door::door(|| {
        let entry = unsafe { entry_of(name, source, form, target, path) };
        apply_curve(route_key, |client| block_on(client.autoeq_curve(entry)))
    })
}

pub(crate) fn apply_curve(route: impl Fn() -> String, fetch: impl FnOnce(&Client) -> NetResult<Option<String>>) -> *mut c_char {
    // Keep the originating session and route, even if the user switches outputs or reopens while the request is away.
    with_session(|s| {
        let Some(arrival) = s.core.output_arrival() else { return std::ptr::null_mut() };
        let output = route();
        fetched(fetch(&s.client), |text| {
            // The system can switch routes before the engine receives its device command.
            if output != route() {
                return None;
            }
            s.import_curve_for(&arrival, text)
        })
    }).unwrap_or(std::ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_core::SoundProfile;

    const BUDS: &str = "Bluetooth: Buds";
    const WIRED: &str = "Wired headphones";
    const SPEAKER: &str = "Phone speaker";

    fn core() -> std::sync::Arc<Core> {
        Core::new(String::new(), "t".into(), Default::default()).unwrap()
    }

    #[test]
    fn the_output_button_names_what_plays() {
        let look = |o: &str| {
            let v = output_look_json(o);
            (v["glyph"].as_i64().unwrap(), v["port"].as_i64().unwrap(), v["name"].as_str().map(str::to_string))
        };
        assert_eq!(look(SPEAKER), (0, 0, None));
        assert_eq!(look(WIRED), (1, 1, None));
        assert_eq!(look(BUDS), (2, 3, Some("Buds".into())));
        assert_eq!(look("AirPlay TV").0, 3);
    }

    #[test]
    fn the_list_holds_the_speaker_the_current_output_and_every_bound_one() {
        let core = core();
        core.profile_save(SoundProfile {
            name: "Warm".into(),
            json: "{}".into(),
            outputs: vec![BUDS.into()],
        })
        .unwrap();
        let rows = devices_json(&core, WIRED);
        let outputs: Vec<&str> = rows.as_array().unwrap().iter().map(|r| r["output"].as_str().unwrap()).collect();
        assert_eq!(outputs.len(), 3, "{rows}");
        for o in [SPEAKER, WIRED, BUDS] {
            assert!(outputs.contains(&o), "{o} missing from {rows}");
        }
        let buds = rows.as_array().unwrap().iter().find(|r| r["output"] == BUDS).unwrap();
        assert_eq!((buds["port"].as_i64(), buds["name"].as_str()), (Some(3), Some("Buds")));
        assert_eq!((buds["choice"].as_i64(), buds["profile"].as_str()), (Some(3), Some("Warm")));
        let wired = rows.as_array().unwrap().iter().find(|r| r["output"] == WIRED).unwrap();
        assert_eq!((wired["current"].as_bool(), wired["choice"].as_i64()), (Some(true), Some(0)));
    }

    #[test]
    fn only_a_device_not_playing_and_not_the_speaker_can_be_forgotten() {
        let core = core();
        assert_eq!(sheet_json(&core, BUDS, WIRED)["forget"], true);
        assert_eq!(sheet_json(&core, BUDS, BUDS)["forget"], false);
        assert_eq!(sheet_json(&core, SPEAKER, WIRED)["forget"], false);
    }

    #[test]
    fn a_one_letter_query_is_too_short_to_search() {
        let core = core();
        assert_eq!(browse_json(&core, "a".into())["short"], true);
        assert_eq!(browse_json(&core, "hd".into())["short"], false);
    }

    #[test]
    fn choice_codes_round_trip_and_unknown_codes_are_refused() {
        // The choices in nori_ios.h must agree in both directions.
        for (code, choice) in [(0, ChoiceKind::Automatic), (1, ChoiceKind::Quiet), (2, ChoiceKind::Flat), (3, ChoiceKind::Profile), (4, ChoiceKind::Bypass)] {
            assert_eq!(choice_code(choice), code);
            assert_eq!(choice_of(code), Some(choice));
        }
        assert_eq!(choice_of(9), None);
    }

    #[test]
    fn missing_curves_and_failed_curves_have_different_answers() {
        fn answer(p: *mut c_char) -> Value {
            let v = serde_json::from_str(&c_text(p)).unwrap();
            unsafe { crate::nori_ios_free(p) };
            v
        }
        assert_eq!(answer(fetched(Ok(Some("x".into())), |_| Some(Ok(()))))["value"], true);
        assert_eq!(answer(fetched(Ok(None), |_| unreachable!()))["value"], false);
        let invalid = answer(fetched(Ok(Some("x".into())), |_| Some(Err(SoundError::NoFilters))));
        assert_eq!(invalid["error"], ERROR_NO_FILTERS);
        let denied = answer(fetched(Err(NetError::Http { status: 403 }), |_| unreachable!()));
        assert_eq!(denied["error"], crate::account::LOGIN_HTTP);
        assert_eq!(denied["detail"], "HTTP 403 (access denied)");
    }
}

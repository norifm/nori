//! How a running jam looks and behaves: its row in the devices, who waits over the window, the invite and the
//! jam's dialog. `pictures` keeps each under `NORI_DESKTOP_SHOTS`.

use std::time::Duration;

use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, ModelRc, VecModel};

use nori_core::remote::JamCall;

use super::search_tests::{rig, Rig};
use crate::{AppWindow, Jam, JamAsk, JamPage, JamPerson, Panel, SongRow, View};

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

fn person(name: &str, admin: bool) -> JamPerson {
    JamPerson { id: name.into(), name: name.into(), initial: name[..1].into(), role: if admin { "Admin" } else { "Guest" }.into(), admin }
}

/// A window with the devices in its panel, as wide as asked.
fn jam_rig(width: f32, height: f32, night: bool) -> Rig {
    let r = rig(width, height, night);
    let ui = &r.ui;
    crate::words::bind(ui.global::<crate::L10n>());
    ui.set_view(View::Home);
    r.top.set_view(View::Home);
    ui.set_devices_on(true);
    let rows = (0..12).map(|i| SongRow { index: i, title: format!("Song number {}", i + 1).into(), artist: "Alpha Waves".into(), playing: i == 0, ..Default::default() });
    ui.set_queue(model(rows.collect()));
    ui.set_queue_playing(0);
    ui.set_queue_from("First Light".into());
    ui.set_queue_clearable(true);
    let link = "https://app.norifm.com/jam#s=https%3A%2F%2Fsync.norifm.com&k=P_EkwURwqAQV7T5Khr53i2Xa8iX999r-kHZvz8bnoQQ&h=t5QUp-VDrNGveXbeYYabcdefgh";
    let jam = ui.global::<Jam>();
    jam.set_on(true);
    jam.set_link(link.into());
    jam.set_qr(crate::jam::qr(link));
    jam.set_along(true);
    jam.set_remote_songs_offered(true);
    ui.set_devices(model(vec![crate::DeviceRow { name: "This computer".into(), active: true, ..Default::default() }]));
    ui.set_inspector(Panel::Devices);
    // The test backend draws the top pill in a second window. Keep it beside the sidebar.
    let page = width - ui.get_dock_w();
    let w = (page - 32.).clamp(200., 1040.);
    ui.global::<crate::Chrome>().set_top_w(w);
    ui.global::<crate::Chrome>().set_top_x((page - w) / 2.);
    r.top.window().set_size(slint::LogicalSize::new(w, 48.));
    r.top.set_room(w);
    r
}

fn join(ui: &AppWindow, n: usize) {
    let people = [person("Ana", false), person("Dee", true), person("Gustaw", false), person("Magda", false), person("Olek", false)];
    let jam = ui.global::<Jam>();
    jam.set_people(model(people[..n].to_vec()));
    jam.set_listening(crate::words::jam_listening(n).into());
}

fn ask(ui: &AppWindow) {
    let asks = [("1", "Wish", "Asked by Ana", ""), ("2", "Blue in Green", "Asked by Gustaw", "Downloaded to your server if accepted")];
    ui.global::<Jam>().set_asks(model(asks.iter().map(|a| JamAsk { request: a.0.into(), title: a.1.into(), line: a.2.into(), note: a.3.into(), art: "".into() }).collect()));
}

fn knock(ui: &AppWindow) {
    let mut who = person("Magda", false);
    who.role = "Magda wants to join".into();
    ui.global::<Jam>().set_knocking(model(vec![who]));
}

fn magda() -> JamCall {
    JamCall::Knock { member: "magda".into(), name: "Magda".into() }
}

fn wish(provider: bool) -> JamCall {
    JamCall::Song { request: 7, name: "Ana".into(), title: "Wish".into(), cover: Some("al-1".into()), provider }
}

/// `calls` wait, `first` before the others.
fn call(ui: &AppWindow, first: &JamCall, calls: i32) {
    let jam = ui.global::<Jam>();
    jam.set_call(crate::jam::call(first));
    jam.set_calls(calls);
}

fn click(r: &Rig, label: &str) {
    let e = ElementHandle::find_by_accessible_label(&r.ui, label).find(|e| e.size().width > 0.0 && e.size().height > 0.0).unwrap_or_else(|| panic!("no {label}"));
    let (at, size) = (e.absolute_position(), e.size());
    super::tests::press(r.ui.window(), at.x + size.width / 2.0, at.y + size.height / 2.0, slint::platform::PointerEventButton::Left);
}

fn shown(r: &Rig, label: &str) -> bool {
    ElementHandle::find_by_accessible_label(&r.ui, label).any(|e| e.size().width > 0.0 && e.size().height > 0.0)
}

/// Where `label` stands and how large it is.
fn place(r: &Rig, label: &str) -> (f32, f32, f32, f32) {
    let e = ElementHandle::find_by_accessible_label(&r.ui, label).find(|e| e.size().width > 0.0).unwrap_or_else(|| panic!("no {label}"));
    (e.absolute_position().x, e.absolute_position().y, e.size().width, e.size().height)
}

fn step(r: &Rig, ms: u64) {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
    slint::platform::update_timers_and_animations();
    r.ui.window().take_snapshot().unwrap();
}

#[test]
fn the_jam_is_in_the_devices_and_not_in_the_queue() {
    let r = jam_rig(700.0, 760.0, false);
    let jam = r.ui.global::<Jam>();
    r.ui.set_inspector(Panel::Queue);
    r.settle();
    let alone = place(&r, "Song number 1").1;
    jam.set_hosting(true);
    r.settle();
    assert!(!shown(&r, "Your Jam"));
    assert_eq!(place(&r, "Song number 1").1, alone);
    r.ui.set_inspector(Panel::Devices);
    r.settle();
    assert!(shown(&r, "Your Jam"));
    // Its invite and its settings open over the window.
    for open in ["Invite", "More"] {
        click(&r, open);
        r.settle();
        assert!(jam.get_page() != JamPage::None && r.ui.get_dialog_open());
        r.ui.invoke_close_dialogs();
        r.settle();
        assert!(jam.get_page() == JamPage::None && !r.ui.get_dialog_open());
    }
}

#[test]
fn everything_of_the_jam_is_reached_from_its_dialog() {
    use std::{cell::RefCell, rc::Rc};
    let r = jam_rig(700.0, 1000.0, false);
    let jam = r.ui.global::<Jam>();
    jam.set_hosting(true);
    join(&r.ui, 1);
    ask(&r.ui);
    knock(&r.ui);
    let said = Rc::new(RefCell::new(Vec::<String>::new()));
    macro_rules! note {
        ($($on:ident ( $($a:ident),* ) $name:literal),* $(,)?) => { $({
            let said = said.clone();
            jam.$on(move |$($a),*| said.borrow_mut().push([$name.to_string(), $($a.to_string()),*].join(" ")));
        })* };
    }
    note!(on_admit(who, yes) "admit", on_decide(which, yes) "decide", on_promote(who, yes) "promote", on_send_out(who) "out",
        on_set_ask_first(yes) "ask first", on_set_along(yes) "along", on_set_remote_songs(yes) "remote songs",
        on_set_nearby(yes) "nearby", on_set_auto_accept(yes) "auto-accept", on_copy_link() "copy", on_end() "end");
    r.settle();
    click(&r, "More");
    r.settle();
    let press = |label: &str, switch: bool| {
        // The dialog stands over the rows behind it, so its own is the last of a name.
        let e = ElementHandle::find_by_accessible_label(&r.ui, label).filter(|e| e.size().width > 0.0).last().unwrap_or_else(|| panic!("no {label}"));
        let (at, size) = (e.absolute_position(), e.size());
        // A switch is at the end of its line, beside the title.
        let x = if switch { place(&r, label).0 + place(&r, label).2 - 8.0 - 19.0 } else { at.x + size.width / 2.0 };
        super::tests::press(r.ui.window(), x, at.y + size.height / 2.0, slint::platform::PointerEventButton::Left);
        r.settle();
    };
    for label in ["Let in", "Accept", "Make admin", "Remove from the Jam", "Ask me first"] {
        press(label, false);
    }
    for label in ["Let guests listen along", "Allow remote songs", "Show to people nearby", "Auto-accept song requests"] {
        press(label, true);
    }
    assert_eq!(*said.borrow(), ["admit Magda true", "decide 2 true", "promote Ana true", "out Ana", "ask first true", "along false", "remote songs true", "nearby true", "auto-accept true"]);
    said.borrow_mut().clear();
    click(&r, "End the Jam");
    r.settle();
    click(&r, "Invite");
    r.settle();
    click(&r, "Copy link");
    assert_eq!(*said.borrow(), ["end", "copy"]);
}

#[test]
fn the_dialogs_fade_in_and_out() {
    let r = jam_rig(700.0, 1000.0, false);
    let jam = r.ui.global::<Jam>();
    jam.set_hosting(true);
    r.settle();
    click(&r, "Invite");
    step(&r, 60);
    let coming = place(&r, "Copy link").1;
    r.settle();
    let there = place(&r, "Copy link").1;
    assert!(coming > there, "it rises into place: {coming} to {there}");
    r.ui.invoke_close_dialogs();
    step(&r, 60);
    assert!(shown(&r, "Copy link"), "it leaves over a few frames");
    r.settle();
    assert!(!shown(&r, "Copy link"));
}

#[test]
fn who_waits_is_answered_over_the_window() {
    use std::{cell::{Cell, RefCell}, rc::Rc};
    let r = jam_rig(700.0, 760.0, false);
    let ui = &r.ui;
    let jam = ui.global::<Jam>();
    jam.set_hosting(true);
    let seen = Rc::new(Cell::new(0));
    let n = seen.clone();
    ui.on_jam_was_seen(move || n.set(n.get() + 1));
    let said = Rc::new(RefCell::new(Vec::<String>::new()));
    let answers = said.clone();
    jam.on_answer(move |who, which, yes| answers.borrow_mut().push(format!("{who}{which} {yes}")));
    ui.set_inspector(Panel::Queue);
    call(ui, &magda(), 2);
    r.settle();
    assert!(shown(&r, "Magda wants to join"));
    click(&r, "Decline");
    click(&r, "Let in");
    call(ui, &wish(true), 1);
    r.settle();
    click(&r, "Decline");
    click(&r, "Accept");
    assert_eq!(*said.borrow(), ["magda false", "magda true", "7 false", "7 true"]);
    // A press beside the buttons opens the jam, which lists it: the card goes.
    assert!(!ui.get_jam_seen());
    let (x, y, _, h) = place(&r, "Wish");
    super::tests::press(ui.window(), x + 90.0, y + h / 2.0, slint::platform::PointerEventButton::Left);
    r.settle();
    assert!(jam.get_page() == JamPage::Jam && ui.get_jam_seen() && !shown(&r, "Accept"));
    ui.invoke_close_dialogs();
    r.settle();
    assert!(!ui.get_jam_seen());
    ui.set_inspector(Panel::Devices);
    r.settle();
    assert!(!ui.get_jam_seen(), "the devices name only the first who waits");
    assert_eq!(seen.get(), 1);
}

#[test]
fn a_guests_button_stays_where_it_is_as_its_words_go() {
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
    )))
    .unwrap();
    let (_ui, bar) = super::tests::window_and_pill();
    bar.set_guest(true);
    bar.set_can_play(false);
    bar.set_can_skip(false);
    let jam = bar.global::<Jam>();
    jam.set_guest(true);
    let left = |audio, label: &str| {
        jam.set_audio(audio);
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        bar.window().take_snapshot().unwrap();
        ElementHandle::find_by_accessible_label(&bar, label).find(|e| e.size().width > 0.0).unwrap_or_else(|| panic!("no {label}")).absolute_position().x
    };
    let muted = left(crate::GuestAudio::Muted, "Unmute Jam on this device");
    if let Some(dir) = std::env::var_os("NORI_DESKTOP_SHOTS") {
        let shot = bar.window().take_snapshot().unwrap();
        let _ = std::fs::write(std::path::Path::new(&dir).join("desktop-bar-guest.ppm"), [format!("P6 {} {} 255\n", shot.width(), shot.height()).into_bytes(), shot.as_slice().iter().flat_map(|p| [p.r, p.g, p.b]).collect()].concat());
    }
    assert_eq!(left(crate::GuestAudio::Listening, "Pause on this device"), muted);
}

#[test]
#[ignore = "pictures"]
fn pictures() {
    for (size, w, h) in [("narrow", 700.0, 760.0), ("wide", 1280.0, 800.0), ("least", 640.0, 560.0)] {
        for (tone, night) in [("day", false), ("night", true)] {
            let name = |what: &str| format!("desktop-{what}-{size}-{tone}");
            let r = jam_rig(w, h, night);
            let ui = &r.ui;
            let jam = ui.global::<Jam>();
            jam.set_starting(true);
            r.shot(&name("start"));
            ui.invoke_close_dialogs();
            jam.set_hosting(true);
            join(ui, 0);
            r.shot(&name("devices-host-0"));
            let open = |label: &str, what: &str| {
                click(&r, label);
                r.shot(&name(what));
                ui.invoke_close_dialogs();
                r.settle();
            };
            open("More", "jam-0");
            join(ui, 3);
            r.shot(&name("devices-host-3"));
            open("Invite", "invite");
            open("More", "jam");
            if size == "wide" && !night {
                click(&r, "Invite");
                for t in 0..6 {
                    step(&r, 36);
                    r.save(&format!("desktop-invite-opening-{t}"));
                }
                ui.invoke_close_dialogs();
                for t in 0..6 {
                    step(&r, 36);
                    r.save(&format!("desktop-invite-closing-{t}"));
                }
            }
            ask(ui);
            knock(ui);
            jam.set_calling("Magda wants to join".into());
            jam.set_said("Turn on sharing in Navidrome so guests can listen".into());
            r.shot(&name("devices-host-requests"));
            open("More", "jam-requests");
            open("Invite", "invite-knock");
            ui.set_inspector(Panel::Queue);
            call(ui, &magda(), 2);
            r.shot(&name("knock"));
            call(ui, &wish(true), 1);
            r.shot(&name("song"));
            jam.set_calls(0);
            ui.set_inspector(Panel::Devices);
            jam.set_hosting(false);
            jam.set_guest(true);
            jam.set_theirs(true);
            jam.set_host("Filip".into());
            let mut host = person("Filip", false);
            host.role = "Host".into();
            jam.set_people(model(vec![host, person("Ana", false)]));
            jam.set_listening(crate::words::jam_people(2).into());
            jam.set_knocking(model(vec![]));
            jam.set_said("".into());
            jam.set_asks(model(vec![JamAsk { title: "Wish".into(), line: "Waiting for Filip".into(), ..Default::default() }]));
            r.shot(&name("devices-guest"));
            open("Filip’s Jam", "jam-guest");
        }
    }
}

#[test]
#[ignore = "pictures"]
fn output_pictures() {
    for (tone, night) in [("day", false), ("night", true)] {
        let r = jam_rig(1050.0, 780.0, night);
        let ui = &r.ui;
        ui.set_audio_options(model(["System default", "Built-in speakers", "Scarlett 2i2", "Virtual Cable", "WH-1000XM5"].map(Into::into).to_vec()));
        ui.set_inspector(Panel::Devices);
        let local = crate::DeviceRow { name: "This computer".into(), active: true, ..Default::default() };
        ui.set_devices(model(vec![local.clone()]));
        ui.set_output_pair(true);
        let shot = |name| r.shot(&format!("desktop-{name}-{tone}"));
        shot("idle");
        ui.set_output_pair(false);
        ui.set_devices(model(vec![local.clone(), crate::DeviceRow { name: "WH-1000XM5  82%".into(), controls: "device-open:AA".into(), kind: 6, ..Default::default() }]));
        shot("headphones");
        ui.set_devices(model(vec![local.clone()]));
        let jam = ui.global::<Jam>();
        jam.set_hosting(true);
        join(ui, 3);
        shot("hosting");
        jam.set_hosting(false);
        ui.set_join_nearby(model(vec!["Ana’s Jam".into(), "Dee’s Jam".into()]));
        shot("nearby");
        ui.set_join_nearby(Default::default());
        let mut rows = vec![local];
        for (i, name) in ["Studio Mac", "Living room PC", "Pixel", "Kitchen", "Living room TV", "Bedroom", "Office", "Den", "Patio"].iter().enumerate() {
            let kind = [0, 0, 1, 5, 7, 5, 5, 5, 5][i];
            let line = if i == 1 { "Playing The Moon Rose" } else { "" };
            rows.push(crate::DeviceRow { name: (*name).into(), line: line.into(), kind, ..Default::default() });
        }
        ui.set_devices(model(rows[..6].to_vec()));
        ui.set_output_more("4 more".into());
        shot("more");
        ui.set_devices(model(rows));
        ui.set_output_more("".into());
        shot("expanded");
    }
}

#[test]
fn output_menu_preserves_the_panel_and_rows() {
    use slint::platform::Key;
    use super::tests::chord;
    let r = jam_rig(1050., 780., false);
    let ui = &r.ui;
    ui.set_inspector(Panel::Devices);
    ui.set_audio_options(model(["System default", "Built-in speakers", "Scarlett 2i2", "Virtual Cable", "WH-1000XM5"].map(Into::into).to_vec()));
    let weak = ui.as_weak();
    ui.on_setting_chosen(move |key, index| {
        assert_eq!(key, "!device");
        weak.unwrap().set_audio_chosen(index);
    });
    let mut rows = vec![
        crate::DeviceRow { name: "This computer".into(), active: true, ..Default::default() },
        crate::DeviceRow { name: "Studio Mac".into(), id: "mac".into(), ..Default::default() },
        crate::DeviceRow { name: "Pixel".into(), id: "pixel".into(), kind: 1, ..Default::default() },
        crate::DeviceRow { name: "Kitchen".into(), id: "kitchen".into(), kind: 5, ..Default::default() },
    ];
    ui.set_devices(model(rows.clone()));
    ui.global::<Jam>().set_hosting(true);
    join(ui, 3);
    r.shot("desktop-local");
    let picks = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let picked = picks.clone();
    ui.on_pick_device(move |id| picked.borrow_mut().push(id.to_string()));
    let anchors = || ["Studio Mac", "Pixel", "Your Jam"].map(|s| place(&r, s));
    let before = anchors();
    assert!(!shown(&r, "Audio output") && !shown(&r, "System default"), "the local row is the way to the speakers");
    click(&r, "This computer");
    r.shot("desktop-dropdown");
    assert_eq!(anchors(), before);
    chord(ui, &[], Key::Escape);
    r.settle();
    assert_eq!(ui.get_inspector(), Panel::Devices);
    assert_eq!(ui.get_audio_chosen(), 0);
    click(&r, "This computer");
    r.settle();
    for _ in 0..3 { chord(ui, &[], Key::DownArrow); }
    chord(ui, &[], Key::Return);
    r.shot("desktop-selected");
    assert_eq!(ui.get_audio_chosen(), 3);
    assert_eq!(anchors(), before);
    assert!(shown(&r, "Virtual Cable"), "a speaker chosen for nori is named on the row");
    assert!(picks.borrow().is_empty(), "choosing a speaker does not move the music");
    click(&r, "This computer");
    r.settle();
    rows[0].active = false;
    rows[1].active = true;
    ui.set_devices(model(rows));
    r.shot("desktop-remote");
    assert_eq!(anchors(), before);
    assert!(!shown(&r, "Virtual Cable") && !shown(&r, "System default"), "handoff clears the output and closes the menu");
    click(&r, "This computer");
    r.settle();
    assert_eq!(*picks.borrow(), [""], "playing elsewhere, the row brings the music back");
}

#[test]
fn a_devices_page_stands_in_the_lists_place() {
    let r = jam_rig(1050., 780., false);
    let ui = &r.ui;
    let desk = crate::DeviceRow { name: "Studio Mac".into(), id: "mac".into(), active: true, line: "Playing Wish".into(), page: crate::DevicePage::Disconnect, playing: true, song: "Wish".into(), artist: "Gus".into(), ..Default::default() };
    let here = crate::DeviceRow { name: "This computer".into(), line: "Move the music here".into(), ..Default::default() };
    ui.set_devices(model(vec![here.clone(), desk.clone()]));
    let said = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = said.clone();
    ui.on_pick_device(move |id| log.borrow_mut().push(format!("pick {id}")));
    let log = said.clone();
    ui.on_disconnect_device(move |id| log.borrow_mut().push(format!("disconnect {id}")));
    let log = said.clone();
    ui.on_connect_device(move |id| log.borrow_mut().push(format!("connect {id}")));
    r.shot("device-controlled");
    assert!(shown(&r, "Move the music here") && shown(&r, "Playing Wish"));

    // The whole row of the device controlled opens its page.
    click(&r, "Studio Mac");
    r.shot("device-page-disconnect");
    assert!(shown(&r, "Disconnect") && shown(&r, "Keeps playing there") && shown(&r, "Gus"));
    click(&r, "Back");
    r.settle();
    assert!(!shown(&r, "Disconnect") && ui.get_inspector() == Panel::Devices && said.borrow().is_empty());
    click(&r, "Options for Studio Mac");
    r.settle();
    click(&r, "Disconnect");
    r.settle();
    assert_eq!(said.take(), ["disconnect mac"]);
    assert!(!shown(&r, "Disconnect"), "back to the list");

    // Left playing, its row picks it and its arrow opens the page.
    ui.set_devices(model(vec![crate::DeviceRow { active: true, line: "Playing Bloom".into(), ..here }, crate::DeviceRow { active: false, page: crate::DevicePage::Connect, ..desk }]));
    r.shot("device-apart");
    click(&r, "Studio Mac");
    r.settle();
    assert_eq!(said.take(), ["pick mac"]);
    click(&r, "Options for Studio Mac");
    r.shot("device-page-connect");
    assert!(shown(&r, "Control what plays there"));
    click(&r, "Connect");
    r.settle();
    assert_eq!(said.take(), ["connect mac"]);

    // Closed with a page open, the panel opens on the list again.
    click(&r, "Options for Studio Mac");
    r.settle();
    ui.set_inspector(Panel::None);
    r.settle();
    ui.set_inspector(Panel::Devices);
    r.settle();
    assert!(!shown(&r, "Connect") && ui.get_output_page().id.is_empty());
}

/// The outputs are read again as their menu opens: one gone or come meanwhile leaves no empty rows and none cut off.
#[test]
fn an_open_output_menu_fits_the_outputs_read_again() {
    use slint::platform::Key;
    use super::tests::chord;
    let r = jam_rig(1050., 780., true);
    let ui = &r.ui;
    ui.set_inspector(Panel::Devices);
    ui.set_devices(model(vec![crate::DeviceRow { name: "This computer".into(), active: true, ..Default::default() }]));
    let all = ["System default", "HECATE G30 S", "VG240Y", "Scarlett 2i2", "WH-1000XM5"];
    let outputs = |n: usize| ui.set_audio_options(model(all[..n].iter().map(|s| (*s).into()).collect()));
    let picture = || ui.window().take_snapshot().unwrap().as_bytes().to_vec();
    for (before, now) in [(5, 3), (3, 5)] {
        outputs(before);
        r.settle();
        click(&r, "This computer");
        r.settle();
        let old = picture();
        outputs(now);
        r.settle();
        let followed = picture();
        chord(ui, &[], Key::Escape);
        r.settle();
        click(&r, "This computer");
        r.settle();
        assert!(followed != old, "{now} outputs are shown");
        assert!(followed == picture(), "{before} to {now}: as if opened with them");
        chord(ui, &[], Key::Escape);
        r.settle();
    }
}

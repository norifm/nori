//! What a Rust plugin's std takes of WASI.

use wasmtime::component::{Component, ComponentType, Lift, Linker, Lower};

/// A wall clock's time, as WASI says it.
#[derive(ComponentType, Lift, Lower, Clone, Copy)]
#[component(record)]
struct Datetime {
    seconds: u64,
    nanoseconds: u32,
}

/// The system's randomness: a plugin's sign-in and ids are made of it. Without it, or asked for more than a
/// plugin can hold, the call fails rather than give what is not random.
fn random(n: u64) -> wasmtime::Result<Vec<u8>> {
    wasmtime::ensure!(n <= 1 << 20, "{n} random bytes at once");
    let mut b = vec![0; n as usize];
    getrandom::fill(&mut b).map_err(|e| wasmtime::Error::msg(e.to_string()))?;
    Ok(b)
}

fn u64_random() -> wasmtime::Result<u64> {
    Ok(u64::from_le_bytes(random(8)?.try_into().expect("8 bytes")))
}

/// What a Rust plugin's std takes of WASI, at the versions `component` imports: randomness, the
/// clocks, an empty environment. Its other WASI imports (files, sockets, stdio) trap: a plugin speaks
/// through nori's `log` and its other imports.
pub(crate) fn link<T: 'static>(l: &mut Linker<T>, component: &Component) -> wasmtime::Result<()> {
    let names: Vec<String> = component.component_type().imports(component.engine()).map(|(n, _)| n.to_string()).filter(|n| n.starts_with("wasi:")).collect();
    for name in names {
        let iface = name.split('@').next().unwrap_or_default();
        let mut i = l.instance(&name)?;
        match iface {
            "wasi:random/random" => {
                i.func_wrap("get-random-bytes", |_, (n,): (u64,)| Ok((random(n)?,)))?;
                i.func_wrap("get-random-u64", |_, ()| Ok((u64_random()?,)))?;
            }
            "wasi:random/insecure" => {
                i.func_wrap("get-insecure-random-bytes", |_, (n,): (u64,)| Ok((random(n)?,)))?;
                i.func_wrap("get-insecure-random-u64", |_, ()| Ok((u64_random()?,)))?;
            }
            "wasi:random/insecure-seed" => {
                i.func_wrap("insecure-seed", |_, ()| Ok(((u64_random()?, u64_random()?),)))?;
            }
            "wasi:clocks/monotonic-clock" => {
                i.func_wrap("now", |_, ()| Ok((nori_time::device_us().max(0) as u64 * 1000,)))?;
                i.func_wrap("resolution", |_, ()| Ok((1_000u64,)))?;
            }
            "wasi:clocks/wall-clock" => {
                i.func_wrap("now", |_, ()| {
                    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
                    Ok((Datetime { seconds: d.as_secs(), nanoseconds: d.subsec_nanos() },))
                })?;
                i.func_wrap("resolution", |_, ()| Ok((Datetime { seconds: 0, nanoseconds: 1_000 },)))?;
            }
            "wasi:cli/environment" => {
                i.func_wrap("get-environment", |_, ()| Ok((Vec::<(String, String)>::new(),)))?;
                i.func_wrap("get-arguments", |_, ()| Ok((Vec::<String>::new(),)))?;
                i.func_wrap("initial-cwd", |_, ()| Ok((None::<String>,)))?;
            }
            _ => {}
        }
    }
    l.define_unknown_imports_as_traps(component)
}

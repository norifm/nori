//! Queries the default PulseAudio / PipeWire-Pulse sink directly through `libpulse.so.0`, so output
//! detection (Bluetooth headphones, USB DACs) works inside Flatpak sandboxes that do not ship `pactl`.

use std::ffi::{c_char, c_int, c_void, CStr, CString};

const RTLD_LAZY: c_int = 1;
const RTLD_LOCAL: c_int = 0;

const PA_CONTEXT_NOAUTOSPAWN: c_int = 1;
const PA_CONTEXT_READY: c_int = 4;
const PA_CONTEXT_FAILED: c_int = 5;
const PA_CONTEXT_TERMINATED: c_int = 6;
const PA_OPERATION_RUNNING: c_int = 0;

#[repr(C)]
struct PaSampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

#[repr(C)]
struct PaServerInfo {
    user_name: *const c_char,
    host_name: *const c_char,
    server_version: *const c_char,
    server_name: *const c_char,
    sample_spec: PaSampleSpec,
    default_sink_name: *const c_char,
}

#[repr(C)]
struct PaSinkInfo {
    name: *const c_char,
    index: u32,
    description: *const c_char,
}

type PaMainloop = c_void;
type PaMainloopApi = c_void;
type PaContext = c_void;
type PaOperation = c_void;
type ServerInfoCb = unsafe extern "C" fn(*mut PaContext, *const PaServerInfo, *mut c_void);
type SinkInfoCb = unsafe extern "C" fn(*mut PaContext, *const PaSinkInfo, c_int, *mut c_void);

extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
}

struct Api {
    handle: *mut c_void,
    mainloop_new: unsafe extern "C" fn() -> *mut PaMainloop,
    mainloop_get_api: unsafe extern "C" fn(*mut PaMainloop) -> *mut PaMainloopApi,
    mainloop_iterate: unsafe extern "C" fn(*mut PaMainloop, c_int, *mut c_int) -> c_int,
    mainloop_free: unsafe extern "C" fn(*mut PaMainloop),
    context_new: unsafe extern "C" fn(*mut PaMainloopApi, *const c_char) -> *mut PaContext,
    context_connect: unsafe extern "C" fn(*mut PaContext, *const c_char, c_int, *const c_void) -> c_int,
    context_get_state: unsafe extern "C" fn(*const PaContext) -> c_int,
    context_disconnect: unsafe extern "C" fn(*mut PaContext),
    context_unref: unsafe extern "C" fn(*mut PaContext),
    context_get_server_info: unsafe extern "C" fn(*mut PaContext, ServerInfoCb, *mut c_void) -> *mut PaOperation,
    context_get_sink_info_by_name: unsafe extern "C" fn(*mut PaContext, *const c_char, SinkInfoCb, *mut c_void) -> *mut PaOperation,
    operation_get_state: unsafe extern "C" fn(*const PaOperation) -> c_int,
    operation_unref: unsafe extern "C" fn(*mut PaOperation),
}

impl Drop for Api {
    fn drop(&mut self) {
        // SAFETY: `self.handle` came from `dlopen` and is closed once here.
        unsafe { dlclose(self.handle) };
    }
}

unsafe fn sym<T>(handle: *mut c_void, name: &CStr) -> Option<T> {
    let ptr = unsafe { dlsym(handle, name.as_ptr()) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: caller matches `T` to the exported C function signature in `libpulse.so.0`.
    Some(unsafe { std::mem::transmute_copy(&ptr) })
}

impl Api {
    fn load() -> Option<Api> {
        // SAFETY: loading libpulse dynamically with a valid NUL-terminated soname.
        let handle = unsafe { dlopen(c"libpulse.so.0".as_ptr(), RTLD_LAZY | RTLD_LOCAL) };
        if handle.is_null() {
            return None;
        }
        let loaded = unsafe {
            (|| {
                Some(Api {
                    handle,
                    mainloop_new: sym(handle, c"pa_mainloop_new")?,
                    mainloop_get_api: sym(handle, c"pa_mainloop_get_api")?,
                    mainloop_iterate: sym(handle, c"pa_mainloop_iterate")?,
                    mainloop_free: sym(handle, c"pa_mainloop_free")?,
                    context_new: sym(handle, c"pa_context_new")?,
                    context_connect: sym(handle, c"pa_context_connect")?,
                    context_get_state: sym(handle, c"pa_context_get_state")?,
                    context_disconnect: sym(handle, c"pa_context_disconnect")?,
                    context_unref: sym(handle, c"pa_context_unref")?,
                    context_get_server_info: sym(handle, c"pa_context_get_server_info")?,
                    context_get_sink_info_by_name: sym(handle, c"pa_context_get_sink_info_by_name")?,
                    operation_get_state: sym(handle, c"pa_operation_get_state")?,
                    operation_unref: sym(handle, c"pa_operation_unref")?,
                })
            })()
        };
        if loaded.is_none() {
            // SAFETY: `handle` is non-null and not owned by an `Api`.
            unsafe { dlclose(handle) };
        }
        loaded
    }

    unsafe fn wait(&self, ml: *mut PaMainloop, op: *mut PaOperation) {
        if op.is_null() {
            return;
        }
        while unsafe { (self.operation_get_state)(op) } == PA_OPERATION_RUNNING {
            if unsafe { (self.mainloop_iterate)(ml, 1, std::ptr::null_mut()) } < 0 {
                break;
            }
        }
        unsafe { (self.operation_unref)(op) };
    }
}

unsafe extern "C" fn on_server_info(_ctx: *mut PaContext, info: *const PaServerInfo, userdata: *mut c_void) {
    if info.is_null() {
        return;
    }
    let name_ptr = unsafe { (*info).default_sink_name };
    if name_ptr.is_null() {
        return;
    }
    if let Ok(name) = unsafe { CStr::from_ptr(name_ptr) }.to_str() {
        let out = unsafe { &mut *(userdata as *mut Option<String>) };
        *out = Some(name.to_string());
    }
}

unsafe extern "C" fn on_sink_info(_ctx: *mut PaContext, info: *const PaSinkInfo, eol: c_int, userdata: *mut c_void) {
    if eol != 0 || info.is_null() {
        return;
    }
    let desc_ptr = unsafe { (*info).description };
    if desc_ptr.is_null() {
        return;
    }
    if let Ok(desc) = unsafe { CStr::from_ptr(desc_ptr) }.to_str() {
        let out = unsafe { &mut *(userdata as *mut Option<String>) };
        *out = Some(desc.to_string());
    }
}

/// Returns `(sink_name, description)` for the sound server's default sink, or `None` if unavailable.
pub(crate) fn default_sink() -> Option<(String, String)> {
    let api = Api::load()?;
    // SAFETY: all pointers are checked for null and freed in reverse creation order before `api` drops.
    unsafe {
        let ml = (api.mainloop_new)();
        if ml.is_null() {
            return None;
        }
        let ml_api = (api.mainloop_get_api)(ml);
        let ctx = (api.context_new)(ml_api, c"nori".as_ptr());
        if ctx.is_null() {
            (api.mainloop_free)(ml);
            return None;
        }
        let result = (|| {
            if (api.context_connect)(ctx, std::ptr::null(), PA_CONTEXT_NOAUTOSPAWN, std::ptr::null()) < 0 {
                return None;
            }
            loop {
                let state = (api.context_get_state)(ctx);
                if state == PA_CONTEXT_READY {
                    break;
                }
                if state == PA_CONTEXT_FAILED || state == PA_CONTEXT_TERMINATED {
                    return None;
                }
                if (api.mainloop_iterate)(ml, 1, std::ptr::null_mut()) < 0 {
                    return None;
                }
            }
            let mut default_name: Option<String> = None;
            let op = (api.context_get_server_info)(ctx, on_server_info, (&mut default_name as *mut Option<String>).cast());
            api.wait(ml, op);
            let sink_name = default_name.filter(|s| !s.is_empty())?;
            let c_name = CString::new(sink_name.as_str()).ok()?;
            let mut description: Option<String> = None;
            let op = (api.context_get_sink_info_by_name)(ctx, c_name.as_ptr(), on_sink_info, (&mut description as *mut Option<String>).cast());
            api.wait(ml, op);
            Some((sink_name, description?))
        })();
        (api.context_disconnect)(ctx);
        (api.context_unref)(ctx);
        (api.mainloop_free)(ml);
        result
    }
}

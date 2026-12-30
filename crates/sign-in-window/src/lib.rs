//! A provider's sign-in page for a desktop client, in a window and a process of its own (`nori-sign-in-page`):
//! the client's own program run again with `--sign-in`, except on Linux, where it is [`GTK_HELPER`]. A client
//! that could show the page itself would link WebKitGTK and GTK, and every one of their libraries would be
//! loaded for as long as it runs: 7 MB of memory of its own. The window writes each page's
//! address and cookies to stdout; [`SignInWindow`] reads them in the client and hands over the cookies
//! once the provider says the account is signed in. The page goes through the profile's proxy; a proxy
//! with a login is refused ([`NoWindow::ProxyUnsupported`]), as no web view here takes one.

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;

use nori_core::providers::Kinds;
use nori_core::proxy::{proxy_address, proxy_from_form, SavedProxy};
use nori_core::settings::ServerKind;

/// The window's first line, once its web view is there.
pub const READY: &str = "ready";
/// Written instead of [`READY`] where the web view has no TLS: every https page would be its error.
pub const NO_TLS: &str = "no-tls";

/// The program with nori's GTK windows on Linux (`crates/gtk`).
pub const GTK_HELPER: &str = "nori-gtk";

/// The program to start a window of the system's with: this one, or on Linux [`GTK_HELPER`], beside this one
/// or in the `lib` folder of its package.
pub fn program() -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    if cfg!(not(target_os = "linux")) {
        return Some(me);
    }
    let found = helper_of(&me);
    if found.is_none() {
        nori_core::alog::info(&format!("{GTK_HELPER} is not installed with {}", me.display()));
    }
    found
}

fn helper_of(me: &Path) -> Option<PathBuf> {
    // A nix wrapper runs the client as `.nori-desktop-wrapped`.
    let client = me.file_name()?.to_str()?;
    let client = client.strip_prefix('.').and_then(|c| c.strip_suffix("-wrapped")).unwrap_or(client);
    let packaged = me.parent()?.with_file_name("lib").join(client).join(GTK_HELPER);
    [me.with_file_name(GTK_HELPER), packaged].into_iter().find(|p| p.is_file())
}

/// WebKitGTK's switch for its GPU-buffer renderer; set by the user, theirs stands.
#[cfg(target_os = "linux")]
const WEBKIT_DMABUF: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";

/// The window, `run` (`nori_sign_in_page::run`), when this process was started as one: call first thing in
/// `main`. Returns otherwise.
pub fn serve_if_asked(run: fn(String, String, Option<SavedProxy>) -> !) {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("--sign-in") {
        return;
    }
    let (Some(title), Some(start)) = (args.next(), args.next()) else {
        eprintln!("usage: --sign-in TITLE ADDRESS [PROXY]");
        std::process::exit(2);
    };
    run(title, start, args.next().and_then(|p| proxy_from_form(p, String::new(), String::new()).ok().flatten()));
}

/// A sign-in window open; closed when dropped.
pub struct SignInWindow(Child);

/// Why no sign-in window opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoWindow {
    /// The provider has no page, or no window can start here.
    Unavailable,
    /// The profile's proxy is one this system's web view can't use (one with a login, or any on macOS):
    /// it signs in by pasting.
    ProxyUnsupported,
    /// The system's web view has no TLS (WebKitGTK without glib-networking): no https page would open.
    NoTls,
}

/// Whether a window through `proxy` is refused here: no web view takes a proxy's login, and WKWebView
/// takes a proxy at all only from macOS 14 (wry's `mac-proxy`), while nori runs from macOS 11.
fn refused(proxy: Option<&SavedProxy>) -> Option<NoWindow> {
    proxy.is_some_and(|p| p.login.is_some() || cfg!(target_os = "macos")).then_some(NoWindow::ProxyUnsupported)
}

impl SignInWindow {
    /// Opens `kind`'s sign-in page at `start`, through the profile's `proxy`.
    /// `done` gets the window's id and either the cookies, a closed window, or a startup failure.
    pub fn open(
        kinds: Arc<Kinds>, kind: ServerKind, title: String, start: String, proxy: Option<SavedProxy>,
        done: impl FnOnce(u32, Result<Option<String>, NoWindow>) + Send + 'static,
    ) -> Result<SignInWindow, NoWindow> {
        if let Some(why) = refused(proxy.as_ref()) {
            return Err(why);
        }
        SignInWindow::start(kinds, kind, title, start, proxy, done).ok_or(NoWindow::Unavailable)
    }

    fn start(
        kinds: Arc<Kinds>, kind: ServerKind, title: String, start: String, proxy: Option<SavedProxy>,
        done: impl FnOnce(u32, Result<Option<String>, NoWindow>) + Send + 'static,
    ) -> Option<SignInWindow> {
        let mut window = Command::new(program()?);
        // WebKitGTK hands the page's frames to the window as GPU buffers, which fail silently where its
        // graphics libraries do not fit the system's driver (an AppImage's bundled ones, NVIDIA's): the
        // window stays blank. Shared memory works with every driver, and a sign-in page costs nothing to draw.
        #[cfg(target_os = "linux")]
        if std::env::var_os(WEBKIT_DMABUF).is_none() {
            window.env(WEBKIT_DMABUF, "1");
        }
        window.arg("--sign-in").arg(title).arg(start);
        if let Some(proxy) = proxy {
            window.arg(proxy_address(Some(proxy)));
        }
        let mut child = window.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let (out, id) = (child.stdout.take()?, child.id());
        let window = SignInWindow(child);
        std::thread::Builder::new().name("nori-sign-in-window".into()).spawn(move || {
            let result = read_window(std::io::BufReader::new(out), |address, cookies| kinds.sign_in_done(kind.clone(), address.into(), cookies.into()));
            done(id, result);
        }).ok()?;
        Some(window)
    }

    pub fn id(&self) -> u32 {
        self.0.id()
    }

    /// Whether the window is still open.
    pub fn open_now(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

fn read_window(out: impl BufRead, signed_in: impl Fn(&str, &str) -> bool) -> Result<Option<String>, NoWindow> {
    let mut lines = out.lines().map_while(Result::ok);
    match lines.next().as_deref() {
        Some(READY) => {}
        Some(NO_TLS) => return Err(NoWindow::NoTls),
        _ => return Err(NoWindow::Unavailable),
    }
    for line in lines {
        let Some((address, cookies)) = line.split_once('\t') else { continue };
        if signed_in(address, cookies) {
            return Ok(Some(cookies.to_string()));
        }
    }
    Ok(None)
}

impl Drop for SignInWindow {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_core::proxy::ProxyLogin;

    #[test]
    fn the_gtk_program_is_found_where_each_package_puts_it() {
        let dir = nori_testdir::TempDir::new("gtk-helper");
        let put = |path: &str| {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"").unwrap();
            path
        };
        let packaged = put("lib/nori-desktop/nori-gtk");
        assert_eq!(helper_of(&dir.join("bin/nori-desktop")), Some(packaged.clone()));
        assert_eq!(helper_of(&dir.join("bin/.nori-desktop-wrapped")), Some(packaged));
        assert_eq!(helper_of(&dir.join("bin/nori-cli")), None, "another client's own");
        let beside = put("bin/nori-gtk");
        assert_eq!(helper_of(&dir.join("bin/nori-cli")), Some(beside));
    }

    #[test]
    fn a_child_that_exits_before_the_web_view_is_ready_reports_failure() {
        let signed_in = |_: &str, _: &str| -> bool { panic!("unexpected cookie snapshot") };
        assert_eq!(read_window(&b""[..], signed_in), Err(NoWindow::Unavailable));
        assert_eq!(read_window(&b"no-tls\n"[..], signed_in), Err(NoWindow::NoTls));
        assert_eq!(read_window(&b"ready\n"[..], signed_in), Ok(None));
    }

    #[test]
    fn the_first_signed_in_snapshot_supplies_its_own_cookies() {
        let snapshots = concat!(
            "ready\n",
            "https://other.example\tSID=other\n",
            "https://a.example\tguest=1\n",
            "https://a.example\tSID=abc\n",
            "https://a.example\tSID=later\n",
        );
        let signed_in = |address: &str, cookies: &str| address == "https://a.example" && cookies.starts_with("SID=");
        assert_eq!(read_window(snapshots.as_bytes(), signed_in), Ok(Some("SID=abc".into())));
    }

    /// A proxy with a login is refused everywhere (no web view takes one); one without, only on macOS.
    #[test]
    fn a_proxy_is_refused_where_the_web_view_cannot_use_it() {
        let proxy = |login: Option<ProxyLogin>| SavedProxy { host: "proxy.example".into(), port: 1080, login };
        let with_login = proxy(Some(ProxyLogin { user: "u".into(), password: "p".into() }));
        let bare = if cfg!(target_os = "macos") { Some(NoWindow::ProxyUnsupported) } else { None };
        assert_eq!(refused(Some(&with_login)), Some(NoWindow::ProxyUnsupported));
        assert_eq!(refused(Some(&proxy(None))), bare);
        assert_eq!(refused(None), None);
    }
}

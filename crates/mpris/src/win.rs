//! Windows media controls: System Media Transport Controls (SMTC) for global hardware media keys
//! (`VK_MEDIA_*`), Windows media overlay metadata/artwork/timeline, direct `WM_APPCOMMAND` handling,
//! taskbar thumbnail toolbar buttons (`ITaskbarList3::ThumbBarAddButtons`), and the icon in the
//! notification area (`Shell_NotifyIconW`), added again when Explorer starts anew.
//!
//! All COM/WinRT calls run on the window's STA UI thread via a `SetWindowSubclass` callback and a custom
//! `WM_APP` refresh message; nothing polls or spawns a background thread.

/// Taskbar thumbnail button IDs, in left-to-right order.
pub(crate) const BTN_PREV: u32 = 0;
pub(crate) const BTN_PLAY_PAUSE: u32 = 1;
pub(crate) const BTN_NEXT: u32 = 2;

/// Media actions triggered by Windows `WM_APPCOMMAND` or taskbar thumbnail clicks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
}

/// Maps a Win32 `APPCOMMAND_MEDIA_*` command id (from `GET_APPCOMMAND_LPARAM(lparam)`) to an action.
pub(crate) fn appcommand_action(cmd: u32) -> Option<Action> {
    match cmd {
        11 => Some(Action::Next),       // APPCOMMAND_MEDIA_NEXTTRACK
        12 => Some(Action::Previous),   // APPCOMMAND_MEDIA_PREVIOUSTRACK
        13 | 47 => Some(Action::Pause), // APPCOMMAND_MEDIA_STOP | APPCOMMAND_MEDIA_PAUSE
        14 => Some(Action::Toggle),     // APPCOMMAND_MEDIA_PLAY_PAUSE
        46 => Some(Action::Play),       // APPCOMMAND_MEDIA_PLAY
        _ => None,
    }
}

/// Maps a taskbar thumbnail button id (`BTN_*`) to an action.
pub(crate) fn thumb_action(id: u32) -> Option<Action> {
    match id {
        BTN_PREV => Some(Action::Previous),
        BTN_PLAY_PAUSE => Some(Action::Toggle),
        BTN_NEXT => Some(Action::Next),
        _ => None,
    }
}

/// Which glyph to draw for a taskbar thumbnail button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Glyph {
    Previous,
    Play,
    Pause,
    Next,
}

/// Side length (pixels) of each generated taskbar thumbnail button icon.
pub(crate) const ICON_SIDE: usize = 24;

/// Draws a crisp white anti-aliased BGRA glyph (premultiplied alpha, top-down) for a Windows taskbar
/// thumbnail button. Windows taskbar thumbnails always render on a dark/acrylic plate, so white glyphs
/// match Explorer's own transport buttons.
pub(crate) fn glyph_bgra(glyph: Glyph) -> Vec<u8> {
    let n = ICON_SIDE;
    let mut px = vec![0u8; n * n * 4];
    let fill = |x: f32, y: f32| -> bool {
        match glyph {
            Glyph::Play => {
                // Right-pointing triangle centered in the 24x24 square.
                (7.5..=18.5).contains(&x) && {
                    let t = (x - 7.5) / 11.0;
                    let half = 6.5 * (1.0 - t);
                    (y - 12.0).abs() <= half
                }
            }
            Glyph::Pause => {
                let in_y = (5.5..=18.5).contains(&y);
                in_y && ((6.5..=10.0).contains(&x) || (14.0..=17.5).contains(&x))
            }
            Glyph::Previous => {
                let bar = (5.0..=7.5).contains(&x) && (6.0..=18.0).contains(&y);
                let tri = (8.5..=18.5).contains(&x) && {
                    let t = (18.5 - x) / 10.0;
                    let half = 6.0 * (1.0 - t);
                    (y - 12.0).abs() <= half
                };
                bar || tri
            }
            Glyph::Next => {
                let bar = (16.5..=19.0).contains(&x) && (6.0..=18.0).contains(&y);
                let tri = (5.5..=15.5).contains(&x) && {
                    let t = (x - 5.5) / 10.0;
                    let half = 6.0 * (1.0 - t);
                    (y - 12.0).abs() <= half
                };
                bar || tri
            }
        }
    };
    // 4x4 supersampling for smooth edges at 16–24 px.
    for row in 0..n {
        for col in 0..n {
            let mut hits = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    if fill(col as f32 + (sx as f32 + 0.5) / 4.0, row as f32 + (sy as f32 + 0.5) / 4.0) {
                        hits += 1;
                    }
                }
            }
            let a = ((hits * 255 + 8) / 16) as u8;
            let i = (row * n + col) * 4;
            // Premultiplied white BGRA.
            px[i] = a;
            px[i + 1] = a;
            px[i + 2] = a;
            px[i + 3] = a;
        }
    }
    px
}

#[cfg(target_os = "windows")]
mod native {
    use std::cell::{Cell, RefCell};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::{mpsc, Arc, Mutex};

    use nori_model::alog;
    use nori_model::recovery::{self, Step};
    use windows::Foundation::{TimeSpan, TypedEventHandler};
    use windows::Media::{
        MediaPlaybackStatus, MediaPlaybackType, PlaybackPositionChangeRequestedEventArgs, SystemMediaTransportControls, SystemMediaTransportControlsButton,
        SystemMediaTransportControlsButtonPressedEventArgs, SystemMediaTransportControlsTimelineProperties,
    };
    use windows::Storage::Streams::{IRandomAccessStream, RandomAccessStreamReference};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED};
    use windows::Win32::System::WinRT::{CreateRandomAccessStreamOverStream, ISystemMediaTransportControlsInterop, BSOS_DEFAULT};
    use windows::Win32::Foundation::POINT;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        DefSubclassProc, SHCreateMemStream, Shell_NotifyIconW, ITaskbarList3, RemoveWindowSubclass, SetWindowSubclass, TaskbarList, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
        NOTIFYICONDATAW, THBF_ENABLED, THB_FLAGS, THB_ICON, THB_TOOLTIP, THBN_CLICKED, THUMBBUTTON,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos, GetSystemMetrics, LoadImageW, PostMessageW, RegisterWindowMessageW, SetForegroundWindow,
        TrackPopupMenu, HICON, ICONINFO, IMAGE_ICON, LR_SHARED, MF_SEPARATOR, MF_STRING, SM_CXSMICON, SM_CYSMICON, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_APPCOMMAND,
        WM_COMMAND, WM_ENDSESSION, WM_LBUTTONUP, WM_MBUTTONUP, WM_NCDESTROY, WM_NULL, WM_RBUTTONUP,
    };
    use windows_core::{w, HSTRING, PCWSTR};

    use super::{appcommand_action, glyph_bgra, thumb_action, Action, Glyph, BTN_NEXT, BTN_PLAY_PAUSE, BTN_PREV, ICON_SIDE};
    use crate::{tray_act, Act, Controls, Current, Now, Status, TrayReach, TRAY_MENU};

    /// Posted to the main HWND whenever `Mpris::changed` or `Mpris::seeked` runs from any thread.
    const WM_NORI_REFRESH: u32 = WM_APP + 0x4E;
    /// Posted to the main HWND when the tray icon is wanted or no longer is.
    const WM_NORI_TRAY: u32 = WM_APP + 0x4F;
    /// The tray icon's mouse messages, in its `lParam`.
    const WM_NORI_TRAY_EVENT: u32 = WM_APP + 0x50;
    const SUBCLASS_ID: usize = 0x4E4F_5249;
    const TRAY_ID: u32 = 1;
    /// The program's icon (crates/windows-res).
    const PROGRAM_ICON: u16 = 1;

    /// The tray icon wanted, what its clicks reach; read by the window's procedure, which shows it.
    type TrayWish = Arc<Mutex<Option<Arc<TrayReach>>>>;

    pub(crate) struct Handle {
        hwnd: AtomicIsize,
        tray: TrayWish,
    }

    impl Handle {
        pub(crate) fn new() -> Handle {
            Handle { hwnd: AtomicIsize::new(0), tray: Arc::default() }
        }

        /// Shows the tray icon reaching `reach`, or takes it away with None; it shows once the window is
        /// attached.
        pub(crate) fn set_tray(&self, reach: Option<TrayReach>) {
            *self.tray.lock().unwrap_or_else(|p| p.into_inner()) = reach.map(Arc::new);
            self.post(WM_NORI_TRAY);
        }

        fn post(&self, msg: u32) {
            let hwnd = self.hwnd.load(Ordering::SeqCst);
            if hwnd != 0 {
                // SAFETY: `PostMessageW` is thread-safe for a live HWND; fails harmlessly if destroyed.
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd as *mut c_void)), msg, WPARAM(0), LPARAM(0));
                }
            }
        }

        /// Attaches Windows SMTC, `WM_APPCOMMAND`, and `ITaskbarList3` thumbnail buttons to `hwnd`.
        /// Must be called on the UI thread that owns `hwnd`.
        pub(crate) fn attach(&self, hwnd: isize, current: Arc<Current>) {
            if hwnd == 0 || self.hwnd.swap(hwnd, Ordering::SeqCst) != 0 {
                return;
            }
            let raw = HWND(hwnd as *mut c_void);
            let Some(_running) = recovery::step(Step::MediaControls) else {
                self.hwnd.store(0, Ordering::SeqCst);
                return;
            };
            // SAFETY: called on the window's STA UI thread; `Box::into_raw` is reclaimed on `WM_NCDESTROY`.
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let taskbar_msg = RegisterWindowMessageW(w!("TaskbarButtonCreated"));
                let smtc = setup_smtc(raw, current.clone()).and_then(on_a_thread);
                let icons = Icons::new();
                let taskbar: Option<ITaskbarList3> = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).ok().and_then(|t: ITaskbarList3| t.HrInit().ok().map(|()| t));
                let mut state = State {
                    smtc,
                    taskbar,
                    icons,
                    buttons_added: false,
                    last_playing: None,
                };
                state.refresh(raw, &current);
                let tray = Tray { wish: self.tray.clone(), shown: RefCell::new(None), explorer_msg: RegisterWindowMessageW(w!("TaskbarCreated")) };
                let window = Window { current, taskbar_msg, state: RefCell::new(state), again: Cell::new(false), rebuild: Cell::new(false), tray };
                let ptr = Box::into_raw(Box::new(window));
                if !SetWindowSubclass(raw, Some(wnd_proc), SUBCLASS_ID, ptr as usize).as_bool() {
                    drop(Box::from_raw(ptr));
                    self.hwnd.store(0, Ordering::SeqCst);
                    return;
                }
                self.post(WM_NORI_TRAY);
            }
        }

        pub(crate) fn notify(&self) {
            self.post(WM_NORI_REFRESH);
        }
    }

    struct Icons {
        prev: HICON,
        play: HICON,
        pause: HICON,
        next: HICON,
    }

    impl Icons {
        fn new() -> Icons {
            Icons {
                prev: make_icon(Glyph::Previous),
                play: make_icon(Glyph::Play),
                pause: make_icon(Glyph::Pause),
                next: make_icon(Glyph::Next),
            }
        }
    }

    impl Drop for Icons {
        fn drop(&mut self) {
            // SAFETY: each icon was created with `CreateIconIndirect` (or is null).
            unsafe {
                for icon in [self.prev, self.play, self.pause, self.next] {
                    if !icon.is_invalid() {
                        let _ = DestroyIcon(icon);
                    }
                }
            }
        }
    }

    /// What the window's subclass keeps. COM calls made in [`State::refresh`] may dispatch the window's
    /// messages before they return, so the procedure is entered again while the state is in use: then
    /// it asks for the work again (`again`, `rebuild`) and the call in progress does it.
    struct Window {
        current: Arc<Current>,
        taskbar_msg: u32,
        state: RefCell<State>,
        again: Cell<bool>,
        /// The taskbar made its button again: the thumbnail buttons are added again.
        rebuild: Cell<bool>,
        tray: Tray,
    }

    /// The icon in the notification area, on the window's thread.
    struct Tray {
        wish: TrayWish,
        /// What the icon shown reaches.
        shown: RefCell<Option<Arc<TrayReach>>>,
        /// Explorer started anew: the icon is added again.
        explorer_msg: u32,
    }

    impl Tray {
        /// The icon shown as wished: added, taken away, or with `again`, added again.
        fn follow(&self, hwnd: HWND, again: bool) {
            let wish = self.wish.lock().unwrap_or_else(|p| p.into_inner()).clone();
            let mut shown = self.shown.borrow_mut();
            let mut data = NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: TRAY_ID, ..Default::default() };
            if shown.is_some() && (wish.is_none() || again) {
                // SAFETY: `data` names this window's icon.
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &data);
                }
                *shown = None;
            }
            let Some(reach) = wish else { return };
            if shown.is_none() {
                data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                data.uCallbackMessage = WM_NORI_TRAY_EVENT;
                data.hIcon = program_icon();
                for (dst, ch) in data.szTip.iter_mut().zip("nori".encode_utf16()) {
                    *dst = ch;
                }
                // SAFETY: `data` is filled for this window, with a shared icon.
                if unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool() {
                    *shown = Some(reach);
                }
            } else {
                *shown = Some(reach);
            }
        }

        /// A mouse message on the icon.
        fn clicked(&self, hwnd: HWND, mouse: u32) {
            let Some(reach) = self.shown.borrow().clone() else { return };
            match mouse {
                WM_LBUTTONUP => reach.clicked(),
                WM_MBUTTONUP => reach.act(Act::Toggle),
                // SAFETY: on the window's thread.
                WM_RBUTTONUP => unsafe { menu(hwnd, &reach) },
                _ => {}
            }
        }
    }

    /// The program's icon at the notification area's size, shared: never destroyed.
    fn program_icon() -> HICON {
        // SAFETY: loads a resource of this executable.
        unsafe {
            let module = GetModuleHandleW(None).ok();
            let image = LoadImageW(module.map(Into::into), PCWSTR(PROGRAM_ICON as usize as *const u16), IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_SHARED);
            image.map(|h| HICON(h.0)).unwrap_or_default()
        }
    }

    /// Shows the tray menu at the pointer and does what is chosen.
    ///
    /// # Safety
    /// On `hwnd`'s thread.
    unsafe fn menu(hwnd: HWND, reach: &TrayReach) {
        // SAFETY: a menu made, shown and destroyed here, its labels alive while it is.
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let labels: Vec<Vec<u16>> = TRAY_MENU.iter().map(|act| act.map_or_else(Vec::new, |a| reach.words.of(a).encode_utf16().chain([0]).collect())).collect();
            for (place, (act, label)) in TRAY_MENU.iter().zip(&labels).enumerate() {
                let _ = match act {
                    Some(_) => AppendMenuW(menu, MF_STRING, place + 1, PCWSTR(label.as_ptr())),
                    None => AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()),
                };
            }
            let mut at = POINT::default();
            let _ = GetCursorPos(&mut at);
            // The menu closes on a click elsewhere only while its window is in front.
            let _ = SetForegroundWindow(hwnd);
            let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, at.x, at.y, None, hwnd, None);
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            if let Some(act) = tray_act(chosen.0) {
                reach.act(act);
            }
        }
    }

    impl Window {
        fn refresh(&self, hwnd: HWND) {
            self.again.set(true);
            let Ok(mut state) = self.state.try_borrow_mut() else { return };
            while self.again.replace(false) {
                if self.rebuild.replace(false) {
                    state.buttons_added = false;
                }
                state.refresh(hwnd, &self.current);
            }
        }
    }

    struct State {
        /// The media controls' own thread ([`on_a_thread`]), told each new state.
        smtc: Option<mpsc::Sender<Now>>,
        taskbar: Option<ITaskbarList3>,
        icons: Icons,
        buttons_added: bool,
        last_playing: Option<bool>,
    }

    impl State {
        fn ensure_thumbbar(&mut self, hwnd: HWND, playing: bool) {
            let Some(tb) = &self.taskbar else { return };
            let buttons = self.buttons(playing);
            // SAFETY: `tb` is initialized on this STA thread and `hwnd` is the top-level app window.
            let ok = unsafe { tb.ThumbBarAddButtons(hwnd, &buttons) }.is_ok();
            if ok {
                self.buttons_added = true;
                self.last_playing = Some(playing);
            }
        }

        fn buttons(&self, playing: bool) -> [THUMBBUTTON; 3] {
            let btn = |id: u32, icon: HICON, tip: &str| {
                let mut b = THUMBBUTTON {
                    dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
                    iId: id,
                    hIcon: icon,
                    dwFlags: THBF_ENABLED,
                    ..Default::default()
                };
                for (dst, ch) in b.szTip.iter_mut().zip(tip.encode_utf16()) {
                    *dst = ch;
                }
                b
            };
            [
                btn(BTN_PREV, self.icons.prev, "Previous"),
                btn(BTN_PLAY_PAUSE, if playing { self.icons.pause } else { self.icons.play }, if playing { "Pause" } else { "Play" }),
                btn(BTN_NEXT, self.icons.next, "Next"),
            ]
        }

        fn refresh(&mut self, hwnd: HWND, current: &Current) {
            let now = current.now();
            if let Some(smtc) = &self.smtc {
                let _ = smtc.send(now.clone());
            }
            if !self.buttons_added {
                self.ensure_thumbbar(hwnd, now.playing);
            } else if self.last_playing != Some(now.playing) {
                if let Some(tb) = &self.taskbar {
                    let buttons = self.buttons(now.playing);
                    // SAFETY: `tb` lives on this STA thread.
                    let _ = unsafe { tb.ThumbBarUpdateButtons(hwnd, &buttons) };
                }
                self.last_playing = Some(now.playing);
            }
        }
    }

    /// Runs the media controls on a thread of their own, in the multithreaded apartment, and gives what
    /// tells it each new state; the latest state of those waiting is shown. The shell reads a cover through
    /// the stream it is handed, from another process: one made on the window's thread is read through that
    /// thread, so Explorer's taskbar and flyouts wait on it while the app is busy (drawing its first
    /// frame, say). One made here is read on COM's own threads.
    fn on_a_thread(smtc: SystemMediaTransportControls) -> Option<mpsc::Sender<Now>> {
        let (tx, rx) = mpsc::channel::<Now>();
        let spawned = std::thread::Builder::new().name("nori-media-controls".into()).spawn(move || {
            // SAFETY: this thread's own apartment, which it never leaves.
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let mut last_art = None;
            while let Ok(mut now) = rx.recv() {
                while let Ok(later) = rx.try_recv() {
                    now = later;
                }
                crate::from_system("the media controls", || update_smtc(&smtc, &now, &mut last_art));
            }
        });
        spawned.inspect_err(|e| alog::info(&format!("media controls: no thread: {e}"))).ok().map(|_| tx)
    }

    /// Shows `n` in `smtc`; `last_art` is the cover last handed to its thumbnail, whether or not it took.
    fn update_smtc(smtc: &SystemMediaTransportControls, n: &Now, last_art: &mut Option<Arc<[u8]>>) {
        let status = match n.status() {
            Status::Playing => MediaPlaybackStatus::Playing,
            Status::Paused => MediaPlaybackStatus::Paused,
            Status::Stopped => MediaPlaybackStatus::Stopped,
        };
        let _ = smtc.SetPlaybackStatus(status);
        if let Ok(updater) = smtc.DisplayUpdater() {
            if n.index.is_some() {
                let _ = updater.SetType(MediaPlaybackType::Music);
                if let Ok(music) = updater.MusicProperties() {
                    let _ = music.SetTitle(&HSTRING::from(&n.title));
                    let _ = music.SetArtist(&HSTRING::from(&n.artist));
                    let _ = music.SetAlbumTitle(&HSTRING::from(&n.album));
                }
                let same_art = match (&*last_art, &n.art) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                };
                // The updater keeps its thumbnail until cleared: it is set once per cover.
                let running = (!same_art).then(|| recovery::step(Step::MediaCover)).flatten();
                if running.is_some() {
                    let thumb = n.art.as_deref().map(thumbnail_from_bytes).transpose().unwrap_or_else(|e| {
                        alog::info(&format!("media controls: cover thumbnail: {e}"));
                        None
                    });
                    if let Err(e) = updater.SetThumbnail(thumb.as_ref()) {
                        alog::info(&format!("media controls: setting the thumbnail: {e}"));
                    }
                    *last_art = n.art.clone();
                }
                // The system reads the cover as the update lands.
                let _ = updater.Update();
                drop(running);
            } else {
                *last_art = None;
                let _ = updater.ClearAll();
                let _ = updater.Update();
            }
        }
        if n.index.is_some() && n.length_ms > 0 {
            if let Ok(tl) = SystemMediaTransportControlsTimelineProperties::new() {
                let _ = tl.SetStartTime(TimeSpan { Duration: 0 });
                let _ = tl.SetMinSeekTime(TimeSpan { Duration: 0 });
                let _ = tl.SetEndTime(TimeSpan { Duration: n.length_ms.saturating_mul(10_000) });
                let _ = tl.SetMaxSeekTime(TimeSpan { Duration: n.length_ms.saturating_mul(10_000) });
                let _ = tl.SetPosition(TimeSpan { Duration: n.position_ms.max(0).saturating_mul(10_000) });
                let _ = smtc.UpdateTimelineProperties(&tl);
            }
        }
    }

    fn dispatch(current: &Current, action: Action) {
        match action {
            Action::Play => current.play(),
            Action::Pause => current.pause(),
            Action::Toggle => current.toggle(),
            Action::Next => current.next(),
            Action::Previous => current.previous(),
        }
    }

    unsafe fn setup_smtc(hwnd: HWND, current: Arc<Current>) -> Option<SystemMediaTransportControls> {
        let interop: ISystemMediaTransportControlsInterop = windows_core::factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>().ok()?;
        let smtc: SystemMediaTransportControls = unsafe { interop.GetForWindow(hwnd) }.ok()?;
        let _ = smtc.SetIsEnabled(true);
        let _ = smtc.SetIsPlayEnabled(true);
        let _ = smtc.SetIsPauseEnabled(true);
        let _ = smtc.SetIsStopEnabled(true);
        let _ = smtc.SetIsNextEnabled(true);
        let _ = smtc.SetIsPreviousEnabled(true);
        let btn_cur = current.clone();
        let _ = smtc.ButtonPressed(&TypedEventHandler::<SystemMediaTransportControls, SystemMediaTransportControlsButtonPressedEventArgs>::new(move |_, args| {
            crate::from_system("a button", || {
                if let Some(args) = args.as_ref() {
                    if let Ok(button) = args.Button() {
                        match button {
                            SystemMediaTransportControlsButton::Play => btn_cur.play(),
                            SystemMediaTransportControlsButton::Pause | SystemMediaTransportControlsButton::Stop => btn_cur.pause(),
                            SystemMediaTransportControlsButton::Next => btn_cur.next(),
                            SystemMediaTransportControlsButton::Previous => btn_cur.previous(),
                            _ => {}
                        }
                    }
                }
            });
            Ok(())
        }));
        let _ = smtc.PlaybackPositionChangeRequested(&TypedEventHandler::<SystemMediaTransportControls, PlaybackPositionChangeRequestedEventArgs>::new(move |_, args| {
            crate::from_system("a seek", || {
                if let Some(args) = args.as_ref() {
                    if let Ok(pos) = args.RequestedPlaybackPosition() {
                        current.seek((pos.Duration / 10_000).max(0));
                    }
                }
            });
            Ok(())
        }));
        Some(smtc)
    }

    /// The picture file `bytes` in a memory stream of its own, made synchronously: nothing on the window's
    /// thread waits on an async operation.
    fn thumbnail_from_bytes(bytes: &[u8]) -> windows_core::Result<RandomAccessStreamReference> {
        // SAFETY: the stream copies `bytes`; both calls take and return owned COM references.
        let stream: IRandomAccessStream = unsafe {
            let memory = SHCreateMemStream(Some(bytes)).ok_or_else(|| windows_core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY))?;
            CreateRandomAccessStreamOverStream(&memory, BSOS_DEFAULT)?
        };
        RandomAccessStreamReference::CreateFromStream(&stream)
    }

    fn make_icon(glyph: Glyph) -> HICON {
        let pixels = glyph_bgra(glyph);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: ICON_SIDE as i32,
                biHeight: -(ICON_SIDE as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: allocates a 32-bit DIB and 1-bit mask, builds an HICON, and frees the temporary bitmaps.
        unsafe {
            let mut bits: *mut c_void = std::ptr::null_mut();
            let Ok(color) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                return HICON::default();
            };
            if !bits.is_null() {
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
            }
            let mask = CreateBitmap(ICON_SIDE as i32, ICON_SIDE as i32, 1, 1, None);
            let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
            let icon = CreateIconIndirect(&info).unwrap_or_default();
            let _ = DeleteObject(color.into());
            let _ = DeleteObject(mask.into());
            icon
        }
    }

    /// A panic unwinding into Windows aborts: one is logged by the panic hook, and the message goes on to
    /// the window's own procedure as if this one had left it.
    unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _uid: usize, ref_data: usize) -> LRESULT {
        // SAFETY: as `handle`.
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { handle(hwnd, msg, wparam, lparam, ref_data) }))
            // SAFETY: the arguments Windows passed this subclass procedure.
            .unwrap_or_else(|_| unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) })
    }

    /// [`wnd_proc`]'s work. `ref_data` is the window's [`Window`], set with the subclass and freed here at
    /// `WM_NCDESTROY`; only shared references to it are made, as the procedure may be entered again.
    unsafe fn handle(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, ref_data: usize) -> LRESULT {
        let window = ref_data as *mut Window;
        // SAFETY: the box set with the subclass, alive until it is freed below.
        if let Some(w) = unsafe { window.as_ref() } {
            if msg == WM_NORI_REFRESH {
                w.refresh(hwnd);
                return LRESULT(0);
            }
            if msg == WM_NORI_TRAY || (w.tray.explorer_msg != 0 && msg == w.tray.explorer_msg) {
                w.tray.follow(hwnd, msg != WM_NORI_TRAY);
                if msg == WM_NORI_TRAY {
                    return LRESULT(0);
                }
            }
            if msg == WM_NORI_TRAY_EVENT {
                w.tray.clicked(hwnd, (lparam.0 as u32) & 0xFFFF);
                return LRESULT(0);
            }
            if w.taskbar_msg != 0 && msg == w.taskbar_msg {
                w.rebuild.set(true);
                w.refresh(hwnd);
            }
            if msg == WM_COMMAND && ((wparam.0 >> 16) as u32) == THBN_CLICKED {
                if let Some(action) = thumb_action((wparam.0 & 0xFFFF) as u32) {
                    dispatch(&w.current, action);
                    return LRESULT(0);
                }
            }
            if msg == WM_APPCOMMAND {
                let cmd = (((lparam.0 as usize) >> 16) & 0x0FFF) as u32;
                if let Some(action) = appcommand_action(cmd) {
                    dispatch(&w.current, action);
                    return LRESULT(1);
                }
            }
            // The user signs out or Windows shuts down, which ends the app without its event loop ending.
            if msg == WM_ENDSESSION && wparam.0 != 0 {
                nori_model::recovery::ended();
            }
            if msg == WM_NCDESTROY {
                *w.tray.wish.lock().unwrap_or_else(|p| p.into_inner()) = None;
                w.tray.follow(hwnd, false);
                // SAFETY: the arguments Windows passed this subclass procedure.
                let res = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
                // SAFETY: the subclass set in `attach`; the box is freed only when no call in progress
                // holds the state (one that does is under this one, and the window ends with the app).
                unsafe {
                    let _ = RemoveWindowSubclass(hwnd, Some(wnd_proc), SUBCLASS_ID);
                    if w.state.try_borrow_mut().is_ok() {
                        drop(Box::from_raw(window));
                    }
                }
                return res;
            }
        }
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    #[cfg(test)]
    mod tests {
        use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat, BitmapTransform, ColorManagementMode, ExifOrientationMode};
        use windows::Storage::Streams::{IRandomAccessStream, RandomAccessStreamReference};
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        use windows_core::Interface;

        use super::thumbnail_from_bytes;

        /// Open and decode the thumbnail as the shell does, returning its size and straight RGBA.
        fn drawn(thumb: &RandomAccessStreamReference) -> windows_core::Result<(u32, u32, Vec<u8>)> {
            let stream: IRandomAccessStream = thumb.OpenReadAsync()?.join()?.cast()?;
            let decoder = BitmapDecoder::CreateAsync(&stream)?.join()?;
            let transform = BitmapTransform::new()?;
            let pixels = decoder
                .GetPixelDataTransformedAsync(BitmapPixelFormat::Rgba8, BitmapAlphaMode::Straight, &transform, ExifOrientationMode::IgnoreExifOrientation, ColorManagementMode::DoNotColorManage)?
                .join()?
                .DetachPixelData()?;
            Ok((decoder.PixelWidth()?, decoder.PixelHeight()?, pixels.to_vec()))
        }

        /// The kinds of cover the controls are handed ([`crate::DRAWS_WEBP`]) come out of the system's decoder
        /// as their pictures, read twice as the shell may, on a window's STA thread as in the app.
        #[test]
        fn a_cover_of_each_kind_reads_back_as_its_picture() {
            // SAFETY: the test's own thread, as the app's window thread.
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().unwrap();
            // The file, Pillow's RGBA of it, and how far another decoder may land from it (mean, max).
            let covers = [
                ("jpeg", &include_bytes!("../../covers/testdata/photo.jpg")[..], &include_bytes!("../../covers/testdata/photo.jpg.rgba")[..], 2.0, 24),
                ("png", &include_bytes!("../../covers/testdata/alpha.png")[..], &include_bytes!("../../covers/testdata/alpha.png.rgba")[..], 0.0, 0),
            ];
            for (name, file, want, mean, max) in covers {
                let thumb = thumbnail_from_bytes(file).unwrap();
                for read in 0..2 {
                    let (width, height, got) = drawn(&thumb).unwrap_or_else(|e| panic!("{name}, read {read}: {e}"));
                    assert_eq!((width, height, got.len()), (40, 30, want.len()), "{name}");
                    let diffs = got.iter().zip(want).map(|(a, b)| a.abs_diff(*b));
                    let (sum, top) = diffs.fold((0u64, 0u8), |(s, t), d| (s + d as u64, t.max(d)));
                    let average = sum as f64 / want.len() as f64;
                    assert!(average <= mean && top <= max, "{name}: mean {average:.2}, max {top}");
                }
            }
            let gif = thumbnail_from_bytes(include_bytes!("../../covers/testdata/photo.gif")).unwrap();
            for _ in 0..2 {
                let (width, height, _) = drawn(&gif).unwrap();
                assert_eq!((width, height), (40, 30), "gif");
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub(crate) use native::Handle;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_media_commands_and_thumbbar_clicks_map_to_actions() {
        assert_eq!(appcommand_action(11), Some(Action::Next));
        assert_eq!(appcommand_action(12), Some(Action::Previous));
        assert_eq!(appcommand_action(13), Some(Action::Pause));
        assert_eq!(appcommand_action(14), Some(Action::Toggle));
        assert_eq!(appcommand_action(46), Some(Action::Play));
        assert_eq!(appcommand_action(47), Some(Action::Pause));
        assert_eq!(appcommand_action(99), None);

        assert_eq!(thumb_action(BTN_PREV), Some(Action::Previous));
        assert_eq!(thumb_action(BTN_PLAY_PAUSE), Some(Action::Toggle));
        assert_eq!(thumb_action(BTN_NEXT), Some(Action::Next));
        assert_eq!(thumb_action(99), None);
    }

    #[test]
    fn thumbbar_glyphs_render_non_empty_icons_with_clear_margins() {
        for g in [Glyph::Previous, Glyph::Play, Glyph::Pause, Glyph::Next] {
            let px = glyph_bgra(g);
            assert_eq!(px.len(), ICON_SIDE * ICON_SIDE * 4);
            let lit = px.as_chunks::<4>().0.iter().filter(|c| c[3] > 0).count();
            assert!(lit > 30 && lit < ICON_SIDE * ICON_SIDE / 2, "{g:?} lit pixels {lit}");
            // Top-left corner stays clear.
            assert_eq!(px[3], 0, "{g:?} corner should be transparent");
        }
    }
}

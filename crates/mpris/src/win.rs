//! Windows media controls: System Media Transport Controls (SMTC) for global hardware media keys
//! (`VK_MEDIA_*`), Windows media overlay metadata/artwork/timeline, direct `WM_APPCOMMAND` handling,
//! and taskbar thumbnail toolbar buttons (`ITaskbarList3::ThumbBarAddButtons`).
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
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::Arc;

    use windows::Foundation::{TimeSpan, TypedEventHandler};
    use windows::Media::{
        MediaPlaybackStatus, MediaPlaybackType, PlaybackPositionChangeRequestedEventArgs, SystemMediaTransportControls, SystemMediaTransportControlsButton,
        SystemMediaTransportControlsButtonPressedEventArgs, SystemMediaTransportControlsTimelineProperties,
    };
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
    use windows::Win32::UI::Shell::{DefSubclassProc, ITaskbarList3, RemoveWindowSubclass, SetWindowSubclass, TaskbarList, THBF_ENABLED, THB_FLAGS, THB_ICON, THB_TOOLTIP, THBN_CLICKED, THUMBBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, DestroyIcon, PostMessageW, RegisterWindowMessageW, HICON, ICONINFO, WM_APP, WM_APPCOMMAND, WM_COMMAND, WM_NCDESTROY,
    };
    use windows_core::{w, HSTRING};

    use super::{appcommand_action, glyph_bgra, thumb_action, Action, Glyph, BTN_NEXT, BTN_PLAY_PAUSE, BTN_PREV, ICON_SIDE};
    use crate::{Controls, Current, Now, Status};

    /// Posted to the main HWND whenever `Mpris::changed` or `Mpris::seeked` runs from any thread.
    const WM_NORI_REFRESH: u32 = WM_APP + 0x4E;
    const SUBCLASS_ID: usize = 0x4E4F_5249;

    pub(crate) struct Handle {
        hwnd: AtomicIsize,
    }

    impl Handle {
        pub(crate) fn new() -> Handle {
            Handle { hwnd: AtomicIsize::new(0) }
        }

        /// Attaches Windows SMTC, `WM_APPCOMMAND`, and `ITaskbarList3` thumbnail buttons to `hwnd`.
        /// Must be called on the UI thread that owns `hwnd`.
        pub(crate) fn attach(&self, hwnd: isize, current: Arc<Current>) {
            if hwnd == 0 || self.hwnd.swap(hwnd, Ordering::SeqCst) != 0 {
                return;
            }
            let raw = HWND(hwnd as *mut c_void);
            // SAFETY: called on the window's STA UI thread; `Box::into_raw` is reclaimed on `WM_NCDESTROY`.
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let taskbar_msg = RegisterWindowMessageW(w!("TaskbarButtonCreated"));
                let smtc = setup_smtc(raw, current.clone());
                let icons = Icons::new();
                let taskbar: Option<ITaskbarList3> = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).ok().and_then(|t: ITaskbarList3| t.HrInit().ok().map(|()| t));
                let mut state = Box::new(State {
                    current,
                    smtc,
                    taskbar,
                    taskbar_msg,
                    icons,
                    buttons_added: false,
                    last_playing: None,
                    last_art: None,
                    last_thumb: None,
                });
                state.ensure_thumbbar(raw);
                state.refresh(raw);
                let ptr = Box::into_raw(state);
                if !SetWindowSubclass(raw, Some(wnd_proc), SUBCLASS_ID, ptr as usize).as_bool() {
                    drop(Box::from_raw(ptr));
                    self.hwnd.store(0, Ordering::SeqCst);
                }
            }
        }

        pub(crate) fn notify(&self) {
            let hwnd = self.hwnd.load(Ordering::SeqCst);
            if hwnd != 0 {
                // SAFETY: `PostMessageW` is thread-safe for a live HWND; fails harmlessly if destroyed.
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd as *mut c_void)), WM_NORI_REFRESH, WPARAM(0), LPARAM(0));
                }
            }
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

    struct State {
        current: Arc<Current>,
        smtc: Option<SystemMediaTransportControls>,
        taskbar: Option<ITaskbarList3>,
        taskbar_msg: u32,
        icons: Icons,
        buttons_added: bool,
        last_playing: Option<bool>,
        last_art: Option<Arc<[u8]>>,
        last_thumb: Option<RandomAccessStreamReference>,
    }

    impl State {
        fn ensure_thumbbar(&mut self, hwnd: HWND) {
            let Some(tb) = &self.taskbar else { return };
            let playing = self.current.now().playing;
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

        fn refresh(&mut self, hwnd: HWND) {
            let now = self.current.now();
            if let Some(smtc) = self.smtc.clone() {
                self.update_smtc(&smtc, &now);
            }
            if !self.buttons_added {
                self.ensure_thumbbar(hwnd);
            } else if self.last_playing != Some(now.playing) {
                if let Some(tb) = &self.taskbar {
                    let buttons = self.buttons(now.playing);
                    // SAFETY: `tb` lives on this STA thread.
                    let _ = unsafe { tb.ThumbBarUpdateButtons(hwnd, &buttons) };
                }
                self.last_playing = Some(now.playing);
            }
        }

        fn update_smtc(&mut self, smtc: &SystemMediaTransportControls, n: &Now) {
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
                    let same_art = match (&self.last_art, &n.art) {
                        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                        (None, None) => true,
                        _ => false,
                    };
                    if !same_art {
                        self.last_thumb = n.art.as_deref().and_then(thumbnail_from_bytes);
                        self.last_art = n.art.clone();
                    }
                    let _ = updater.SetThumbnail(self.last_thumb.as_ref());
                    let _ = updater.Update();
                } else {
                    self.last_art = None;
                    self.last_thumb = None;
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
            Ok(())
        }));
        let _ = smtc.PlaybackPositionChangeRequested(&TypedEventHandler::<SystemMediaTransportControls, PlaybackPositionChangeRequestedEventArgs>::new(move |_, args| {
            if let Some(args) = args.as_ref() {
                if let Ok(pos) = args.RequestedPlaybackPosition() {
                    current.seek((pos.Duration / 10_000).max(0));
                }
            }
            Ok(())
        }));
        Some(smtc)
    }

    fn thumbnail_from_bytes(bytes: &[u8]) -> Option<RandomAccessStreamReference> {
        let stream = InMemoryRandomAccessStream::new().ok()?;
        let writer = DataWriter::CreateDataWriter(&stream).ok()?;
        writer.WriteBytes(bytes).ok()?;
        let _ = writer.StoreAsync().ok()?.join();
        let _ = writer.DetachStream();
        let _ = stream.Seek(0);
        RandomAccessStreamReference::CreateFromStream(&stream).ok()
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

    /// [`wnd_proc`]'s work. `ref_data` is the window's `State`, set with the subclass and freed here at
    /// `WM_NCDESTROY`.
    unsafe fn handle(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, ref_data: usize) -> LRESULT {
        let state = ref_data as *mut State;
        if !state.is_null() {
            let st = unsafe { &mut *state };
            if msg == WM_NORI_REFRESH {
                st.refresh(hwnd);
                return LRESULT(0);
            }
            if st.taskbar_msg != 0 && msg == st.taskbar_msg {
                st.buttons_added = false;
                st.ensure_thumbbar(hwnd);
            }
            if msg == WM_COMMAND && ((wparam.0 >> 16) as u32) == THBN_CLICKED {
                if let Some(action) = thumb_action((wparam.0 & 0xFFFF) as u32) {
                    dispatch(&st.current, action);
                    return LRESULT(0);
                }
            }
            if msg == WM_APPCOMMAND {
                let cmd = (((lparam.0 as usize) >> 16) & 0x0FFF) as u32;
                if let Some(action) = appcommand_action(cmd) {
                    dispatch(&st.current, action);
                    return LRESULT(1);
                }
            }
            if msg == WM_NCDESTROY {
                let res = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
                unsafe {
                    let _ = RemoveWindowSubclass(hwnd, Some(wnd_proc), SUBCLASS_ID);
                    drop(Box::from_raw(state));
                }
                return res;
            }
        }
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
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

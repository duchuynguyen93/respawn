//! Notification-area icon on its own thread.
//!
//! The thread owns a message-only window, the icon and the popup menu. [`spawn`] returns a
//! [`TrayHandle`] (send [`TrayCommand`]s with [`TrayHandle::send`]; it is `Send + Sync`) and,
//! separately, the `Receiver` of [`TrayEvent`]s so the two can live on different threads.
//!
//! The icon is added again when Explorer restarts (`TaskbarCreated`), and
//! while the first add keeps failing (Explorer not up yet at logon) it is retried every second.

use std::sync::mpsc::Receiver;

use crate::WinError;

/// What the user did with the icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    /// Left click, menu "Open", or a second instance asking to be shown.
    Open,
    Quit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayCommand {
    /// Replaces the tooltip (cut to 127 UTF-16 units). See [`tooltip`].
    SetTooltip(String),
    /// Replaces the menu labels.
    SetLabels { open: String, quit: String },
    /// Takes the icon out of the notification area; the thread keeps running.
    Remove,
    /// A balloon / toast from the tray icon (`NIF_INFO`). The title is cut to 63 and the body
    /// to 255 UTF-16 units. Ignored while the icon is not in the notification area.
    Notify { title: String, body: String },
}

/// `s` as UTF-16, at most `max` units, never ending in half a surrogate pair.
#[cfg(any(windows, test))]
pub(crate) fn clip_utf16(s: &str, max: usize) -> Vec<u16> {
    let mut units: Vec<u16> = s.encode_utf16().take(max).collect();
    if units.last().is_some_and(|u| (0xD800..0xDC00).contains(u)) {
        units.pop();
    }
    units
}

/// Tooltip text: `Respawn`, or `Respawn · Playing <title>`.
pub fn tooltip(playing: Option<&str>) -> String {
    match playing {
        Some(t) if !t.trim().is_empty() => format!("Respawn \u{b7} Playing {}", t.trim()),
        _ => "Respawn".to_string(),
    }
}

/// A running tray thread. Dropping it removes the icon and stops the thread.
pub struct TrayHandle {
    inner: imp::Inner,
}

impl TrayHandle {
    pub fn send(&self, command: TrayCommand) {
        self.inner.send(command);
    }
}

/// Starts the tray thread and waits until its window exists. `Err` means there is no tray (the
/// app should then quit on close instead of hiding).
pub fn spawn() -> Result<(TrayHandle, Receiver<TrayEvent>), WinError> {
    imp::spawn()
}

/// Class name of the tray's message-only window.
#[cfg(windows)]
pub(crate) const WINDOW_CLASS: &str = "Respawn.TrayWindow";

/// Sent by a second instance: show the window.
#[cfg(windows)]
pub(crate) const WM_WAKE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 2;

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub struct Inner;

    impl Inner {
        pub fn send(&self, _command: TrayCommand) {}
    }

    pub fn spawn() -> Result<(TrayHandle, Receiver<TrayEvent>), WinError> {
        Err(WinError::Unsupported)
    }
}

#[cfg(windows)]
mod imp {
    use std::cell::{Cell, RefCell};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::thread::JoinHandle;

    use windows::Win32::Foundation::{
        ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, GetCursorPos, GetMessageW, HICON, HMENU, HWND_MESSAGE, IDI_APPLICATION,
        KillTimer, LoadIconW, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage,
        RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer, TPM_RETURNCMD,
        TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, UnregisterClassW, WINDOW_EX_STYLE,
        WINDOW_STYLE, WM_APP, WM_CLOSE, WM_DESTROY, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_TIMER,
        WNDCLASSW,
    };
    use windows::core::{HSTRING, PCWSTR, w};

    use super::*;

    const ICON_ID: u32 = 1;
    /// Resource id of the exe's icon, set by the app's build script.
    const EXE_ICON_RESOURCE: usize = 1;
    const WM_TRAY: u32 = WM_APP + 1;
    const WM_COMMANDS: u32 = WM_APP + 3;
    const ID_OPEN: usize = 1;
    const ID_QUIT: usize = 2;
    const RETRY_TIMER: usize = 1;
    const RETRY_MS: u32 = 1000;
    const RETRY_MAX: u32 = 60;
    const TIP_MAX: usize = 127;

    // Window-procedure state. The window procedure re-enters while a menu is open, so each cell is
    // borrowed only for the instant it is read or written, never across a Win32 call.
    thread_local! {
        static EVENTS: RefCell<Option<Sender<TrayEvent>>> = const { RefCell::new(None) };
        static COMMANDS: RefCell<Option<Receiver<TrayCommand>>> = const { RefCell::new(None) };
        static TIP: RefCell<String> = RefCell::new(String::from("Respawn"));
        static LABELS: RefCell<(String, String)> =
            RefCell::new(("Open Respawn".into(), "Quit".into()));
        static ICON: Cell<isize> = const { Cell::new(0) };
        static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
        static ADDED: Cell<bool> = const { Cell::new(false) };
        static REMOVED: Cell<bool> = const { Cell::new(false) };
        static RETRIES: Cell<u32> = const { Cell::new(0) };
    }

    pub struct Inner {
        hwnd: isize,
        commands: Sender<TrayCommand>,
        thread: Option<JoinHandle<()>>,
    }

    impl Inner {
        pub fn send(&self, command: TrayCommand) {
            if self.commands.send(command).is_ok() {
                // SAFETY: posting to a window that may be gone is harmless (the call just fails).
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(self.hwnd as *mut _)),
                        WM_COMMANDS,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    }

    impl Drop for Inner {
        fn drop(&mut self) {
            // SAFETY: as in `send`.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(self.hwnd as *mut _)),
                    WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    pub fn spawn() -> Result<(TrayHandle, Receiver<TrayEvent>), WinError> {
        let (events_tx, events_rx) = mpsc::channel();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<isize, String>>(1);
        let thread = std::thread::Builder::new()
            .name("respawn-tray".into())
            .spawn(move || thread_main(events_tx, cmd_rx, ready_tx))
            .map_err(|e| WinError::Os(format!("tray thread: {e}")))?;
        match ready_rx.recv() {
            Ok(Ok(hwnd)) => Ok((
                TrayHandle {
                    inner: Inner {
                        hwnd,
                        commands: cmd_tx,
                        thread: Some(thread),
                    },
                },
                events_rx,
            )),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(WinError::Os(e))
            }
            Err(_) => Err(WinError::Os("tray thread ended during start".into())),
        }
    }

    fn emit(event: TrayEvent) {
        EVENTS.with(|e| {
            if let Some(tx) = e.borrow().as_ref() {
                let _ = tx.send(event);
            }
        });
    }

    fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: HICON(ICON.with(Cell::get) as *mut _),
            ..Default::default()
        };
        let tip = TIP.with(|t| t.borrow().clone());
        for (i, u) in tip.encode_utf16().take(TIP_MAX).enumerate() {
            nid.szTip[i] = u;
        }
        nid
    }

    /// Balloon text limits of `NOTIFYICONDATAW` (including the terminating NUL).
    const INFO_TITLE_MAX: usize = 64;
    const INFO_BODY_MAX: usize = 256;

    fn notify(hwnd: HWND, title: &str, body: &str) {
        if !ADDED.with(Cell::get) {
            return;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: ICON_ID,
            uFlags: NIF_INFO,
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        };
        for (i, u) in clip_utf16(title, INFO_TITLE_MAX - 1)
            .into_iter()
            .enumerate()
        {
            nid.szInfoTitle[i] = u;
        }
        for (i, u) in clip_utf16(body, INFO_BODY_MAX - 1).into_iter().enumerate() {
            nid.szInfo[i] = u;
        }
        // SAFETY: `nid` is fully initialised and outlives the call.
        if !unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool() {
            log::debug!("tray: notification failed");
        }
    }

    fn add_icon(hwnd: HWND) -> bool {
        let nid = icon_data(hwnd);
        // SAFETY: `nid` is fully initialised and outlives the call.
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool();
        ADDED.with(|a| a.set(ok));
        ok
    }

    fn modify_icon(hwnd: HWND) {
        if !ADDED.with(Cell::get) {
            return;
        }
        let nid = icon_data(hwnd);
        // SAFETY: as in `add_icon`.
        if !unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool() {
            log::debug!("tray: NIM_MODIFY failed");
        }
    }

    fn delete_icon(hwnd: HWND) {
        if ADDED.with(|a| a.replace(false)) {
            let nid = icon_data(hwnd);
            // SAFETY: as in `add_icon`.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
        }
    }

    fn load_icon() -> isize {
        // SAFETY: plain FFI; the resource id is passed as a MAKEINTRESOURCE value. Icons loaded
        // this way are shared and must not be destroyed.
        unsafe {
            let hinst = GetModuleHandleW(None).ok();
            let from_exe = hinst.and_then(|h| {
                LoadIconW(Some(h.into()), PCWSTR(EXE_ICON_RESOURCE as *const u16)).ok()
            });
            let icon = from_exe.or_else(|| LoadIconW(None, IDI_APPLICATION).ok());
            icon.map_or(0, |i| i.0 as isize)
        }
    }

    fn start_retry_timer(hwnd: HWND) {
        RETRIES.with(|r| r.set(0));
        // SAFETY: plain FFI call on our own window.
        unsafe {
            SetTimer(Some(hwnd), RETRY_TIMER, RETRY_MS, None);
        }
    }

    fn drain_commands(hwnd: HWND) {
        let cmds: Vec<TrayCommand> = COMMANDS.with(|c| {
            c.borrow()
                .as_ref()
                .map(|rx| rx.try_iter().collect())
                .unwrap_or_default()
        });
        for cmd in cmds {
            match cmd {
                TrayCommand::SetTooltip(s) => {
                    TIP.with(|t| *t.borrow_mut() = s);
                    modify_icon(hwnd);
                }
                TrayCommand::SetLabels { open, quit } => {
                    LABELS.with(|l| *l.borrow_mut() = (open, quit));
                }
                TrayCommand::Notify { title, body } => notify(hwnd, &title, &body),
                TrayCommand::Remove => {
                    REMOVED.with(|r| r.set(true));
                    // SAFETY: plain FFI call on our own window.
                    unsafe {
                        let _ = KillTimer(Some(hwnd), RETRY_TIMER);
                    }
                    delete_icon(hwnd);
                }
            }
        }
    }

    fn show_menu(hwnd: HWND) {
        let (open, quit) = LABELS.with(|l| l.borrow().clone());
        // SAFETY: plain FFI; the menu is destroyed before returning and the label strings
        // outlive the `AppendMenuW` calls.
        let picked = unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let _ = AppendMenuW(menu, MF_STRING, ID_OPEN, &HSTRING::from(open));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, ID_QUIT, &HSTRING::from(quit));
            let picked = track(menu, hwnd);
            let _ = DestroyMenu(menu);
            picked
        };
        match picked {
            ID_OPEN => emit(TrayEvent::Open),
            ID_QUIT => emit(TrayEvent::Quit),
            _ => {}
        }
    }

    /// # Safety
    /// `menu` and `hwnd` must be live.
    unsafe fn track(menu: HMENU, hwnd: HWND) -> usize {
        let mut pt = POINT::default();
        // SAFETY: per the function contract; `pt` is a valid out parameter.
        unsafe {
            let _ = GetCursorPos(&mut pt);
            // Required so the menu closes when the user clicks elsewhere.
            let _ = SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                None,
                hwnd,
                None,
            );
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            usize::try_from(cmd.0).unwrap_or(0)
        }
    }

    fn handle(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_TRAY => {
                match (lparam.0 as u32) & 0xFFFF {
                    WM_LBUTTONUP => emit(TrayEvent::Open),
                    WM_RBUTTONUP => show_menu(hwnd),
                    _ => {}
                }
                Some(LRESULT(0))
            }
            crate::tray::WM_WAKE => {
                emit(TrayEvent::Open);
                Some(LRESULT(0))
            }
            WM_COMMANDS => {
                drain_commands(hwnd);
                Some(LRESULT(0))
            }
            WM_TIMER if wparam.0 == RETRY_TIMER => {
                let done = ADDED.with(Cell::get)
                    || REMOVED.with(Cell::get)
                    || add_icon(hwnd)
                    || RETRIES.with(|r| {
                        r.set(r.get() + 1);
                        r.get() >= RETRY_MAX
                    });
                if done {
                    // SAFETY: plain FFI call on our own window.
                    unsafe {
                        let _ = KillTimer(Some(hwnd), RETRY_TIMER);
                    }
                }
                Some(LRESULT(0))
            }
            WM_CLOSE => {
                // SAFETY: destroying our own window from its own thread.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                Some(LRESULT(0))
            }
            WM_DESTROY => {
                delete_icon(hwnd);
                // SAFETY: plain FFI call; ends this thread's message loop.
                unsafe { PostQuitMessage(0) };
                Some(LRESULT(0))
            }
            m if m != 0 && m == TASKBAR_CREATED.with(Cell::get) => {
                // Explorer restarted: its icons are gone.
                ADDED.with(|a| a.set(false));
                if !REMOVED.with(Cell::get) && !add_icon(hwnd) {
                    start_retry_timer(hwnd);
                }
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    unsafe extern "system" fn wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // A panic must not unwind through the OS.
        match catch_unwind(AssertUnwindSafe(|| handle(hwnd, msg, wparam, lparam))) {
            Ok(Some(r)) => r,
            // SAFETY: forwarding the arguments we were given.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    fn create_window() -> Result<HWND, String> {
        let class = HSTRING::from(WINDOW_CLASS);
        // SAFETY: plain FFI calls; `class` outlives them.
        unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandle: {e}"))?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(class.as_ptr()),
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(format!(
                    "RegisterClass: {}",
                    windows::core::Error::from_thread()
                ));
            }
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                &class,
                w!("Respawn tray"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hinst.into()),
                None,
            )
            .map_err(|e| format!("CreateWindow: {e}"))
        }
    }

    fn thread_main(
        events: Sender<TrayEvent>,
        commands: Receiver<TrayCommand>,
        ready: mpsc::SyncSender<Result<isize, String>>,
    ) {
        let hwnd = match create_window() {
            Ok(h) => h,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        EVENTS.with(|e| *e.borrow_mut() = Some(events));
        COMMANDS.with(|c| *c.borrow_mut() = Some(commands));
        ICON.with(|i| i.set(load_icon()));
        // SAFETY: plain FFI call.
        let created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        TASKBAR_CREATED.with(|t| t.set(created));
        if !add_icon(hwnd) {
            log::warn!("tray: first add failed (Explorer not ready?); retrying");
            start_retry_timer(hwnd);
        }
        let _ = ready.send(Ok(hwnd.0 as isize));

        let mut msg = MSG::default();
        // SAFETY: standard message loop on the thread that owns the window; `GetMessageW`
        // returns 0 on WM_QUIT and -1 on error.
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let class = HSTRING::from(WINDOW_CLASS);
            if let Ok(hinst) = GetModuleHandleW(None) {
                let _ = UnregisterClassW(&class, Some(hinst.into()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_text() {
        assert_eq!(tooltip(None), "Respawn");
        assert_eq!(tooltip(Some("  ")), "Respawn");
        assert_eq!(tooltip(Some("Hades II")), "Respawn \u{b7} Playing Hades II");
    }

    #[test]
    fn notification_text_is_clipped_on_a_code_point() {
        assert_eq!(
            clip_utf16("abc", 63),
            "abc".encode_utf16().collect::<Vec<_>>()
        );
        assert_eq!(clip_utf16("abcdef", 3).len(), 3);
        // U+1F3AE is a surrogate pair: cutting between its halves drops the half.
        let cut = clip_utf16("ab\u{1F3AE}", 3);
        assert_eq!(cut, "ab".encode_utf16().collect::<Vec<_>>());
        assert_eq!(clip_utf16("ab\u{1F3AE}", 4).len(), 4);
        assert!(clip_utf16("", 5).is_empty());
    }

    #[test]
    fn handle_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<TrayHandle>();
    }

    #[test]
    fn off_windows_spawn_is_unsupported() {
        if !cfg!(windows) {
            assert!(matches!(spawn(), Err(WinError::Unsupported)));
        }
    }
}

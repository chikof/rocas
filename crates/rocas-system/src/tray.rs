//! The icon in the notification area of Windows and its menu.
//!
//! The hidden window behind it is there without an icon too: it is how another
//! rocas asks this one to stop, and how Windows says that the session ends.

use std::cell::RefCell;
use std::ffi::{OsStr, c_void};
use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::mpsc;
use std::time::Duration;
use std::{io, mem, ptr, thread};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON,
    NIF_MESSAGE,
    NIF_SHOWTIP,
    NIF_TIP,
    NIM_ADD,
    NIM_DELETE,
    NIM_MODIFY,
    NIM_SETVERSION,
    NIN_SELECT,
    NOTIFYICON_VERSION_4,
    NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW,
    CreatePopupMenu,
    CreateWindowExW,
    DefWindowProcW,
    DestroyIcon,
    DestroyMenu,
    DispatchMessageW,
    FindWindowW,
    GetCursorPos,
    GetMessageW,
    GetSystemMetrics,
    HMENU,
    IMAGE_ICON,
    LoadImageW,
    MB_ICONWARNING,
    MB_OK,
    MB_SETFOREGROUND,
    MF_CHECKED,
    MF_GRAYED,
    MF_POPUP,
    MF_SEPARATOR,
    MF_STRING,
    MSG,
    MessageBoxW,
    PostMessageW,
    RegisterClassW,
    RegisterWindowMessageW,
    SM_CXSMICON,
    SM_CYSMICON,
    SMTO_NORMAL,
    SendMessageTimeoutW,
    SetForegroundWindow,
    SetMenuDefaultItem,
    TPM_RIGHTBUTTON,
    TrackPopupMenu,
    TranslateMessage,
    WM_APP,
    WM_CLOSE,
    WM_COMMAND,
    WM_CONTEXTMENU,
    WM_ENDSESSION,
    WM_NULL,
    WNDCLASSW,
};

const CLASS: &str = "RocasTray";
const WM_ICON: u32 = WM_APP + 1;
const WM_REMOVE: u32 = WM_APP + 2;
/// `NIN_SELECT` with the keyboard; windows-sys has no name for it.
const NIN_KEYSELECT: u32 = NIN_SELECT + 1;
/// How long a session that ends waits for the daemon.
const GOODBYE: Duration = Duration::from_secs(4);

/// One line of the menu.
pub enum Item {
    /// Only text.
    Label(String),
    /// The first one is what a click on the icon does.
    Button {
        id: u16,
        text: String,
    },
    Check {
        id: u16,
        text: String,
        on: bool,
    },
    Menu {
        text: String,
        items: Vec<Self>,
    },
    Line,
}

/// What the icon shows and does. Everything is called on the icon's thread.
pub trait Tray: Send {
    /// Shown when the mouse rests on the icon.
    fn tip(&self) -> String;
    /// The menu, asked for each time it opens.
    fn menu(&mut self) -> Vec<Item>;
    /// A line was chosen. The error is shown to the user.
    fn click(&mut self, id: u16) -> Result<(), String>;
    /// The user, another rocas or the end of the session wants rocas to stop.
    fn quit(&mut self);
}

struct State {
    /// `None` while one of its methods runs.
    tray: Option<Box<dyn Tray>>,
    /// The icon is wanted.
    icon: bool,
    /// Explorer sends this when it starts, and knows no icons then.
    explorer_started: u32,
}

/// The window behind the icon, for [`remove`].
static WINDOW: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref()
        .encode_wide()
        .chain([0])
        .collect()
}

/// Shows the icon, if `icon`, for the daemon that keeps its files in
/// `state_dir`. Returns once the daemon can be asked to stop.
pub fn spawn(state_dir: &Path, icon: bool, tray: Box<dyn Tray>) -> io::Result<()> {
    let title = wide(state_dir);
    let (tell, ready) = mpsc::channel();
    thread::Builder::new()
        .name("tray".into())
        .spawn(move || match create(&title, icon, tray) {
            Ok(()) => {
                let _ = tell.send(Ok(()));
                serve();
            },
            Err(error) => {
                let _ = tell.send(Err(error));
            },
        })?;
    ready
        .recv()
        .unwrap_or_else(|_| Err(io::Error::other("the thread of the icon ended")))
}

fn create(title: &[u16], icon: bool, tray: Box<dyn Tray>) -> io::Result<()> {
    let class = wide(CLASS);
    let started = wide("TaskbarCreated");
    // SAFETY: every text ends in NUL and outlives its call; `on_message` has
    // the signature of a window procedure and lives as long as the process.
    unsafe {
        let module = GetModuleHandleW(ptr::null());
        let description = WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: module,
            lpszClassName: class.as_ptr(),
            ..mem::zeroed()
        };
        RegisterClassW(&raw const description);
        STATE.with_borrow_mut(|state| {
            *state = Some(State {
                tray: Some(tray),
                icon,
                explorer_started: RegisterWindowMessageW(started.as_ptr()),
            });
        });
        // Not a message-only window: those hear nothing of explorer or of the
        // end of the session.
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            module,
            ptr::null(),
        );
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        WINDOW.store(window, Ordering::Release);
        notify(window, NIM_ADD);
    }
    Ok(())
}

fn serve() {
    // SAFETY: `message` outlives every call that gets it.
    unsafe {
        let mut message: MSG = mem::zeroed();
        while GetMessageW(&raw mut message, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&raw const message);
            DispatchMessageW(&raw const message);
        }
    }
}

/// Takes the icon away, for when the daemon has ended: Windows would show it
/// until the mouse passes over it. Does nothing if there is none.
pub fn remove() {
    let window = WINDOW.load(Ordering::Acquire);
    if window.is_null() {
        return;
    }
    // SAFETY: takes no pointers but the window, which lives as long as the
    // process. The time limit is for a thread that waits for the session to
    // end.
    unsafe {
        SendMessageTimeoutW(window, WM_REMOVE, 0, 0, SMTO_NORMAL, 1000, ptr::null_mut());
    }
}

/// The icon goes and does not come back.
fn take_away(window: HWND) {
    notify(window, NIM_DELETE);
    STATE.with_borrow_mut(|state| {
        if let Some(state) = state {
            state.icon = false;
        }
    });
}

/// Runs `f` on the tray. It is taken out meanwhile: menus and message boxes
/// deliver messages of their own, which then find nothing.
fn with<T>(f: impl FnOnce(&mut dyn Tray) -> T) -> Option<T> {
    let mut tray = STATE.with_borrow_mut(|state| state.as_mut()?.tray.take())?;
    let result = f(tray.as_mut());
    STATE.with_borrow_mut(|state| {
        if let Some(state) = state {
            state.tray = Some(tray);
        }
    });
    Some(result)
}

/// Adds, changes or removes the icon. Fails quietly when explorer does not run
/// yet: it says when it does.
fn notify(window: HWND, what: u32) {
    if !STATE.with_borrow(|state| {
        state
            .as_ref()
            .is_some_and(|state| state.icon)
    }) {
        return;
    }
    let tip = with(|tray| tray.tip()).unwrap_or_default();
    // SAFETY: the struct may be all zeroes and says its own size; the icon is
    // resource 1 of this program, which build.rs puts there, or null.
    unsafe {
        let mut data: NOTIFYICONDATAW = mem::zeroed();
        data.cbSize = u32::try_from(size_of::<NOTIFYICONDATAW>()).expect("it is small");
        data.hWnd = window;
        data.uID = 1;
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = WM_ICON;
        data.hIcon = LoadImageW(
            GetModuleHandleW(ptr::null()),
            ptr::without_provenance(1),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            0,
        );
        let room = data.szTip.len() - 1;
        for (to, unit) in data
            .szTip
            .iter_mut()
            .zip(tip.encode_utf16().take(room))
        {
            *to = unit;
        }
        Shell_NotifyIconW(what, &raw const data);
        if what == NIM_ADD {
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            Shell_NotifyIconW(NIM_SETVERSION, &raw const data);
        }
        // The taskbar has a copy.
        DestroyIcon(data.hIcon);
    }
}

extern "system" fn on_message(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let low = |value: usize| u16::try_from(value & 0xFFFF).expect("masked");
    match message {
        WM_ICON => match u32::from(low(l.cast_unsigned())) {
            WM_CONTEXTMENU => show_menu(window),
            NIN_SELECT | NIN_KEYSELECT => click(window, None),
            _ => {},
        },
        // From the menu; a control, which there is none of, would have a
        // handle.
        WM_COMMAND if l == 0 => click(window, Some(low(w))),
        WM_REMOVE => take_away(window),
        WM_CLOSE => {
            take_away(window);
            with(|tray| tray.quit());
        },
        WM_ENDSESSION if w != 0 => {
            take_away(window);
            with(|tray| tray.quit());
            // The process is ended when this returns. It ends by itself before
            // that, once its jobs are stopped.
            thread::sleep(GOODBYE);
        },
        _ => {
            let explorer = STATE.with_borrow(|state| {
                state
                    .as_ref()
                    .map(|state| state.explorer_started)
            });
            if explorer == Some(message) {
                notify(window, NIM_ADD);
            }
            // SAFETY: passes on what Windows sent.
            return unsafe { DefWindowProcW(window, message, w, l) };
        },
    }
    0
}

/// Does what the line `id` says, or the first button of the menu.
fn click(window: HWND, id: Option<u16>) {
    let result = with(|tray| {
        let id = id.or_else(|| {
            tray.menu()
                .iter()
                .find_map(|item| match item {
                    Item::Button { id, .. } => Some(*id),
                    _ => None,
                })
        });
        id.map_or(Ok(()), |id| tray.click(id))
    });
    notify(window, NIM_MODIFY);
    if let Some(Err(error)) = result {
        log::error!("{error}");
        warn(&error);
    }
}

fn show_menu(window: HWND) {
    let Some(items) = with(|tray| tray.menu()) else { return };
    // SAFETY: the menu is made and destroyed here; the window is this
    // thread's. The rest is how Microsoft says to do it: without the window in
    // front, the menu would not close by a click elsewhere.
    unsafe {
        let menu = CreatePopupMenu();
        fill(menu, &items);
        if let Some(Item::Button { id, .. }) = items
            .iter()
            .find(|item| matches!(item, Item::Button { .. }))
        {
            SetMenuDefaultItem(menu, u32::from(*id), 0);
        }
        let mut at: POINT = mem::zeroed();
        GetCursorPos(&raw mut at);
        SetForegroundWindow(window);
        TrackPopupMenu(menu, TPM_RIGHTBUTTON, at.x, at.y, 0, window, ptr::null());
        PostMessageW(window, WM_NULL, 0, 0);
        DestroyMenu(menu);
    }
}

fn fill(menu: HMENU, items: &[Item]) {
    // In a menu, `&` marks the letter to press.
    let text = |text: &str| wide(text.replace('&', "&&"));
    for item in items {
        // SAFETY: the menus are valid and every text ends in NUL and outlives
        // its call. A submenu belongs to its menu from then on.
        unsafe {
            match item {
                Item::Label(label) => {
                    AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, text(label).as_ptr());
                },
                Item::Button { id, text: label } => {
                    AppendMenuW(menu, MF_STRING, usize::from(*id), text(label).as_ptr());
                },
                Item::Check { id, text: label, on } => {
                    let mark = if *on { MF_CHECKED } else { 0 };
                    AppendMenuW(menu, MF_STRING | mark, usize::from(*id), text(label).as_ptr());
                },
                Item::Menu { text: label, items } => {
                    let sub = CreatePopupMenu();
                    fill(sub, items);
                    AppendMenuW(menu, MF_POPUP, sub.addr(), text(label).as_ptr());
                },
                Item::Line => {
                    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
                },
            }
        }
    }
}

/// Shows `text` in a window of its own and waits until it is closed.
pub fn warn(text: &str) {
    let (text, title) = (wide(text), wide("Rocas"));
    // SAFETY: both texts end in NUL and outlive the call.
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONWARNING | MB_SETFOREGROUND,
        );
    }
}

/// Asks the daemon that keeps its files in `state_dir` to stop.
pub fn ask_to_quit(state_dir: &Path) -> io::Result<()> {
    post(state_dir, WM_CLOSE, 0)
}

fn post(state_dir: &Path, message: u32, w: WPARAM) -> io::Result<()> {
    let (class, title) = (wide(CLASS), wide(state_dir));
    // SAFETY: both texts end in NUL and outlive the call; a window that is gone
    // meanwhile makes the second call fail.
    unsafe {
        let window = FindWindowW(class.as_ptr(), title.as_ptr());
        if window.is_null() {
            return Err(io::Error::other(
                "the running rocas is older than 3.1 or of another user; end it in the Task Manager",
            ));
        }
        if PostMessageW(window, message, w, 0) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Sender;

    use super::*;

    struct Fake(Sender<String>);

    impl Tray for Fake {
        fn tip(&self) -> String {
            "é".repeat(500)
        }

        fn menu(&mut self) -> Vec<Item> {
            vec![Item::Line, Item::Button { id: 7, text: "Settings".into() }]
        }

        fn click(&mut self, id: u16) -> Result<(), String> {
            self.0
                .send(format!("click {id}"))
                .map_err(|error| error.to_string())
        }

        fn quit(&mut self) {
            let _ = self.0.send("quit".into());
        }
    }

    #[test]
    fn lines_and_requests_reach_the_tray() {
        let folder = std::env::temp_dir().join(format!("rocas-tray-{}", std::process::id()));
        assert!(ask_to_quit(&folder).is_err(), "nobody is there yet");
        let (tx, rx) = mpsc::channel();
        spawn(&folder, true, Box::new(Fake(tx))).expect("a hidden window");
        let next = || {
            rx.recv_timeout(Duration::from_secs(10))
                .expect("a message")
        };

        post(&folder, WM_COMMAND, 3).expect("the window is there");
        assert_eq!(next(), "click 3");
        // A click on the icon does what the first button does.
        let window = LPARAM::try_from(NIN_SELECT).expect("small");
        let (class, title) = (wide(CLASS), wide(&folder));
        // SAFETY: as in `post`.
        unsafe {
            let found = FindWindowW(class.as_ptr(), title.as_ptr());
            PostMessageW(found, WM_ICON, 0, window);
        }
        assert_eq!(next(), "click 7");
        ask_to_quit(&folder).expect("the window is there");
        assert_eq!(next(), "quit");
    }
}

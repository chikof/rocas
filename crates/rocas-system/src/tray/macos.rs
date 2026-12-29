//! The icon in the menu bar. macOS wants it on the main thread, so the daemon
//! runs on another one; see [`beside`].

use std::cell::RefCell;
use std::ffi::c_void;
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, PoisonError};
use std::{io, mem, process, thread};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{
    AnyThread as _,
    DefinedClass as _,
    MainThreadMarker,
    MainThreadOnly,
    define_class,
    msg_send,
    sel,
};
use objc2_app_kit::{
    NSAlert,
    NSApplication,
    NSApplicationActivationPolicy,
    NSApplicationDelegate,
    NSApplicationTerminateReply,
    NSControlStateValueOff,
    NSControlStateValueOn,
    NSImage,
    NSMenu,
    NSMenuDelegate,
    NSMenuItem,
    NSStatusBar,
    NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{
    NSActivityOptions,
    NSData,
    NSObject,
    NSObjectProtocol,
    NSProcessInfo,
    NSSize,
    NSString,
};

use super::{Item, Tray};

/// The width and height of the icon, in points; the menu bar is a bit higher.
const SIZE: f64 = 24.0;

/// An icon to show: its picture and what it does.
type Wanted = (&'static [u8], Box<dyn Tray>);

/// To the main thread, while it waits for an icon to show.
static MAIN: Mutex<Option<Sender<Wanted>>> = Mutex::new(None);

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    safe fn CGSessionCopyCurrentDictionary() -> *const c_void;
}

/// Runs `daemon`, which may call [`start`], and tells whether it succeeded.
/// Call it on the main thread. Where there is a menu bar this never returns:
/// the process ends with the daemon.
pub fn beside(daemon: impl FnOnce() -> bool + Send + 'static) -> bool {
    // Null over ssh and before anybody is logged in, where AppKit would end the
    // process. The few bytes it returns otherwise are leaked, once.
    if CGSessionCopyCurrentDictionary().is_null() {
        return daemon();
    }
    let (tell, wanted) = mpsc::channel();
    *MAIN
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(tell);
    let started = thread::Builder::new()
        .name("daemon".into())
        .spawn(move || {
            // An icon without a daemon would only look as if rocas worked.
            let result = panic::catch_unwind(AssertUnwindSafe(daemon));
            process::exit(i32::from(!result.unwrap_or(false)));
        });
    if let Err(error) = started {
        log::error!("Cannot start the thread of the daemon: {error}");
        return false;
    }
    if let Ok((picture, tray)) = wanted.recv() {
        show(picture, tray);
    }
    // No icon: the process ends with the other thread.
    loop {
        thread::park();
    }
}

/// Shows an icon with this PNG. Without a menu bar it does nothing.
pub fn start(picture: &'static [u8], tray: Box<dyn Tray>) -> io::Result<()> {
    let main = MAIN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    main.map_or(Ok(()), |main| {
        main.send((picture, tray))
            .map_err(|_| io::Error::other("the main thread is gone"))
    })
}

struct State {
    tray: RefCell<Box<dyn Tray>>,
    item: Retained<NSStatusItem>,
}

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and there is no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = State]
    struct Delegate;

    // SAFETY: it asks for nothing.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: the signature is that of the protocol.
    unsafe impl NSMenuDelegate for Delegate {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            let items = self.ivars().tray.borrow_mut().menu();
            menu.removeAllItems();
            self.fill(menu, items);
        }
    }

    // SAFETY: the signature is that of the protocol.
    unsafe impl NSApplicationDelegate for Delegate {
        /// The user logs out. The process ends by itself once its jobs are
        /// stopped.
        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _app: &NSApplication) -> NSApplicationTerminateReply {
            self.ivars().tray.borrow_mut().quit();
            NSApplicationTerminateReply::TerminateLater
        }
    }

    impl Delegate {
        #[unsafe(method(chosen:))]
        fn chosen(&self, item: &NSMenuItem) {
            let Ok(id) = u16::try_from(item.tag()) else { return };
            // Not borrowed any more while the message is open.
            let result = self.ivars().tray.borrow_mut().click(id);
            self.refresh();
            if let Err(error) = result {
                log::error!("{error}");
                warn(self.mtm(), &error);
            }
        }
    }
);

impl Delegate {
    fn new(mtm: MainThreadMarker, state: State) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(state);
        // SAFETY: the initializer of NSObject has this signature.
        unsafe { msg_send![super(this), init] }
    }

    fn refresh(&self) {
        let State { tray, item } = self.ivars();
        let tray = tray.borrow();
        if let Some(button) = item.button(self.mtm()) {
            button.setToolTip(Some(&NSString::from_str(&tray.tip())));
            button.setAppearsDisabled(tray.paused());
        }
    }

    fn fill(&self, menu: &NSMenu, items: Vec<Item>) {
        let mtm = self.mtm();
        // Otherwise AppKit switches the lines on and off as it sees fit.
        menu.setAutoenablesItems(false);
        for item in items {
            let line = match item {
                Item::Line => NSMenuItem::separatorItem(mtm),
                Item::Label(text) => {
                    let line = titled(mtm, &text);
                    line.setEnabled(false);
                    line
                },
                Item::Button { id, text } => self.active(&text, id),
                Item::Check { id, text, on } => {
                    let line = self.active(&text, id);
                    line.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
                    line
                },
                Item::Menu { text, items } => {
                    let sub = NSMenu::new(mtm);
                    self.fill(&sub, items);
                    let line = titled(mtm, &text);
                    line.setSubmenu(Some(&sub));
                    line
                },
            };
            menu.addItem(&line);
        }
    }

    fn active(&self, text: &str, id: u16) -> Retained<NSMenuItem> {
        let line = titled(self.mtm(), text);
        line.setTag(isize::try_from(id).expect("16 bits fit"));
        // SAFETY: `chosen:` takes the item that sends it, and this object lives
        // as long as the process.
        unsafe {
            line.setTarget(Some(self));
            line.setAction(Some(sel!(chosen:)));
        }
        line
    }
}

fn titled(mtm: MainThreadMarker, text: &str) -> Retained<NSMenuItem> {
    let line = NSMenuItem::new(mtm);
    line.setTitle(&NSString::from_str(text));
    line
}

/// Shows the icon and handles it until the process ends.
fn show(picture: &[u8], tray: Box<dyn Tray>) {
    let mtm = MainThreadMarker::new().expect("rocas calls this on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    // No icon in the Dock.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    // Apps without a window are slowed down, and the daemon is in this one.
    mem::forget(NSProcessInfo::processInfo().beginActivityWithOptions_reason(
        NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
        &NSString::from_str("handles new files"),
    ));

    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(picture));
        if let Some(image) = &image {
            image.setSize(NSSize::new(SIZE, SIZE));
        }
        button.setImage(image.as_deref());
    }
    let menu = NSMenu::new(mtm);
    let delegate = Delegate::new(mtm, State { tray: RefCell::new(tray), item });
    menu.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    delegate
        .ivars()
        .item
        .setMenu(Some(&menu));
    delegate.refresh();
    app.run();
}

/// Shows `text` in a window of its own and waits until it is closed.
fn warn(mtm: MainThreadMarker, text: &str) {
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str("Rocas"));
    alert.setInformativeText(&NSString::from_str(text));
    #[expect(deprecated, reason = "its successor needs macOS 14")]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    alert.runModal();
}

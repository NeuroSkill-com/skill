// SPDX-License-Identifier: GPL-3.0-only
//! `neuroskill://` links on macOS. The system hands an app the URLs it is
//! opened with as Apple Events ("get URL", `GURL`), not as arguments, and
//! winit does not pass those on: an object registered with the shared
//! `NSAppleEventManager` takes them and hands each URL to `sink`. Register
//! before the event loop runs, so the link that launched the app arrives too.

use std::sync::OnceLock;

use skill_objc::objc2::AllocAnyThread;
use skill_objc::{AnyObject, Id, NSObject, Retained, class, define_class, msg_send, sel};

// UserNotifications: Notification Center, as this app's.
#[link(name = "UserNotifications", kind = "framework")]
unsafe extern "C" {}

/// `kInternetEventClass` and `kAEGetURL`: both the four characters `GURL`.
const GURL: u32 = u32::from_be_bytes(*b"GURL");
/// `keyDirectObject`: `----`, the event's URL.
const KEY_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");

/// `kCoreEventClass` and `kAEReopenApplication`: the app opened again (its
/// Dock icon, Finder) while it runs.
const AEVT: u32 = u32::from_be_bytes(*b"aevt");
const RAPP: u32 = u32::from_be_bytes(*b"rapp");

type Sink = Box<dyn Fn(String) + Send + Sync>;
static SINK: OnceLock<Sink> = OnceLock::new();
static REOPENED: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "SkillUrlEventHandler"]
    struct UrlEventHandler;

    impl UrlEventHandler {
        #[unsafe(method(handleGetURLEvent:withReplyEvent:))]
        fn handle_get_url(&self, event: &AnyObject, _reply: &AnyObject) {
            // [[event paramDescriptorForKeyword:keyDirectObject] stringValue]
            // SAFETY: `event` is the NSAppleEventDescriptor the manager passes;
            // the method takes an AEKeyword (u32) and returns a descriptor or nil.
            let desc: Option<Id> = unsafe { msg_send![event, paramDescriptorForKeyword: KEY_DIRECT_OBJECT] };
            // SAFETY: `d` is an NSAppleEventDescriptor; `stringValue` returns an
            // NSString or nil.
            let url: Option<Id> = desc.and_then(|d| unsafe { msg_send![&*d, stringValue] });
            if let (Some(url), Some(sink)) = (url, SINK.get()) {
                sink(skill_objc::string(&url));
            }
        }

        #[unsafe(method(handleReopenEvent:withReplyEvent:))]
        fn handle_reopen(&self, _event: &AnyObject, _reply: &AnyObject) {
            if let Some(reopened) = REOPENED.get() {
                reopened();
            }
        }
    }
);

/// Asks WidgetKit to reload every widget's timeline, so the desktop widgets
/// show a session starting or stopping now rather than at their next
/// scheduled refresh. Nothing on a macOS without WidgetKit (the framework is
/// weak-linked: the class is then absent).
pub fn reload_widgets() {
    let Some(cls) = skill_objc::class_named(c"WGWidgetCenter") else {
        return;
    };
    // SAFETY: the class exists (checked); `sharedCenter` returns the shared
    // WGWidgetCenter and `reloadAllTimelines` takes no arguments.
    unsafe {
        let center: Option<Id> = msg_send![cls, sharedCenter];
        if let Some(center) = center {
            let _: () = msg_send![&*center, reloadAllTimelines];
        }
    }
}

/// Puts `window` in front of the other apps' windows and the app to the fore:
/// macOS does neither for an app started from a terminal, whose window would
/// open behind it.
pub fn bring_forward(window: &winit::window::Window) {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = window.window_handle() else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else {
        return;
    };
    let view = h.ns_view.as_ptr().cast::<AnyObject>();
    // SAFETY: the view is the live window's, its handle given out on the main
    // thread; the window is checked for nil, the app object always is there.
    unsafe {
        let win: *mut AnyObject = msg_send![view, window];
        if win.is_null() {
            return;
        }
        let _: () = msg_send![win, orderFrontRegardless];
        let _: () = msg_send![win, makeKeyWindow];
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, activateIgnoringOtherApps: true];
    }
}

/// Whether macOS is asked for less transparency (Accessibility → Display →
/// Reduce transparency): then no glass.
/// The app bundle's identifier (`None` run as a bare binary).
pub fn bundle_identifier() -> Option<String> {
    // SAFETY: the main bundle always exists; its identifier is an NSString or nil.
    unsafe {
        let bundle: *mut AnyObject = msg_send![class!(NSBundle), mainBundle];
        if bundle.is_null() {
            return None;
        }
        let id: *mut AnyObject = msg_send![bundle, bundleIdentifier];
        id.as_ref().map(skill_objc::string)
    }
}

/// A notification in Notification Center, as this app's. The first asks the
/// user's leave (once: the system remembers the answer) and is shown if it
/// is given. Nothing outside an app bundle (a bare binary has no place there).
pub fn notify(title: &str, body: &str) {
    use skill_objc::block2::RcBlock;
    use skill_objc::{Bool, ns_string};
    /// `UNAuthorizationOptionSound | UNAuthorizationOptionAlert`.
    const SOUND_AND_ALERT: usize = (1 << 1) | (1 << 2);
    if bundle_identifier().is_none() {
        return;
    }
    let (title, body) = (title.to_string(), body.to_string());
    let post = move || {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        // SAFETY: UserNotifications' documented API: a mutable content with
        // NSString title and body, a request with an NSString identifier and
        // no trigger (deliver now), added with no completion handler.
        unsafe {
            let content: Id = msg_send![class!(UNMutableNotificationContent), new];
            let _: () = msg_send![&content, setTitle: &*ns_string(&title)];
            let _: () = msg_send![&content, setBody: &*ns_string(&body)];
            let none: Option<&AnyObject> = None;
            let request: Id = msg_send![
                class!(UNNotificationRequest),
                requestWithIdentifier: &*ns_string(&format!("neuroskill-{nanos}")),
                content: &*content,
                trigger: none
            ];
            let center: Id = msg_send![class!(UNUserNotificationCenter), currentNotificationCenter];
            let no_handler: Option<&skill_objc::block2::Block<dyn Fn(*mut AnyObject)>> = None;
            let _: () = msg_send![&center, addNotificationRequest: &*request, withCompletionHandler: no_handler];
        }
    };
    // (answered at once once asked; posted only when allowed)
    let then = RcBlock::new(move |allowed: Bool, _: *mut AnyObject| {
        if allowed.as_bool() {
            post();
        }
    });
    // SAFETY: the center exists in an app bundle (checked above); the block
    // takes (BOOL granted, NSError *) and is copied by the framework.
    unsafe {
        let center: Id = msg_send![class!(UNUserNotificationCenter), currentNotificationCenter];
        let _: () = msg_send![&center, requestAuthorizationWithOptions: SOUND_AND_ALERT, completionHandler: &*then];
    }
}

pub fn reduce_transparency() -> bool {
    // SAFETY: NSWorkspace's shared instance always exists; the property is a BOOL.
    unsafe {
        let ws: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        !ws.is_null() && msg_send![ws, accessibilityDisplayShouldReduceTransparency]
    }
}

/// Frosted glass: the system's blur of what is behind the window, under the
/// window's content (which must be drawn see-through over it). An effect
/// view put in the window's frame below the content view, sized with it.
pub fn frost(window: &winit::window::Window) {
    use skill_objc::CGRect as NSRect;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = window.window_handle() else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else {
        return;
    };
    let view = h.ns_view.as_ptr().cast::<AnyObject>();
    // SAFETY: the live window's view, on the main thread; every object is
    // checked for nil before it is used; the effect view is retained by the
    // frame it is added to.
    unsafe {
        let win: *mut AnyObject = msg_send![view, window];
        if win.is_null() {
            return;
        }
        let content: *mut AnyObject = msg_send![win, contentView];
        if content.is_null() {
            return;
        }
        let frame: *mut AnyObject = msg_send![content, superview];
        if frame.is_null() {
            return;
        }
        // The window and the layer drawn into are see-through: opaque, the
        // layer's alpha is not looked at.
        let _: () = msg_send![win, setOpaque: false];
        let clear: *mut AnyObject = msg_send![class!(NSColor), clearColor];
        let _: () = msg_send![win, setBackgroundColor: clear];
        let layer: *mut AnyObject = msg_send![view, layer];
        if !layer.is_null() {
            let _: () = msg_send![layer, setOpaque: false];
        }
        let bounds: NSRect = msg_send![content, frame];
        // Liquid Glass where the system has it (macOS 26 on); else a sidebar's blur.
        if let Some(glass) = skill_objc::class_named(c"NSGlassEffectView") {
            let fx: *mut AnyObject = msg_send![glass, alloc];
            let fx: *mut AnyObject = msg_send![fx, initWithFrame: bounds];
            if fx.is_null() {
                return;
            }
            const WIDTH_AND_HEIGHT_SIZABLE: usize = 2 | 16;
            const BELOW: isize = -1;
            let _: () = msg_send![fx, setAutoresizingMask: WIDTH_AND_HEIGHT_SIZABLE];
            let _: () = msg_send![frame, addSubview: fx, positioned: BELOW, relativeTo: content];
            let _: () = msg_send![fx, release];
            return;
        }
        let fx: *mut AnyObject = msg_send![class!(NSVisualEffectView), alloc];
        let fx: *mut AnyObject = msg_send![fx, initWithFrame: bounds];
        if fx.is_null() {
            return;
        }
        // As a sidebar is (what is behind shows through, blurred), blending what is behind the window,
        // always active (not dimmed when the app is not in front).
        const SIDEBAR: isize = 7;
        const BEHIND_WINDOW: isize = 0;
        const ACTIVE: isize = 1;
        const WIDTH_AND_HEIGHT_SIZABLE: usize = 2 | 16;
        const BELOW: isize = -1;
        let _: () = msg_send![fx, setMaterial: SIDEBAR];
        let _: () = msg_send![fx, setBlendingMode: BEHIND_WINDOW];
        let _: () = msg_send![fx, setState: ACTIVE];
        let _: () = msg_send![fx, setAutoresizingMask: WIDTH_AND_HEIGHT_SIZABLE];
        let _: () = msg_send![frame, addSubview: fx, positioned: BELOW, relativeTo: content];
        let _: () = msg_send![fx, release];
    }
}

/// Calls `reopened` when the app is opened while it runs. Once the event
/// loop does: AppKit puts its own handler there as it launches.
pub fn on_reopen(reopened: impl Fn() + Send + Sync + 'static) {
    if REOPENED.set(Box::new(reopened)).is_ok() {
        handle(sel!(handleReopenEvent:withReplyEvent:), AEVT, RAPP);
    }
}

/// Hands every `neuroskill://` URL macOS opens the app with to `sink`.
pub fn listen(sink: impl Fn(String) + Send + Sync + 'static) {
    if SINK.set(Box::new(sink)).is_ok() {
        handle(sel!(handleGetURLEvent:withReplyEvent:), GURL, GURL);
    }
}

/// Has the handler's `selector` called for the Apple Event `class`/`id`.
fn handle(selector: skill_objc::Sel, class: u32, id: u32) {
    // SAFETY: NSObject's `init` on a freshly allocated instance of a class
    // with no ivars of its own.
    let handler: Retained<UrlEventHandler> = unsafe { msg_send![UrlEventHandler::alloc(), init] };
    // SAFETY: a class method returning the shared NSAppleEventManager.
    let manager: Id = unsafe { msg_send![class!(NSAppleEventManager), sharedAppleEventManager] };
    // SAFETY: the handler object answers the selector, with the signature
    // the manager calls it with; class and ID are AEEventClass/AEEventID (u32).
    unsafe {
        let _: () = msg_send![
            &*manager,
            setEventHandler: &*handler,
            andSelector: selector,
            forEventClass: class,
            andEventID: id
        ];
    }
    // The manager does not retain its handlers: this one lives as the app does.
    std::mem::forget(handler);
}

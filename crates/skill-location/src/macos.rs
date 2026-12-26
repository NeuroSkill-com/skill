// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! macOS CoreLocation backend.

use crate::types::{LocationAuthStatus, LocationError, LocationFix, LocationSource};

// ── Concurrency ──────────────────────────────────────────────────────────────
//
// CLLocationManager delivers delegate callbacks on the run loop of the thread
// that created it, so every call below creates its manager on the CALLING
// thread and spins that thread's run loop until done or timed out.
//
// Never hop to the main queue: skill-daemon's main thread runs tokio and never
// drains the main dispatch queue, so dispatch_sync(main) hung forever (POST
// /v1/settings/location-enabled never returned) and dispatch_async(main) +
// semaphore always burned the full timeout + 5 s before the IP fallback.

use std::cell::{Cell, RefCell};

use skill_objc::objc2::{AllocAnyThread, DefinedClass, Encode, Encoding, RefEncode};
use skill_objc::{
    autoreleasepool, class, date_from_now, define_class, error_text, msg_send, unix_time, AnyObject, Bool, Id, NSObject,
};

#[link(name = "CoreLocation", kind = "framework")]
extern "C" {
    static kCLLocationAccuracyBest: f64;
}
#[link(name = "Foundation", kind = "framework")]
extern "C" {
    static NSDefaultRunLoopMode: &'static AnyObject;
}

/// `CLAuthorizationStatus` (int32): on macOS the only granted status is
/// AuthorizedAlways (AuthorizedWhenInUse is iOS-only).
const NOT_DETERMINED: i32 = 0;
const RESTRICTED: i32 = 1;
const DENIED: i32 = 2;
const AUTHORIZED_ALWAYS: i32 = 3;

/// `CLLocationCoordinate2D`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Coordinate {
    latitude: f64,
    longitude: f64,
}
// SAFETY: CoreLocation's encoding of this #[repr(C)] pair of doubles.
unsafe impl Encode for Coordinate {
    const ENCODING: Encoding = Encoding::Struct("CLLocationCoordinate2D", &[f64::ENCODING, f64::ENCODING]);
}
// SAFETY: as above.
unsafe impl RefEncode for Coordinate {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

/// What the delegate has heard.
#[derive(Default)]
struct Heard {
    location: RefCell<Option<Id>>,
    error: RefCell<Option<String>>,
    auth: Cell<i32>,
    done: Cell<bool>,
}

// A CLLocationManagerDelegate: the manager looks the methods up at run time
// (respondsToSelector:), so the protocol need not be declared.
define_class!(
    #[unsafe(super(NSObject))]
    #[name = "SkillLocationDelegate"]
    #[ivars = Heard]
    struct Delegate;

    impl Delegate {
        #[unsafe(method(locationManager:didUpdateLocations:))]
        fn did_update(&self, _manager: &AnyObject, locations: &AnyObject) {
            // SAFETY: `locations` is the NSArray of CLLocation the manager passes.
            let last: Option<Id> = unsafe { msg_send![locations, lastObject] };
            if let Some(last) = last {
                self.ivars().location.replace(Some(last));
            }
            self.ivars().done.set(true);
        }

        #[unsafe(method(locationManager:didFailWithError:))]
        fn did_fail(&self, _manager: &AnyObject, error: &AnyObject) {
            self.ivars().error.replace(Some(error_text(error)));
            self.ivars().done.set(true);
        }

        #[unsafe(method(locationManagerDidChangeAuthorization:))]
        fn did_change_authorization(&self, manager: &AnyObject) {
            let status = authorization(manager);
            self.ivars().auth.set(status);
            // Wake the spin loop for any terminal state (granted or denied).
            if status != NOT_DETERMINED {
                self.ivars().done.set(true);
            }
        }
    }
);

impl Delegate {
    fn new(auth: i32) -> skill_objc::Retained<Self> {
        let this = Self::alloc().set_ivars(Heard::default());
        // SAFETY: NSObject's `init`, on a class adding only ivars.
        let this: skill_objc::Retained<Self> = unsafe { msg_send![super(this), init] };
        this.ivars().auth.set(auth);
        this
    }
}

/// A manager's `authorizationStatus`.
fn authorization(manager: &AnyObject) -> i32 {
    // SAFETY: a CLLocationManager; the getter returns CLAuthorizationStatus (int32).
    unsafe { msg_send![manager, authorizationStatus] }
}

/// A manager on this thread, and its status.
fn manager() -> (Id, i32) {
    // SAFETY: a new CLLocationManager (alloc + init), on this thread.
    let mgr: Id = unsafe { msg_send![class!(CLLocationManager), new] };
    let status = authorization(&mgr);
    (mgr, status)
}

fn is_authorized(s: i32) -> bool {
    s == AUTHORIZED_ALWAYS
}

/// `mgr.delegate = del` (or nil). The manager holds it weakly.
fn set_delegate(mgr: &AnyObject, del: Option<&Delegate>) {
    let del: Option<&AnyObject> = del.map(|d| d.as_ref());
    // SAFETY: setDelegate: takes an object or nil.
    unsafe {
        let _: () = msg_send![mgr, setDelegate: del];
    }
}

/// Spins this thread's run loop until `del` is done or `timeout_secs` pass.
fn spin_until_done(del: &Delegate, timeout_secs: f64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(timeout_secs.max(0.0));
    // SAFETY: the current thread's run loop always exists.
    let run_loop: Id = unsafe { msg_send![class!(NSRunLoop), currentRunLoop] };
    while !del.ivars().done.get() && std::time::Instant::now() < deadline {
        // runMode returns NO at once when the loop has no sources; sleep then
        // so a thread without CoreLocation sources does not busy-spin.
        // SAFETY: a mode Foundation defines and a date; returns a BOOL.
        let ran: Bool =
            unsafe { msg_send![&run_loop, runMode: NSDefaultRunLoopMode, beforeDate: &*date_from_now(0.05)] };
        if !ran.as_bool() {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

// ── Public API ───────────────────────────────────────────────────────────────

pub fn auth_status() -> LocationAuthStatus {
    let status = autoreleasepool(|_| manager().1);
    match status {
        NOT_DETERMINED => LocationAuthStatus::NotDetermined,
        RESTRICTED => LocationAuthStatus::Restricted,
        DENIED => LocationAuthStatus::Denied,
        _ => LocationAuthStatus::Authorized,
    }
}

/// Asks for location access; whether it is (or becomes) granted. Blocks
/// this thread for up to `timeout_secs`.
pub fn request_access(timeout_secs: f64) -> bool {
    autoreleasepool(|_| {
        let (mgr, status) = manager();
        if is_authorized(status) {
            return true;
        }
        if status != NOT_DETERMINED {
            return false;
        }
        let del = Delegate::new(status);
        // The delegate outlives its use here: the manager holds it weakly,
        // and is let go of it below.
        set_delegate(&mgr, Some(&del));
        // SAFETY: a no-argument request on the manager.
        unsafe {
            let _: () = msg_send![&mgr, requestWhenInUseAuthorization];
        }
        spin_until_done(&del, timeout_secs);
        set_delegate(&mgr, None);
        is_authorized(del.ivars().auth.get())
    })
}

/// The current location. Blocks this thread for up to `timeout_secs`.
pub fn fetch(timeout_secs: f64) -> Result<LocationFix, LocationError> {
    autoreleasepool(|_| {
        let (mgr, status) = manager();
        if !is_authorized(status) {
            return Err(LocationError::NotAuthorized(format!(
                "location not authorized (status={status})"
            )));
        }
        let del = Delegate::new(status);
        set_delegate(&mgr, Some(&del));
        // SAFETY: the accuracy is a constant CoreLocation defines; both are
        // plain setters/requests on the manager.
        unsafe {
            let _: () = msg_send![&mgr, setDesiredAccuracy: kCLLocationAccuracyBest];
            let _: () = msg_send![&mgr, requestLocation];
        }
        spin_until_done(&del, timeout_secs);
        set_delegate(&mgr, None);

        let heard = del.ivars();
        let (location, error) = (heard.location.take(), heard.error.take());
        match (location, error) {
            (Some(loc), _) => Ok(fix(&loc)),
            (None, Some(e)) => Err(LocationError::Failed(e)),
            (None, None) => Err(LocationError::Timeout),
        }
    })
}

/// `loc` as a fix: a negative accuracy, speed or course is one not known.
fn fix(loc: &AnyObject) -> LocationFix {
    let opt = |v: f64| if v.is_nan() || v < 0.0 { None } else { Some(v) };
    // SAFETY: plain getters on a CLLocation CoreLocation gave: a coordinate
    // struct, doubles, and the timestamp NSDate.
    let (at, altitude, h, v, speed, course, time) = unsafe {
        let at: Coordinate = msg_send![loc, coordinate];
        let altitude: f64 = msg_send![loc, altitude];
        let h: f64 = msg_send![loc, horizontalAccuracy];
        let v: f64 = msg_send![loc, verticalAccuracy];
        let speed: f64 = msg_send![loc, speed];
        let course: f64 = msg_send![loc, course];
        let timestamp: Id = msg_send![loc, timestamp];
        (at, altitude, h, v, speed, course, unix_time(&timestamp))
    };
    LocationFix {
        latitude: at.latitude,
        longitude: at.longitude,
        altitude: (!altitude.is_nan()).then_some(altitude),
        horizontal_accuracy: opt(h),
        vertical_accuracy: opt(v),
        speed: opt(speed),
        course: opt(course),
        timestamp: time,
        country: None,
        region: None,
        city: None,
        timezone: None,
        source: LocationSource::CoreLocation,
    }
}

#[cfg(test)]
mod tests {
    /// The status is read through CoreLocation (no dialog: nothing is asked),
    /// and a fix without access is refused rather than waited for.
    #[test]
    fn the_status_is_read() {
        let s = super::auth_status();
        assert_eq!(s, super::auth_status(), "{s:?}");
        if s != crate::types::LocationAuthStatus::Authorized {
            assert!(matches!(
                super::fetch(1.0),
                Err(crate::types::LocationError::NotAuthorized(_))
            ));
        }
    }
}

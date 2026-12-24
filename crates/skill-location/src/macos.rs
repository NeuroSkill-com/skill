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

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass};
use objc2_core_location::{
    kCLLocationAccuracyBest, CLAuthorizationStatus, CLLocation, CLLocationManager, CLLocationManagerDelegate,
};
use objc2_foundation::{
    NSArray, NSDate, NSDefaultRunLoopMode, NSError, NSObject, NSObjectProtocol, NSRunLoop, NSThread,
};

/// What the delegate has heard.
#[derive(Default)]
struct Heard {
    location: RefCell<Option<Retained<CLLocation>>>,
    error: RefCell<Option<String>>,
    auth: Cell<i32>,
    done: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "SkillLocationDelegate"]
    #[ivars = Heard]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl CLLocationManagerDelegate for Delegate {
        #[unsafe(method(locationManager:didUpdateLocations:))]
        fn did_update(&self, _manager: &CLLocationManager, locations: &NSArray<CLLocation>) {
            if let Some(last) = locations.lastObject() {
                self.ivars().location.replace(Some(last));
            }
            self.ivars().done.set(true);
        }

        #[unsafe(method(locationManager:didFailWithError:))]
        fn did_fail(&self, _manager: &CLLocationManager, error: &NSError) {
            self.ivars()
                .error
                .replace(Some(error.localizedDescription().to_string()));
            self.ivars().done.set(true);
        }

        #[unsafe(method(locationManagerDidChangeAuthorization:))]
        fn did_change_authorization(&self, manager: &CLLocationManager) {
            // SAFETY: a plain getter on the manager calling back.
            let status = unsafe { manager.authorizationStatus() };
            self.ivars().auth.set(status.0);
            // Wake the spin loop for any terminal state (granted or denied).
            if status != CLAuthorizationStatus::NotDetermined {
                self.ivars().done.set(true);
            }
        }
    }
);

impl Delegate {
    fn new(auth: CLAuthorizationStatus) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Heard::default());
        // SAFETY: NSObject's `init`, on a class adding only ivars.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.ivars().auth.set(auth.0);
        this
    }
}

/// A manager on this thread, and its status.
fn manager() -> (Retained<CLLocationManager>, CLAuthorizationStatus) {
    // SAFETY: a new manager, on this thread.
    let mgr = unsafe { CLLocationManager::new() };
    // SAFETY: a plain getter.
    let status = unsafe { mgr.authorizationStatus() };
    (mgr, status)
}

/// On macOS the only granted status is AuthorizedAlways
/// (AuthorizedWhenInUse is iOS-only).
fn is_authorized(s: CLAuthorizationStatus) -> bool {
    s == CLAuthorizationStatus::AuthorizedAlways
}

/// Spins this thread's run loop until `del` is done or `timeout_secs` pass.
fn spin_until_done(del: &Delegate, timeout_secs: f64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(timeout_secs.max(0.0));
    let run_loop = NSRunLoop::currentRunLoop();
    while !del.ivars().done.get() && std::time::Instant::now() < deadline {
        // runMode returns NO at once when the loop has no sources; sleep then
        // so a thread without CoreLocation sources does not busy-spin.
        // SAFETY: a mode Foundation defines.
        let mode = unsafe { NSDefaultRunLoopMode };
        if !run_loop.runMode_beforeDate(mode, &NSDate::dateWithTimeIntervalSinceNow(0.05)) {
            NSThread::sleepForTimeInterval(0.05);
        }
    }
}

// ── Public API ───────────────────────────────────────────────────────────────

pub fn auth_status() -> LocationAuthStatus {
    let status = autoreleasepool(|_| manager().1);
    match status {
        CLAuthorizationStatus::NotDetermined => LocationAuthStatus::NotDetermined,
        CLAuthorizationStatus::Restricted => LocationAuthStatus::Restricted,
        CLAuthorizationStatus::Denied => LocationAuthStatus::Denied,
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
        if status != CLAuthorizationStatus::NotDetermined {
            return false;
        }
        let del = Delegate::new(status);
        // SAFETY: the delegate outlives its use here (the manager holds it
        // weakly, and is let go below it).
        unsafe {
            mgr.setDelegate(Some(ProtocolObject::from_ref(&*del)));
            mgr.requestWhenInUseAuthorization();
        }
        spin_until_done(&del, timeout_secs);
        // SAFETY: as above.
        unsafe { mgr.setDelegate(None) };
        is_authorized(CLAuthorizationStatus(del.ivars().auth.get()))
    })
}

/// The current location. Blocks this thread for up to `timeout_secs`.
pub fn fetch(timeout_secs: f64) -> Result<LocationFix, LocationError> {
    autoreleasepool(|_| {
        let (mgr, status) = manager();
        if !is_authorized(status) {
            return Err(LocationError::NotAuthorized(format!(
                "location not authorized (status={})",
                status.0
            )));
        }
        let del = Delegate::new(status);
        // SAFETY: the delegate outlives its use here (let go of below); the
        // accuracy is a constant CoreLocation defines.
        unsafe {
            mgr.setDelegate(Some(ProtocolObject::from_ref(&*del)));
            mgr.setDesiredAccuracy(kCLLocationAccuracyBest);
            mgr.requestLocation();
        }
        spin_until_done(&del, timeout_secs);
        // SAFETY: as above.
        unsafe { mgr.setDelegate(None) };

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
fn fix(loc: &CLLocation) -> LocationFix {
    let opt = |v: f64| if v.is_nan() || v < 0.0 { None } else { Some(v) };
    // SAFETY: plain getters on a location CoreLocation gave.
    let (at, altitude, h, v, speed, course, time) = unsafe {
        (
            loc.coordinate(),
            loc.altitude(),
            loc.horizontalAccuracy(),
            loc.verticalAccuracy(),
            loc.speed(),
            loc.course(),
            loc.timestamp().timeIntervalSince1970(),
        )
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

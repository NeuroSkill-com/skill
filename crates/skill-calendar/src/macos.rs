// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! macOS EventKit calendar bridge (msg_send on skill-objc).
//!
//! On macOS 14+ access is asked for with `requestFullAccessToEvents…`; before
//! it, with the older `requestAccessToEntityType…`.

use std::sync::mpsc;
use std::time::Duration;

use skill_objc::block2::RcBlock;
use skill_objc::{autoreleasepool, class, date, msg_send, non_empty, sel, unix_time, AnyObject, Bool, Id};

use crate::types::{AuthStatus, CalendarEvent};

#[link(name = "EventKit", kind = "framework")]
extern "C" {}

/// How long a permission dialog is waited for.
const ASK_TIMEOUT: Duration = Duration::from_secs(30);

/// `EKEntityTypeEvent`.
const ENTITY_EVENT: usize = 0;

// EKAuthorizationStatus (NSInteger).
const NOT_DETERMINED: isize = 0;
const RESTRICTED: isize = 1;
const DENIED: isize = 2;
/// `EKAuthorizationStatusFullAccess` (`…Authorized` before macOS 14).
const FULL_ACCESS: isize = 3;
const WRITE_ONLY: isize = 4;

fn status() -> isize {
    // SAFETY: a class method taking an EKEntityType, returning the status.
    unsafe { msg_send![class!(EKEventStore), authorizationStatusForEntityType: ENTITY_EVENT] }
}

pub fn auth_status() -> AuthStatus {
    match status() {
        FULL_ACCESS => AuthStatus::Authorized,
        DENIED => AuthStatus::Denied,
        RESTRICTED => AuthStatus::Restricted,
        _ => AuthStatus::NotDetermined,
    }
}

/// Asks `store` for full access to events, waiting for the answer (up to
/// [`ASK_TIMEOUT`]): whether it was granted.
fn ask(store: &AnyObject) -> bool {
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |granted: Bool, _error: *mut AnyObject| {
        let _ = tx.send(granted.as_bool());
    });
    // SAFETY: the block lives until EventKit lets go of it (it is copied);
    // it only sends on a channel, from whatever thread it is called on.
    // macOS 14 renamed the request; the store answers one or the other.
    unsafe {
        if skill_objc::responds(store, sel!(requestFullAccessToEventsWithCompletion:)) {
            let _: () = msg_send![store, requestFullAccessToEventsWithCompletion: &*done];
        } else {
            let _: () = msg_send![store, requestAccessToEntityType: ENTITY_EVENT, completion: &*done];
        }
    }
    rx.recv_timeout(ASK_TIMEOUT).unwrap_or(false)
}

/// Asks for full calendar access, waiting for the dialog to be answered:
/// whether it was granted.
pub fn request_access() -> bool {
    autoreleasepool(|_| ask(&new_store()))
}

fn new_store() -> Id {
    // SAFETY: EKEventStore's plain `new` (alloc + init).
    unsafe { msg_send![class!(EKEventStore), new] }
}

/// The events between `start_utc` and `end_utc` (unix seconds), asking for
/// access first when it has not been given (or only to add events).
pub fn fetch_events(start_utc: i64, end_utc: i64) -> anyhow::Result<Vec<CalendarEvent>> {
    autoreleasepool(|_| {
        let store = new_store();
        let mut status = status();
        if matches!(status, NOT_DETERMINED | WRITE_ONLY) {
            ask(&store);
            status = self::status();
        }
        // Only full access reads events: write-only adds them, no more.
        match status {
            FULL_ACCESS => {}
            WRITE_ONLY => anyhow::bail!("calendar_write_only_access"),
            _ => anyhow::bail!("calendar_access_denied"),
        }
        let (start, end) = (date(start_utc as f64), date(end_utc as f64));
        // SAFETY: two dates and every calendar (nil); the predicate is an
        // NSPredicate, the result an NSArray of EKEvent.
        let events: Id = unsafe {
            let none: Option<&AnyObject> = None;
            let matching: Id =
                msg_send![&store, predicateForEventsWithStartDate: &*start, endDate: &*end, calendars: none];
            msg_send![&store, eventsMatchingPredicate: &*matching]
        };
        Ok(skill_objc::array(&events).iter().map(|ev| event(ev)).collect())
    })
}

// EKEventStatus (NSInteger).
const TENTATIVE: isize = 2;
const CANCELED: isize = 3;
// EKRecurrenceFrequency (NSInteger).
const WEEKLY: isize = 1;
const MONTHLY: isize = 2;
const YEARLY: isize = 3;

/// `ev` as a [`CalendarEvent`]: its recurrence a simple RRULE rebuilt from
/// its first rule (frequency and interval), not expanded.
fn event(ev: &AnyObject) -> CalendarEvent {
    // SAFETY: plain getters on an EKEvent EventKit gave: NSString/NSDate/
    // NSArray/EKCalendar objects (nullable where `Option`), NSInteger
    // status/frequency/interval and a BOOL.
    unsafe {
        let status: isize = msg_send![ev, status];
        let status = match status {
            TENTATIVE => "tentative",
            CANCELED => "cancelled",
            _ => "confirmed",
        };
        let rules: Option<Id> = msg_send![ev, recurrenceRules];
        let rule: Option<Id> = rules.and_then(|r| msg_send![&r, firstObject]);
        let recurrence = rule.map(|rule| {
            let freq: isize = msg_send![&rule, frequency];
            let freq = match freq {
                WEEKLY => "WEEKLY",
                MONTHLY => "MONTHLY",
                YEARLY => "YEARLY",
                _ => "DAILY",
            };
            let interval: isize = msg_send![&rule, interval];
            match interval {
                n if n > 1 => format!("FREQ={freq};INTERVAL={n}"),
                _ => format!("FREQ={freq}"),
            }
        });
        let id: Option<Id> = msg_send![ev, eventIdentifier];
        let title: Option<Id> = msg_send![ev, title];
        let location: Option<Id> = msg_send![ev, location];
        let notes: Option<Id> = msg_send![ev, notes];
        let start: Id = msg_send![ev, startDate];
        let end: Id = msg_send![ev, endDate];
        let all_day: Bool = msg_send![ev, isAllDay];
        let calendar: Option<Id> = msg_send![ev, calendar];
        let calendar_title: Option<Id> = calendar.and_then(|c| msg_send![&c, title]);
        CalendarEvent {
            id: non_empty(id.as_deref()).unwrap_or_default(),
            title: non_empty(title.as_deref()).unwrap_or_default(),
            start_utc: unix_time(&start) as i64,
            end_utc: unix_time(&end) as i64,
            all_day: all_day.as_bool(),
            location: non_empty(location.as_deref()),
            notes: non_empty(notes.as_deref()),
            calendar: non_empty(calendar_title.as_deref()),
            status: status.to_string(),
            recurrence,
        }
    }
}

#[cfg(test)]
mod tests {
    /// The status is read through EventKit (no dialog: nothing is asked).
    #[test]
    fn the_status_is_read() {
        let s = super::auth_status();
        assert_eq!(s, super::auth_status(), "{s:?}");
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//! macOS EventKit calendar bridge (through objc2).
//!
//! On macOS 14+ access is asked for with `requestFullAccessToEvents…`; before
//! it, with the older `requestAccessToEntityType…`.

use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::Bool;
use objc2::{available, AllocAnyThread};
use objc2_event_kit::{
    EKAuthorizationStatus, EKEntityType, EKEvent, EKEventStatus, EKEventStore, EKRecurrenceFrequency,
};
use objc2_foundation::{NSDate, NSError};

use crate::types::{AuthStatus, CalendarEvent};

/// How long a permission dialog is waited for.
const ASK_TIMEOUT: Duration = Duration::from_secs(30);

fn status() -> EKAuthorizationStatus {
    // SAFETY: a class method reading the status, no arguments but a constant.
    unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Event) }
}

pub fn auth_status() -> AuthStatus {
    match status() {
        // (full access on macOS 14+; "authorized" before)
        EKAuthorizationStatus::FullAccess => AuthStatus::Authorized,
        EKAuthorizationStatus::Denied => AuthStatus::Denied,
        EKAuthorizationStatus::Restricted => AuthStatus::Restricted,
        _ => AuthStatus::NotDetermined,
    }
}

/// Asks `store` for full access to events, waiting for the answer (up to
/// [`ASK_TIMEOUT`]): whether it was granted.
fn ask(store: &EKEventStore) -> bool {
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
        let _ = tx.send(granted.as_bool());
    });
    let done = RcBlock::as_ptr(&done);
    // SAFETY: the block lives until EventKit lets go of it (it is copied);
    // it only sends on a channel, from whatever thread it is called on.
    unsafe {
        if available!(macos = 14.0) {
            store.requestFullAccessToEventsWithCompletion(done);
        } else {
            #[allow(deprecated)]
            store.requestAccessToEntityType_completion(EKEntityType::Event, done);
        }
    }
    rx.recv_timeout(ASK_TIMEOUT).unwrap_or(false)
}

/// Asks for full calendar access, waiting for the dialog to be answered:
/// whether it was granted.
pub fn request_access() -> bool {
    autoreleasepool(|_| ask(&new_store()))
}

fn new_store() -> Retained<EKEventStore> {
    // SAFETY: EKEventStore's plain `init`.
    unsafe { EKEventStore::init(EKEventStore::alloc()) }
}

/// The events between `start_utc` and `end_utc` (unix seconds), asking for
/// access first when it has not been given (or only to add events).
pub fn fetch_events(start_utc: i64, end_utc: i64) -> anyhow::Result<Vec<CalendarEvent>> {
    autoreleasepool(|_| {
        let store = new_store();
        let mut status = status();
        if matches!(
            status,
            EKAuthorizationStatus::NotDetermined | EKAuthorizationStatus::WriteOnly
        ) {
            ask(&store);
            status = self::status();
        }
        // Only full access reads events: write-only adds them, no more.
        match status {
            EKAuthorizationStatus::FullAccess => {}
            EKAuthorizationStatus::WriteOnly => anyhow::bail!("calendar_write_only_access"),
            _ => anyhow::bail!("calendar_access_denied"),
        }
        let start = NSDate::dateWithTimeIntervalSince1970(start_utc as f64);
        let end = NSDate::dateWithTimeIntervalSince1970(end_utc as f64);
        // SAFETY: two dates and every calendar (none named).
        let events = unsafe {
            let matching = store.predicateForEventsWithStartDate_endDate_calendars(&start, &end, None);
            store.eventsMatchingPredicate(&matching)
        };
        Ok(events.iter().map(|ev| event(&ev)).collect())
    })
}

/// `ev` as a [`CalendarEvent`]: its recurrence a simple RRULE rebuilt from
/// its first rule (frequency and interval), not expanded.
fn event(ev: &EKEvent) -> CalendarEvent {
    let some = |s: Option<Retained<objc2_foundation::NSString>>| s.map(|s| s.to_string()).filter(|s| !s.is_empty());
    // SAFETY: plain getters on an event EventKit gave.
    unsafe {
        let status = match ev.status() {
            EKEventStatus::Tentative => "tentative",
            EKEventStatus::Canceled => "cancelled",
            _ => "confirmed",
        };
        let recurrence = (ev.recurrenceRules())
            .and_then(|rules| rules.firstObject())
            .map(|rule| {
                let freq = match rule.frequency() {
                    EKRecurrenceFrequency::Weekly => "WEEKLY",
                    EKRecurrenceFrequency::Monthly => "MONTHLY",
                    EKRecurrenceFrequency::Yearly => "YEARLY",
                    _ => "DAILY",
                };
                match rule.interval() {
                    n if n > 1 => format!("FREQ={freq};INTERVAL={n}"),
                    _ => format!("FREQ={freq}"),
                }
            });
        CalendarEvent {
            id: ev.eventIdentifier().map(|s| s.to_string()).unwrap_or_default(),
            title: ev.title().to_string(),
            start_utc: ev.startDate().timeIntervalSince1970() as i64,
            end_utc: ev.endDate().timeIntervalSince1970() as i64,
            all_day: ev.isAllDay(),
            location: some(ev.location()),
            notes: some(ev.notes()),
            calendar: some(ev.calendar().map(|c| c.title())),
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

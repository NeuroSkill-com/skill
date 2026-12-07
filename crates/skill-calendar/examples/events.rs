// SPDX-License-Identifier: GPL-3.0-only
//! Ask for calendar access (macOS shows its prompt, for the terminal this
//! runs in) and count this week's events: to try the EventKit path by hand.
//!
//! `cargo run -p skill-calendar --example events`

fn main() {
    println!("status before: {:?}", skill_calendar::auth_status());
    println!("access: {}", skill_calendar::request_access());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    match skill_calendar::fetch_events(now - 3 * 86_400, now + 4 * 86_400) {
        // (how many, and whether they have what they should: no titles printed)
        Ok(ev) => println!(
            "{} events this week; {} with a title, {} with a calendar, {} recurring",
            ev.len(),
            ev.iter().filter(|e| !e.title.is_empty()).count(),
            ev.iter().filter(|e| e.calendar.is_some()).count(),
            ev.iter().filter(|e| e.recurrence.is_some()).count()
        ),
        Err(e) => println!("no events: {e}"),
    }
}

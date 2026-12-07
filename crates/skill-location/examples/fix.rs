// SPDX-License-Identifier: GPL-3.0-only
//! Ask for location access (macOS shows its prompt, for the terminal this
//! runs in) and get one fix: to try the CoreLocation path by hand.
//!
//! `cargo run -p skill-location --example fix`

fn main() {
    println!("status before: {:?}", skill_location::auth_status());
    println!("access: {}", skill_location::request_access(30.0));
    match skill_location::fetch_location(15.0) {
        Ok(f) => println!(
            "fix from {:?}: accuracy {:?} m, altitude {:?} m (coordinates not printed)",
            f.source, f.horizontal_accuracy, f.altitude
        ),
        Err(e) => println!("no fix: {e}"),
    }
}

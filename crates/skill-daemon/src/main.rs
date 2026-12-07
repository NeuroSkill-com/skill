// SPDX-License-Identifier: GPL-3.0-only
//! The `skill-daemon` binary: the daemon as a process of its own, as the
//! app runs the same daemon in-process (`skill_daemon::serve`).

fn main() -> anyhow::Result<()> {
    skill_daemon::main_entry()
}

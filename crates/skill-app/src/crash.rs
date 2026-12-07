// SPDX-License-Identifier: GPL-3.0-only
//! When the app stops on a mistake of its own (a panic): a short report
//! written beside its other files (`crashes/<time>.txt`: the version, the
//! screen, what went wrong and where), so the next start can say so and show
//! it. The default report (to stderr) is made too.

use std::path::PathBuf;
use std::sync::Mutex;

/// The screen shown, as the report names it.
static WHERE: Mutex<String> = Mutex::new(String::new());

fn dir() -> Option<PathBuf> {
    Some(crate::single::dir()?.join("crashes"))
}

/// The screen the window shows now (for a report).
pub fn set_where(what: &str) {
    if let Ok(mut w) = WHERE.lock()
        && *w != what
    {
        what.clone_into(&mut w);
    }
}

/// From now on, a panic leaves a report.
pub fn install() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = write(&report(info));
        before(info);
    }));
}

fn report(info: &std::panic::PanicHookInfo<'_>) -> String {
    let what = info
        .payload()
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| info.payload().downcast_ref::<String>().cloned())
        .unwrap_or_default();
    let at = info
        .location()
        .map_or(String::new(), |l| format!("{}:{}", l.file(), l.line()));
    let screen = WHERE.lock().map(|w| w.clone()).unwrap_or_default();
    format!(
        "NeuroSkill {}\nsystem: {} {}\nscreen: {screen}\nthread: {}\nwhat: {what}\nat: {at}\n\n{}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::thread::current().name().unwrap_or("?"),
        std::backtrace::Backtrace::force_capture(),
    )
}

fn write(text: &str) -> Option<PathBuf> {
    let dir = dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("{}.txt", chrono::Local::now().format("%Y-%m-%d %H.%M.%S")));
    std::fs::write(&path, text).ok()?;
    Some(path)
}

/// The newest report not yet seen, if there is one.
pub fn pending() -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir()?)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "txt"))
        .collect();
    found.sort();
    found.pop()
}

/// Every report seen: kept (as `.seen`), not shown again.
pub fn dismiss() {
    let Some(dir) = dir() else { return };
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "txt") {
            let _ = std::fs::rename(&p, p.with_extension("seen"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_is_written_found_once_and_dismissed() {
        set_where("History");
        let path = write("NeuroSkill test\nscreen: History\n").unwrap();
        assert!(
            !path.starts_with(dirs::home_dir().unwrap().join("Library")),
            "a test's own folder"
        );
        assert_eq!(pending(), Some(path.clone()));
        dismiss();
        assert_eq!(pending(), None);
        assert!(path.with_extension("seen").exists());
    }
}

// SPDX-License-Identifier: GPL-3.0-only
//! Files shown to the user, in the system's file manager, and the folders
//! tests write to in place of the user's.

/// A test run's own folder for `what` (`app`, `updater`, `saved`), in place
/// of the user's: a test, whatever it presses, writes nothing of theirs.
/// `None` outside tests.
///
/// On in this crate's tests and, through the `test-dirs` feature each app
/// crate turns on in its dev-dependencies, in theirs: `cfg(test)` alone is
/// off in a dependency, so it would leave the app's own tests writing to
/// the user's folders. (Resolver 2 keeps dev-dependency features out of a
/// plain `cargo build`, so the shipped app never has it.)
pub fn test_folder(what: &str) -> Option<std::path::PathBuf> {
    cfg!(any(test, feature = "test-dirs")).then(|| {
        std::env::temp_dir()
            .join(format!("skill-app-test-{}", std::process::id()))
            .join(what)
    })
}

/// `path` shown in Finder (Explorer, the file manager): a file selected in
/// its folder, a folder opened.
pub fn reveal(path: &str) {
    let p = std::path::Path::new(path);
    #[cfg(target_os = "macos")]
    let r = if p.is_dir() {
        std::process::Command::new("open").arg(p).spawn()
    } else {
        std::process::Command::new("open").arg("-R").arg(p).spawn()
    };
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("explorer")
        .arg(if p.is_dir() {
            p.as_os_str().to_owned()
        } else {
            let mut a = std::ffi::OsString::from("/select,");
            a.push(p);
            a
        })
        .spawn();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let r = std::process::Command::new("xdg-open")
        .arg(if p.is_dir() { p } else { p.parent().unwrap_or(p) })
        .spawn();
    if let Err(e) = r {
        log::warn!("{path} not shown: {e}");
    }
}

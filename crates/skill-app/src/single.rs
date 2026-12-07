// SPDX-License-Identifier: GPL-3.0-only
//! One app at a time: a second launch hands its request (show the window,
//! open a screen, a `neuroskill://` link) to the running app and exits, as
//! the Tauri app's single-instance plugin does.
//!
//! The running app holds a lock on `<dir>/skill-app.lock` for as long as it
//! lives (the OS drops it with the process, so a crash leaves nothing stale)
//! and listens on a loopback port written to `<dir>/skill-app.port`. Only
//! [`Request`]s go over it — show, open a screen, or a `neuroskill://` link —
//! so whatever else on the machine connects can do no more than that.

use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::pages::Route;

/// What a second launch asks of the running app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Show,
    Open(Route),
    /// A `neuroskill://` link, whole (its query may matter: browser pairing).
    Link(String),
}

/// A link the app takes: `neuroskill://…`, one line, not absurdly long.
pub fn is_link(url: &str) -> bool {
    url.starts_with("neuroskill://") && url.len() <= 2048 && !url.contains(['\n', '\r'])
}

impl Request {
    /// One line on the wire: `show`, `open /chat`, or `link neuroskill://…`.
    fn encode(self) -> String {
        match self {
            Request::Show => "show".into(),
            Request::Open(r) => format!("open {}", r.web_route()),
            Request::Link(url) => format!("link {url}"),
        }
    }

    fn decode(line: &str) -> Option<Request> {
        match line.trim().split_once(' ') {
            None if line.trim() == "show" => Some(Request::Show),
            Some(("open", path)) => Route::parse(path).map(Request::Open),
            Some(("link", url)) if is_link(url) => Some(Request::Link(url.to_string())),
            _ => None,
        }
    }
}

/// `%XX` and `+` decoded (a query value of a link).
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                let hex = |c: u8| (c as char).to_digit(16);
                match (hex(b[i + 1]), hex(b[i + 2])) {
                    (Some(hi), Some(lo)) => {
                        out.push((hi * 16 + lo) as u8);
                        i += 2;
                    }
                    _ => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A browser extension asking to pair: `neuroskill://pair-browser?session_id=…&name=…`.
/// `(session id, its name)`; `None` for any other link or a short session id.
pub fn pair_request(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("neuroskill://")?;
    let (path, query) = rest.split_once('?')?;
    if path.trim_matches('/') != "pair-browser" {
        return None;
    }
    let mut sid = None;
    let mut name = None;
    for pair in query.split('&') {
        match pair.split_once('=') {
            Some(("session_id", v)) => sid = Some(unescape(v)),
            Some(("name", v)) => name = Some(unescape(v)),
            _ => {}
        }
    }
    let sid = sid.filter(|s| s.len() >= 16 && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)))?;
    let name: String = name
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "Browser Extension".into())
        .chars()
        .take(80)
        .collect();
    Some((sid, name))
}

/// The screen a `neuroskill://` link (a widget tap) opens, as in
/// `src-tauri/src/deeplink.rs`; screens the native app lacks go to the
/// nearest it has.
pub fn deep_link(url: &str) -> Option<Route> {
    let rest = url.strip_prefix("neuroskill://")?;
    let path = rest.split(['?', '#']).next().unwrap_or("").trim_matches('/');
    Some(match path {
        "devices" | "settings" | "pair-browser" => Route::Settings,
        "activity" | "session" => Route::History,
        "calibration" => Route::Calibration,
        "focus-timer" => Route::FocusTimer,
        "signal" => Route::Signal,
        "compare" => Route::Compare,
        _ => Route::Dashboard,
    })
}

/// Where the lock and port files live: beside the daemon's config.
pub fn dir() -> Option<PathBuf> {
    // (a test writes nothing of the user's: a folder of its own run)
    #[cfg(test)]
    return Some(
        std::env::temp_dir()
            .join(format!("skill-app-test-{}", std::process::id()))
            .join("app"),
    );
    #[cfg(not(test))]
    Some(skill_daemon_common::paths::config_root()?.parent()?.join("app"))
}

/// The running app's side: holds the lock, hears second launches.
pub struct Primary {
    _lock: File,
}

/// Becomes the running app, or hands `request` to the one already running.
///
/// `Ok(Some(primary))`: this is the app — keep `primary` alive; each request
/// that arrives later goes to `on_request` (on a thread of its own).
/// `Ok(None)`: another app took the request; exit.
///
/// `wait_for_lock`: a restart after an update — the old app is still
/// shutting down, so wait (up to 60 s) for its lock instead of handing over.
pub fn claim(
    dir: &Path,
    request: Request,
    wait_for_lock: bool,
    on_request: impl Fn(Request) + Send + 'static,
) -> std::io::Result<Option<Primary>> {
    std::fs::create_dir_all(dir)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("skill-app.lock"))?;
    if wait_for_lock {
        let until = std::time::Instant::now() + Duration::from_secs(60);
        while matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock)) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            // The holder may be starting: its port file can lag the lock.
            for _ in 0..20 {
                if send(dir, request.clone()).is_ok() {
                    return Ok(None);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            return Err(std::io::Error::other(
                "another skill-app holds the lock but does not answer",
            ));
        }
        Err(std::fs::TryLockError::Error(e)) => return Err(e),
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    std::fs::write(dir.join("skill-app.port"), listener.local_addr()?.port().to_string())?;
    std::thread::Builder::new()
        .name("single-instance".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut line = String::new();
                // One short line per connection; anything longer is not ours.
                if BufReader::new(stream).take_line(&mut line, 256)
                    && let Some(r) = Request::decode(&line)
                {
                    on_request(r);
                }
            }
        })?;
    Ok(Some(Primary { _lock: lock }))
}

fn send(dir: &Path, request: Request) -> std::io::Result<()> {
    let port: u16 = std::fs::read_to_string(dir.join("skill-app.port"))?
        .trim()
        .parse()
        .map_err(std::io::Error::other)?;
    let mut s = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), Duration::from_millis(500))?;
    writeln!(s, "{}", request.encode())
}

trait TakeLine {
    /// Reads one line of at most `max` bytes; false if longer or unreadable.
    fn take_line(self, line: &mut String, max: u64) -> bool;
}

impl<R: std::io::Read> TakeLine for BufReader<R> {
    fn take_line(self, line: &mut String, max: u64) -> bool {
        let mut limited = BufReader::new(std::io::Read::take(self, max));
        limited.read_line(line).is_ok() && line.ends_with('\n')
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_second_launch_hands_over_and_exits() {
        let dir = std::env::temp_dir().join(format!("skill-app-single-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (tx, rx) = mpsc::channel();
        let first = claim(&dir, Request::Show, false, move |r| tx.send(r).unwrap()).unwrap();
        assert!(first.is_some(), "the first launch is the app");
        let second = claim(&dir, Request::Open(Route::Chat), false, |_| panic!("not the app")).unwrap();
        assert!(second.is_none(), "the second hands over");
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Request::Open(Route::Chat)
        );

        // Whatever else connects gets nowhere with anything but a request.
        let port: u16 = std::fs::read_to_string(dir.join("skill-app.port"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        writeln!(s, "quit").unwrap();
        drop(s);
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());

        // When the app is gone, the next launch is the app.
        drop(first);
        assert!(claim(&dir, Request::Show, false, |_| {}).unwrap().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn widget_links_open_their_screen() {
        assert_eq!(deep_link("neuroskill://focus-timer"), Some(Route::FocusTimer));
        assert_eq!(deep_link("neuroskill://pair-browser?x=1"), Some(Route::Settings));
        assert_eq!(deep_link("neuroskill://"), Some(Route::Dashboard));
        assert_eq!(deep_link("https://example.com"), None);
        for r in [
            Request::Show,
            Request::Open(Route::Help),
            Request::Link("neuroskill://pair-browser?session_id=abc".into()),
        ] {
            assert_eq!(Request::decode(&r.clone().encode()), Some(r));
        }
    }

    #[test]
    fn a_pairing_link_gives_its_session_and_name() {
        let url = "neuroskill://pair-browser?session_id=0123456789abcdef01&name=Chrome%20on%20Mac+%E2%9C%93";
        assert_eq!(
            pair_request(url),
            Some(("0123456789abcdef01".into(), "Chrome on Mac ✓".into()))
        );
        assert_eq!(
            pair_request("neuroskill://pair-browser?session_id=0123456789abcdef01")
                .unwrap()
                .1,
            "Browser Extension"
        );
        assert!(pair_request("neuroskill://pair-browser?session_id=short").is_none());
        assert!(pair_request("neuroskill://pair-browser?session_id=0123456789abcdef01;rm").is_none());
        assert!(pair_request("neuroskill://settings?session_id=0123456789abcdef01").is_none());
        assert_eq!(unescape("%zz%4"), "%zz%4", "bad escapes stay as written");
        assert!(!is_link("neuroskill://x\nshow") && !is_link("https://x"));
    }
}

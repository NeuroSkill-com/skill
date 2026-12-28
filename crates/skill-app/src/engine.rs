// SPDX-License-Identifier: GPL-3.0-only
//! The engine on this app's address when it is not the app's own: another
//! NeuroSkill's (an older one still open). Freeing the address for the
//! app's engine means asking that process to end, as quitting it would.

use std::time::{Duration, Instant};

/// The port in `http://host:port`.
fn port(base: &str) -> Option<u16> {
    base.trim_end_matches('/').rsplit(':').next()?.parse().ok()
}

/// Ends whatever listens on `base`'s port (not this process), and waits
/// until nothing answers there (up to ten seconds).
pub fn free_address(base: &str) -> Result<(), String> {
    let port = port(base).ok_or_else(|| format!("no port in {base}"))?;
    let pids = listeners(port)?;
    let me = std::process::id();
    for pid in pids.into_iter().filter(|&p| p != me) {
        log::info!("asking process {pid} (on port {port}) to end");
        end(pid);
    }
    let host = base.trim_start_matches("http://").trim_end_matches('/').to_string();
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        let addr = host.parse().map_err(|e| format!("{host}: {e}"))?;
        if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_err() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(format!("port {port} still in use"))
}

/// Asks `pid` to end: SIGTERM (it shuts down as on quitting); on Windows,
/// which has no such request for a background process, it is ended.
fn end(pid: u32) {
    #[cfg(unix)]
    let _ = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status();
    #[cfg(windows)]
    let _ = skill_constants::background_command("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .status();
}

/// The processes listening on `port`: `lsof`, or `netstat -ano` on Windows.
fn listeners(port: u16) -> Result<Vec<u32>, String> {
    #[cfg(unix)]
    {
        let out = std::process::Command::new("lsof")
            .args(["-nP", &format!("-iTCP:{port}"), "-sTCP:LISTEN", "-t"])
            .output()
            .map_err(|e| format!("lsof: {e}"))?;
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect())
    }
    #[cfg(windows)]
    {
        let out = skill_constants::background_command("netstat")
            .args(["-ano", "-p", "TCP"])
            .output()
            .map_err(|e| format!("netstat: {e}"))?;
        Ok(netstat_listeners(&String::from_utf8_lossy(&out.stdout), port))
    }
}

/// The PIDs `netstat -ano` lists as listening on `port`, from lines as
/// `TCP    127.0.0.1:18444    0.0.0.0:0    LISTENING    4242` (the state's
/// word is in the system's language: a listener is the one whose far end is
/// any address, port 0).
#[cfg_attr(not(windows), allow(dead_code))]
fn netstat_listeners(text: &str, port: u16) -> Vec<u32> {
    let mut pids: Vec<u32> = text
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() != 5 || !f[0].eq_ignore_ascii_case("tcp") {
                return None;
            }
            let local_port = f[1].rsplit(':').next()?.parse::<u16>().ok()?;
            let far_any = f[2].ends_with(":0");
            (local_port == port && far_any).then(|| f[4].parse().ok())?
        })
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn netstat_lines_give_the_listeners_pid() {
        let text = "\nActive Connections\n\n  Proto  Local Address          Foreign Address        State           PID\n\
                    TCP    127.0.0.1:18444        0.0.0.0:0              LISTENING       4242\n\
                    TCP    127.0.0.1:52000        127.0.0.1:18444        ESTABLISHED     77\n\
                    TCP    [::]:18444             [::]:0                 ABHÖREN         4242\n";
        assert_eq!(netstat_listeners(text, 18444), vec![4242]);
        assert!(netstat_listeners(text, 1).is_empty());
    }

    #[test]
    fn the_port_is_read_from_the_address() {
        assert_eq!(port("http://127.0.0.1:18444"), Some(18444));
        assert_eq!(port("http://127.0.0.1:18555/"), Some(18555));
        assert_eq!(port("http://localhost"), None);
    }

    /// Something listening is ended and its port freed (a child process
    /// of this test, never anything else).
    #[cfg(unix)]
    #[test]
    fn a_listener_is_ended_and_its_port_freed() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let p = l.local_addr().unwrap().port();
        drop(l);
        let mut child = std::process::Command::new("python3")
            .args([
                "-c",
                &format!("import socket,time;s=socket.socket();s.bind(('127.0.0.1',{p}));s.listen();time.sleep(60)"),
            ])
            .spawn()
            .unwrap();
        let base = format!("http://127.0.0.1:{p}");
        let until = Instant::now() + Duration::from_secs(5);
        while listeners(p).unwrap_or_default().is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(listeners(p).unwrap(), vec![child.id()]);
        free_address(&base).unwrap();
        let _ = child.wait();
        assert!(listeners(p).unwrap().is_empty());
    }
}

// SPDX-License-Identifier: GPL-3.0-only
//! The daemon's events, as it pushes them (`/v1/events`, a WebSocket):
//! calibration phases and the lines to speak, skills updated, and the rest
//! the web app listens to. Read on a thread of its own, each handed on as it
//! comes; when the connection drops (the daemon restarting) it is opened
//! again after a pause.

use std::time::Duration;

use skill_daemon_common::EventEnvelope;

/// `ws://host:port/v1/events?token=…` for a daemon at `base_url` (`http://…`).
pub fn url(base_url: &str, token: &str) -> String {
    let host = base_url.trim_start_matches("http://").trim_end_matches('/');
    format!("ws://{host}/v1/events?token={token}")
}

/// One message as the daemon sends it; anything else is skipped.
pub fn parse(text: &str) -> Option<EventEnvelope> {
    serde_json::from_str(text).ok()
}

/// Reads the daemon's events until `deliver` says stop (the app is gone).
pub fn spawn(base_url: String, deliver: impl Fn(EventEnvelope) -> bool + Send + 'static) {
    let spawned = std::thread::Builder::new().name("daemon-events".into()).spawn(move || {
        loop {
            match crate::daemon::load_token() {
                Ok(token) => match tungstenite::connect(url(&base_url, &token)) {
                    Ok((mut socket, _)) => loop {
                        match socket.read() {
                            Ok(tungstenite::Message::Text(text)) => {
                                if let Some(e) = parse(&text)
                                    && !deliver(e)
                                {
                                    return;
                                }
                            }
                            Ok(_) => {}
                            Err(e) => {
                                log::info!("daemon events: {e}");
                                break;
                            }
                        }
                    },
                    // The daemon is not up yet (or restarting).
                    Err(e) => log::debug!("daemon events: {e}"),
                },
                Err(e) => log::debug!("daemon events: {e}"),
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
    if let Err(e) = spawned {
        log::warn!("daemon events: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_url_and_messages_are_the_daemons() {
        assert_eq!(
            url("http://127.0.0.1:18444", "t"),
            "ws://127.0.0.1:18444/v1/events?token=t"
        );
        let e =
            parse(r#"{"type":"calibration-tts","ts_unix_ms":1,"correlation_id":null,"payload":{"text":"Eyes open"}}"#)
                .unwrap();
        assert_eq!(e.r#type, "calibration-tts");
        assert_eq!(e.payload["text"], "Eyes open");
        assert!(parse("not json").is_none());
    }

    /// A real calibration run's phases arrive as events (needs a daemon
    /// streaming from a device; nothing is spoken here — the shell does that).
    #[test]
    #[ignore = "needs a daemon with a device streaming"]
    fn live_calibration_phases_arrive_as_events() {
        use std::sync::mpsc;
        let client = crate::daemon::DaemonClient::from_env();
        let (tx, rx) = mpsc::channel();
        spawn(client.base_url().to_string(), move |e| tx.send(e).is_ok());
        std::thread::sleep(Duration::from_millis(500));
        let profiles: serde_json::Value = client.get("/v1/calibration/profiles").expect("profiles");
        let id = profiles[0]["id"].as_str().unwrap().to_string();
        let r = client
            .call(
                crate::daemon::Method::Post,
                "/v1/calibration/session/start",
                &serde_json::json!({ "profile_id": id }),
            )
            .expect("start");
        assert_eq!(r["ok"], true, "{r}");
        let mut kinds = vec![];
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while std::time::Instant::now() < until {
            if let Ok(e) = rx.recv_timeout(Duration::from_secs(1))
                && e.r#type == "calibration-phase"
            {
                kinds.push(e.payload["kind"].as_str().unwrap_or("").to_string());
                if kinds.len() >= 3 {
                    break;
                }
            }
        }
        let _ = client.call(
            crate::daemon::Method::Post,
            "/v1/calibration/session/cancel",
            &serde_json::json!({}),
        );
        eprintln!("phases: {kinds:?}");
        assert!(kinds.len() >= 3 && kinds.contains(&"action".to_string()), "{kinds:?}");
    }

    /// An SSVEP run against the daemon: started from the page's state, its
    /// state events arrive and the page follows them; stopped after.
    #[test]
    #[ignore = "needs a daemon with a device streaming"]
    fn live_ssvep_run_follows_the_daemons_events() {
        use crate::pages::ssvep;
        use std::sync::mpsc;
        let client = crate::daemon::DaemonClient::from_env();
        let (tx, rx) = mpsc::channel();
        spawn(client.base_url().to_string(), move |e| tx.send(e).is_ok());
        std::thread::sleep(Duration::from_millis(500));
        let mut page = ssvep::State::default();
        page.update(ssvep::Msg::Layout("yes-no".into()));
        for r in page.update(ssvep::Msg::Start) {
            if let crate::daemon::Request::Call { method, path, body, .. } = r {
                let a = client.call(method, &path, &body).expect("start");
                assert_eq!(a["ok"], true, "{a}");
            }
        }
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < until && page.run.is_none() {
            if let Ok(e) = rx.recv_timeout(Duration::from_secs(1)) {
                page.event(&e);
            }
        }
        let _ = client.call(crate::daemon::Method::Post, "/v1/ssvep/stop", &serde_json::json!({}));
        let run = page.run.expect("a run from the daemon's events");
        assert_eq!(run["layout"]["id"], "yes-no");
        eprintln!(
            "phase {} with {} targets",
            run["phase"],
            run["frequencies"].as_array().map_or(0, |f| f.len())
        );
    }
}

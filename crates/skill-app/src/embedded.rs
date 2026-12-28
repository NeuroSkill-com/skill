// SPDX-License-Identifier: GPL-3.0-only
//! The daemon inside the app: one binary, no separate service. It runs on a
//! thread with a tokio runtime of its own and serves the same loopback HTTP
//! API the UI (and every other client) talks to; quitting the app shuts it
//! down the way a stopped daemon always has (clients told, the LLM stopped,
//! the recording session ended).
//!
//! If the address is already served — the Tauri app's daemon, while both
//! ship — the bind fails, this thread ends, and the app uses that daemon.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

pub struct Embedded {
    stop: Option<oneshot::Sender<()>>,
    /// Ends with why the daemon did not serve (the address taken, most often).
    thread: Option<JoinHandle<Result<(), String>>>,
}

/// Starts the daemon on its own thread.
pub fn start() -> std::io::Result<Embedded> {
    let (tx, rx) = oneshot::channel::<()>();
    let thread = std::thread::Builder::new().name("skill-daemon".into()).spawn(move || {
        // The daemon used to run as a service of its own; one still
        // installed would hold the port the one inside the app needs (and
        // it takes a moment to let go).
        if skill_daemon::retire_service() {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(e) => {
                log::error!("daemon runtime: {e}");
                return Err(format!("daemon runtime: {e}"));
            }
        };
        let interrupted = Arc::new(AtomicBool::new(false));
        let flag = interrupted.clone();
        // Quit from the app, Ctrl-C in the terminal that started it, or
        // asked to end (SIGTERM: logging out, an update, `kill`): the
        // recording is closed properly (its sidecar written) either way.
        let shutdown = async move {
            #[cfg(unix)]
            let terminated = async {
                match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                    Ok(mut s) => {
                        s.recv().await;
                    }
                    Err(_) => std::future::pending::<()>().await,
                }
            };
            #[cfg(not(unix))]
            let terminated = std::future::pending::<()>();
            tokio::select! {
                _ = rx => {}
                _ = tokio::signal::ctrl_c() => flag.store(true, Ordering::SeqCst),
                _ = terminated => flag.store(true, Ordering::SeqCst),
            }
        };
        let served = rt.block_on(skill_daemon::serve(shutdown)).map_err(|e| format!("{e:#}"));
        if let Err(e) = &served {
            // Most often: another daemon already has the address.
            log::warn!("in-app daemon not started ({e}); using the one already running");
        }
        // The daemon has shut down (recording closed, LLM stopped). Work still
        // on the blocking pool (a UMAP layout, a search, an embedding) is not
        // waited for: dropping the runtime would wait for it without end, and
        // Cmd-Q hung until the app's stop timeout.
        rt.shutdown_timeout(std::time::Duration::from_millis(300));
        if interrupted.load(Ordering::SeqCst) {
            // The daemon has shut down properly; the window goes with it.
            std::process::exit(130);
        }
        served
    })?;
    Ok(Embedded {
        stop: Some(tx),
        thread: Some(thread),
    })
}

impl Embedded {
    /// Its daemon is up (not ended: the address was another's, or it stopped).
    pub fn running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Asks the daemon to shut down, not waiting (see [`finished`](Self::finished)).
    pub fn ask_stop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }

    /// Its thread has ended (shut down, or never started).
    pub fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    /// Waits until the daemon has shut down: `Err` with why when it did not
    /// serve at all. (Ctrl-C or SIGTERM end the process from its thread.)
    pub fn wait(mut self) -> Result<(), String> {
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(served)) => served,
            Some(Err(_)) => Err("the daemon's thread panicked".into()),
            None => Ok(()),
        }
    }

    /// Asks the daemon to shut down and waits up to `timeout` for it.
    pub fn stop(&mut self, timeout: Duration) {
        self.ask_stop();
        let Some(t) = self.thread.take() else { return };
        let until = Instant::now() + timeout;
        while !t.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        if t.is_finished() {
            let _ = t.join();
        } else {
            log::warn!("the daemon did not stop within {timeout:?}");
        }
    }
}

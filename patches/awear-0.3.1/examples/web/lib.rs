//! A web interface for an AWEAR device: the same library the CLI and TUI
//! drive, in a browser, over the browser's own Web Bluetooth.
//!
//! Build it with `examples/web/build.sh`, which also lays out a directory you
//! can serve. `examples/web/README.md` has the details.
//!
//! There is no `wasm-bindgen`, because `webbluetooth-wasm` does not use one:
//! the boundary is plain numbers across a hand-written shim.
//!
//! - Into this module: [`awear_connect`], which the Connect button calls.
//! - Out of it: the `awear` import namespace below, which `app.js` supplies.
//! - Everything Bluetooth: the shim's `webbluetooth` namespace.
//!
//! The target is `wasm32-unknown-unknown`; natively this file is empty, so
//! `cargo build --examples` still works.

#[cfg(target_arch = "wasm32")]
mod web {
    use awear::prelude::*;

    // What the page provides. `wasm_import_module` names the namespace, which
    // `app.js` passes to `instantiate` alongside the shim's own.
    #[link(wasm_import_module = "awear")]
    unsafe extern "C" {
        fn awear_status(ptr: *const u8, len: usize);
        fn awear_log(level: u32, ptr: *const u8, len: usize);
        fn awear_sample(value: f64);
        fn awear_battery(percent: f64);
        fn awear_signal(dbm: f64);
        fn awear_active(active: u32);
    }

    /// Sends the library's `log` records to the page's console. `env_logger`
    /// is native-only, so without this a browser build is silent.
    struct PageLog;

    impl log::Log for PageLog {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }

        fn log(&self, record: &log::Record<'_>) {
            let line = format!("{}: {}", record.target(), record.args());
            unsafe { awear_log(record.level() as u32, line.as_ptr(), line.len()) }
        }

        fn flush(&self) {}
    }

    static PAGE_LOG: PageLog = PageLog;

    fn status(message: &str) {
        // The page copies the bytes out before it returns.
        unsafe { awear_status(message.as_ptr(), message.len()) }
    }

    /// Connect to a device and stream from it. The page's only entry point.
    ///
    /// Has to be reached from a click: `requestDevice` opens the browser's
    /// chooser, which browsers only allow during a user gesture. The work goes
    /// onto the page's event loop rather than being awaited here, so the
    /// chooser opens while the gesture is still live.
    #[no_mangle]
    pub extern "C" fn awear_connect() {
        let _ = log::set_logger(&PAGE_LOG);
        log::set_max_level(log::LevelFilter::Info);

        webbluetooth_wasm::exec::spawn(async {
            unsafe { awear_active(1) };
            if let Err(error) = stream().await {
                status(&format!("{error:#}"));
            }
            unsafe { awear_active(0) };
        });
    }

    async fn stream() -> anyhow::Result<()> {
        status("Opening the browser's device chooser…");
        let (mut events, handle) = AwearClient::new(AwearClientConfig::default())
            .connect()
            .await?;
        status("Connected. Authenticating…");

        while let Some(event) = events.recv().await {
            match event {
                // Streaming is only accepted once the handshake is done, and
                // the clock is what the device stamps its EEG with.
                AwearEvent::Ready => {
                    handle.set_time().await?;
                    handle.start().await?;
                    status("Streaming.");
                }
                AwearEvent::Eeg(reading) => {
                    for value in reading.samples {
                        unsafe { awear_sample(f64::from(value)) }
                    }
                }
                AwearEvent::Battery(percent) => unsafe { awear_battery(f64::from(percent)) },
                AwearEvent::Signal(dbm) => unsafe { awear_signal(f64::from(dbm)) },
                AwearEvent::Status(text) => status(&text),
                AwearEvent::Disconnected => break,
                _ => {}
            }
        }

        status("Disconnected.");
        Ok(())
    }
}

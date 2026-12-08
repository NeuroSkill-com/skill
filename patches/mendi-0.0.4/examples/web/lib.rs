//! A web interface for a Mendi headband: the same library the TUI drives, in a
//! browser, over the browser's own Web Bluetooth.
//!
//! Build it with `examples/web/build.sh`, which also lays out a directory you
//! can serve. `examples/web/README.md` has the details.
//!
//! # Shape of it
//!
//! There is no `wasm-bindgen` here, because `webbluetooth-wasm` does not use
//! one: the boundary is plain numbers across a hand-written shim, and this
//! example crosses it the same way.
//!
//! - Out of the page, into this module: [`mendi_connect`], the one export,
//!   which the Connect button calls.
//! - Out of this module, into the page: the `mendi` import namespace below —
//!   status text, rows, samples, battery. `app.js` supplies them.
//! - Everything Bluetooth: `webbluetooth`'s own `webbluetooth` namespace, which
//!   the shim fills in. This file never touches it.
//!
//! # Native builds are empty
//!
//! The target is `wasm32-unknown-unknown`. `cargo build --examples` on a native
//! target still builds this file, so the browser half is behind a `cfg` and
//! what remains natively is an empty library — the same arrangement as the
//! binaries, for the same reason.

#[cfg(target_arch = "wasm32")]
mod web {
    use mendi::mendi_client::{MendiClient, MendiClientConfig};
    use mendi::protocol::OPTICAL_CHANNEL_NAMES;
    use mendi::types::{FrameReading, MendiEvent};

    // What the page provides. (A plain comment, not a doc comment: rustdoc
    // does not document extern blocks.)
    //
    // `#[link(wasm_import_module)]` names the namespace these arrive in, which
    // is what `app.js` passes to `instantiate` as its extra imports. Without
    // it they would land in `env`, where the shim puts nothing and the page
    // supplies nothing, and instantiation would fail on a missing import.
    #[link(wasm_import_module = "mendi")]
    unsafe extern "C" {
        fn mendi_status(ptr: *const u8, len: usize);
        fn mendi_log(level: u32, ptr: *const u8, len: usize);
        fn mendi_row(index: u32, series: u32, hz: f64, ptr: *const u8, len: usize);
        fn mendi_sample(index: u32, a: f64, b: f64, c: f64);
        fn mendi_battery(volts: f64, percent: f64, charging: u32);
        fn mendi_active(active: u32);
    }

    /// Sends the library's `log` records to the page's console.
    ///
    /// Without this a browser build is silent. `env_logger` is native-only —
    /// it reads `RUST_LOG` and writes to stderr, and a page has neither — so
    /// every `info!` in `mendi_client` goes nowhere. The console is the
    /// equivalent surface.
    struct PageLog;

    impl log::Log for PageLog {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }

        fn log(&self, record: &log::Record<'_>) {
            let line = format!("{}: {}", record.target(), record.args());
            // `Level` is 1..=5, error through trace; `app.js` maps it to the
            // matching console method.
            unsafe { mendi_log(record.level() as u32, line.as_ptr(), line.len()) }
        }

        fn flush(&self) {}
    }

    static PAGE_LOG: PageLog = PageLog;

    /// Rows, in display order. Numbers rather than a string per sample: every
    /// frame crosses the boundary once per row.
    ///
    /// The three optical rows come first and take their index from
    /// `OPTICAL_CHANNEL_NAMES`, so 0, 1 and 2 are left, right and pulse.
    const ACCELEROMETER: u32 = 3;
    const GYROSCOPE: u32 = 4;
    const TEMPERATURE: u32 = 5;

    /// The headband's frame rate, as the TUI and simulator assume it. Each
    /// frame carries one reading of everything, so every row shares it.
    const FRAME_HZ: f64 = 25.0;

    /// Tell the page a row exists, what to call it, how many traces it
    /// overlays, and how fast it arrives. The page sizes each row's buffer
    /// from the rate, so every row covers the same span of time.
    fn declare_row(index: u32, series: u32, name: &str) {
        unsafe { mendi_row(index, series, FRAME_HZ, name.as_ptr(), name.len()) }
    }

    fn sample(index: u32, a: f64, b: f64, c: f64) {
        unsafe { mendi_sample(index, a, b, c) }
    }

    /// Tell the page what is happening, in words it can put on screen.
    fn status(message: &str) {
        // The page copies the bytes out before it returns and never keeps the
        // pointer — see `withBuffer` in the shim for the same discipline on
        // the other side of the boundary.
        unsafe { mendi_status(message.as_ptr(), message.len()) }
    }

    /// Connect to a headband and stream from it. The page's only entry point.
    ///
    /// Has to be reached from a click, not from page load: `requestDevice`
    /// opens the browser's own chooser, and browsers only allow that during a
    /// user gesture. Returning straight away matters for the same reason — the
    /// work goes onto the page's event loop rather than being awaited here, so
    /// the chooser opens inside the window the click grants.
    #[no_mangle]
    pub extern "C" fn mendi_connect() {
        // Once per page. A second press is an `Err` rather than a panic, which
        // is why the result is discarded.
        let _ = log::set_logger(&PAGE_LOG);
        log::set_max_level(log::LevelFilter::Info);

        // The library's own spawn is internal, and a browser has no tokio
        // runtime to hand this to. `exec` is the executor the BLE calls are
        // already being polled by.
        webbluetooth_wasm::exec::spawn(async {
            // Bracketing the whole task, so the button comes back whether this
            // ended in a disconnection or an error.
            unsafe { mendi_active(1) };
            if let Err(error) = stream().await {
                // `{:#}` rather than `{}`: the context chain is where the
                // useful half of a BLE failure is written down.
                status(&format!("{error:#}"));
            }
            unsafe { mendi_active(0) };
        });
    }

    fn push_frame(f: &FrameReading) {
        let optical = [
            (f.ir_left, f.red_left, f.amb_left),
            (f.ir_right, f.red_right, f.amb_right),
            (f.ir_pulse, f.red_pulse, f.amb_pulse),
        ];
        for (index, (ir, red, amb)) in optical.into_iter().enumerate() {
            sample(index as u32, f64::from(ir), f64::from(red), f64::from(amb));
        }
        sample(
            ACCELEROMETER,
            f64::from(f.accel_x_g()),
            f64::from(f.accel_y_g()),
            f64::from(f.accel_z_g()),
        );
        sample(
            GYROSCOPE,
            f64::from(f.gyro_x_dps()),
            f64::from(f.gyro_y_dps()),
            f64::from(f.gyro_z_dps()),
        );
        sample(TEMPERATURE, f64::from(f.temperature), 0.0, 0.0);
    }

    async fn stream() -> anyhow::Result<()> {
        status("Opening the browser's device chooser…");

        let (mut events, handle) = MendiClient::new(MendiClientConfig::default())
            .connect()
            .await?;

        // Some firmware sends no Frame notifications until the optical sensor
        // is enabled, which is what the Mendi app does on connect. Not fatal:
        // on firmware that streams regardless, or without the Sensor
        // characteristic, frames still arrive and the page should show them.
        if let Err(error) = handle.enable_sensor().await {
            log::warn!("enable_sensor failed, streaming anyway: {error:#}");
        }

        // Declared up front rather than on first frame, so the rows hold
        // their place in the view from the start.
        for (index, name) in OPTICAL_CHANNEL_NAMES.iter().enumerate() {
            declare_row(index as u32, 3, name);
        }
        declare_row(ACCELEROMETER, 3, "accel");
        declare_row(GYROSCOPE, 3, "gyro");
        declare_row(TEMPERATURE, 1, "temp");

        // Ends when the headband disconnects: the sending half is dropped
        // with the notification pump, which closes the channel.
        while let Some(event) = events.recv().await {
            match event {
                MendiEvent::Connected(info) => status(&format!("Streaming from {info}.")),
                MendiEvent::Frame(frame) => push_frame(&frame),
                MendiEvent::Battery(b) => unsafe {
                    mendi_battery(
                        f64::from(b.voltage()),
                        f64::from(b.percentage()),
                        u32::from(b.charging),
                    )
                },
                MendiEvent::Disconnected => break,
                // Calibration, diagnostics and register reads arrive decoded
                // too; this page does not show them.
                _ => {}
            }
        }

        status("Disconnected.");
        Ok(())
    }
}

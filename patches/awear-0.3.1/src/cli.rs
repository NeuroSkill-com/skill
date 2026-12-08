//! Headless CLI: scan, connect, and print all AWEAR events to stdout.
//!
//! Native only; see `src/main.rs`.

use awear::prelude::*;

#[tokio::main]
pub async fn run() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let config = AwearClientConfig::default();
    let client = AwearClient::new(config);

    println!("Scanning for AWEAR devices...");
    let (mut rx, handle) = client.connect().await?;

    println!("Connected, authenticating...");

    while let Some(event) = rx.recv().await {
        match event {
            AwearEvent::Eeg(reading) => {
                println!(
                    "EEG [seq={}] {} samples | min={} max={}",
                    reading.sequence,
                    reading.samples.len(),
                    reading.samples.iter().min().unwrap_or(&0),
                    reading.samples.iter().max().unwrap_or(&0),
                );
            }
            AwearEvent::Battery(level) => {
                println!("Battery: {}%", level);
            }
            AwearEvent::Signal(rssi) => {
                println!("Signal: {} dBm", rssi);
            }
            AwearEvent::Connected(name) => {
                println!("Connected to: {}", name);
            }
            AwearEvent::DeviceInfo(info) => {
                println!(
                    "Device: {:?}, firmware {}, bootloader {}",
                    info.board,
                    info.firmware.map_or("?".into(), |v| v.to_string()),
                    info.bootloader.map_or("?".into(), |v| v.to_string()),
                );
            }
            AwearEvent::Ready => {
                println!("Device ready (authenticated); setting clock and sending START");
                handle.set_time().await?;
                handle.start().await?;
                println!("Streaming EEG data (Ctrl+C to stop)...\n");
            }
            AwearEvent::Disconnected => {
                println!("Disconnected");
                break;
            }
            AwearEvent::Misc(text) => {
                println!("Misc: {}", text);
            }
            AwearEvent::Status(text) => {
                println!("Status: {}", text);
            }
        }
    }

    Ok(())
}

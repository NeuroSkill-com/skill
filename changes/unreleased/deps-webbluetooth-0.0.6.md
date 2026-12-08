### Dependencies

- **webbluetooth** → 0.0.6, together with every BLE device crate on it, so all of them still share one `Bluetooth::shared()` session. muse-rs 0.2.5 comes from crates.io; awear 0.3.1, emotibit 0.1.2, idun 0.0.5, mendi 0.0.4, mw75 0.0.9, poop 0.0.3 and vital 0.0.3 are vendored under `patches/`, since their published releases are on older webbluetooth versions. Each vendored copy differs from upstream only in its `webbluetooth*` requirements, and idun's in also using rustls for its cloud WebSocket (it replaces `patches/idun-0.0.4`).

### Dependencies

- **zbus 6.6.0 → 6.9.0** (Linux notifications and screenshots), for RUSTSEC-2026-0724: an unknown header field in one D-Bus message stopped a connection reading. zbus 5.19 has no fixed release; it stays, listed in `deny.toml` and `.cargo/audit.toml`, until accesskit_unix (screen readers) and keyring's Secret Service store move to zbus 6.

### Dependencies

- **BLE device crates from GitHub, not vendored**: muse-rs, awear, emotibit, idun, mendi, mw75, poop (WHOOP) and vital now come from their GitHub repos (declared once in `[workspace.dependencies]`), and their copies under `patches/` are gone; openbci stays vendored in `patches/openbci-0.0.2`, refreshed to the same layout. Each keeps every `webbluetooth` call in one module whose version a `wb-*` feature picks (`wb-006` = webbluetooth 0.0.6), so a crate can move to a new webbluetooth on its own. `scripts/devices local` builds against sibling checkouts under `../`.
- **muse-rs 0.3**: Athena optics arrive as their own event; the Muse adapter feeds each lane into PPG as before, so recordings are unchanged.

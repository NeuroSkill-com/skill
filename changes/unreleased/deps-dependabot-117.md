### Dependencies

- **Dependabot #117, applied here**: rusqlite 0.44 (libsqlite3-sys 0.41), jsonschema 0.65, xcap 0.10, hotpath 0.34, iroh 1.7, tokio 1.54.2, rustls 0.23.49, zip 9.10, tracing 0.1.45 and the rest of the group's compatible updates; the other 26 were already on this branch. ureq stays below 3.6 (skill-daemon's cap keeps rustls on ring rather than aws-lc-rs), and `.github/dependabot.yml` now ignores it there. No git pin (rlx, rlx-models, threers, device crates) moved.

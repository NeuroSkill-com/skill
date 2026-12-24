### Bugfixes

- **Windows auto-update from v0.0.129 works again**: the updater `.nsis.zip` is now stored uncompressed instead of Deflate, which the v0.0.129 updater could not unpack ("unsupported Zip archive: Compression method not supported", #114). The installer inside is already compressed, so the download grows by only ~0.4%.

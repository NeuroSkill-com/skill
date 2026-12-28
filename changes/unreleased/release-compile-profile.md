### Build

- **Release builds without link-time optimization.** On the Linux release runner thin LTO kept the last compile step on one core for 13.3 min; without it that step takes 1.7 min, the compile about 33 min instead of 39, and the binary is 3% smaller (235.5 vs 243.7 MB). `skill-daemon` and `skill-app`, the two crates a release waits on last, now compile with 16 codegen units so they use every core. The Linux build workflow takes an `lto` input and reports the binary's size, for measuring the profile.

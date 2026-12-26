### Build

- **No DuckDB in shipped builds**: the one-time import of `*.duckdb` stores (written by 0.1.4 and earlier) is now behind skill-db's `legacy-duckdb` feature, off by default, so release builds no longer compile DuckDB's C++. That compile was 20–25 minutes of each platform's rc.4 build and sat on its critical path. Anyone who still has a `*.duckdb` store (upgrading straight from 0.1.4 or earlier) sees an empty store for it in this build. The file is left untouched and a line is logged, so a build with the feature can still import it.
- **Release builds use 16 codegen units instead of 1**: the largest crates (skill-app, threers, skill-daemon) are now optimised across all of a runner's cores instead of one; thin LTO still optimises across the pieces.

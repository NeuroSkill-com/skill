# shellcheck shell=bash
S=/var/tmp/skill-ui-check-$USER/sysroot
export PKG_CONFIG_PATH=$S/usr/lib/x86_64-linux-gnu/pkgconfig:$S/usr/share/pkgconfig
export LIBRARY_PATH=$S/usr/lib/x86_64-linux-gnu
export LD_LIBRARY_PATH=$S/usr/lib/x86_64-linux-gnu

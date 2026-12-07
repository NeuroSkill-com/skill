#!/bin/bash
set -u
sudo -n apt-get update -qq && sudo -n apt-get install -y -qq build-essential pkg-config clang cmake libudev-dev libdbus-1-dev libbluetooth-dev libxkbcommon-dev libwayland-dev libasound2-dev libssl-dev libopenblas-dev libglib2.0-dev libgtk-3-dev libwebkit2gtk-4.1-dev libsoup-3.0-dev protobuf-compiler >/dev/null && echo "apt ok"
[ -x $HOME/.cargo/bin/cargo ] || curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal >/dev/null 2>&1
$HOME/.cargo/bin/cargo --version

#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
#
# From a Mac: sets up a Raspberry Pi for skill (scripts/pi/setup.sh, with the
# release's apt packages), then — with --check — copies this source tree to
# it and builds and tests the app there.
#
#   scripts/pi/provision.sh [HOST] [--check] [setup.sh options…]
#
# HOST defaults to `pi` (an ssh alias). The source goes to
# /var/tmp/skill-ui-check-$USER on the Pi (out of reach of any
# ~/.cargo/config.toml there).
set -euo pipefail
cd "$(dirname "$0")/../.."

host="pi"
if [[ $# -gt 0 && "$1" != --* ]]; then host="$1"; shift; fi
check=0
setup_args=()
for a in "$@"; do
  if [[ "$a" == "--check" ]]; then check=1; else setup_args+=("$a"); fi
done

remote="/var/tmp/skill-pi-setup"
# (through ssh's stdin: copying with scp or rsync has silently not written
# on these boxes before)
ssh "$host" "mkdir -p $remote"
ssh "$host" "cat > $remote/setup.sh && chmod +x $remote/setup.sh" < scripts/pi/setup.sh
ssh "$host" "cat > $remote/linux-apt-packages.txt" < .github/actions/release-setup/linux-apt-packages.txt
ssh -t "$host" "$remote/setup.sh ${setup_args[*]:-}"

[[ $check -eq 1 ]] || exit 0
dest="/var/tmp/skill-ui-check-\$USER/skill"
echo "copying the source to $host:$dest"
ssh "$host" "mkdir -p $dest"
tar --exclude=./target --exclude=./node_modules --exclude=./.git -czf - . \
  | ssh "$host" "tar -xzf - -C $dest"
ssh "$host" "cd $dest && . \$HOME/.cargo/env && cargo check --locked -p skill-app --features linux \
  && cargo test --locked -p skill-app -p skill-app-core -p skill-app-settings -p skill-app-pages -p skill-history -p skill-daemon-common -p skill-i18n"

#!/bin/bash
# Linux checks of the skill working tree (synced, not git): the pinned rlx,
# not this box's local overlay (its ~/.cargo/config.toml is left alone).
set -u
MODE=${1:-full}
root=/var/tmp/skill-ui-check-$USER
export PATH=$HOME/.cargo/bin:$PATH
export CARGO_HOME=$root/cargo-home
mkdir -p $CARGO_HOME
for d in registry git; do [ -e $CARGO_HOME/$d ] || { [ -d $HOME/.cargo/$d ] && ln -s $HOME/.cargo/$d $CARGO_HOME/$d; }; done
export CARGO_TARGET_DIR=$root/target
step(){ echo "=== $*"; local s; s=$(date +%s); "$@"; echo "=== rc $? in $(( $(date +%s)-s ))s"; }
uname -srm; nproc; free -g | sed -n 2p; df -h $root | tail -1
cd $root/skill || exit
step cargo check --locked -p skill-app --features linux
if [ "$MODE" = full ]; then
  step cargo test --locked -p skill-app -p skill-history -p skill-daemon-common -p skill-i18n
  step cargo test --locked -p skill-daemon --lib
fi
cd $root/threers || exit
step cargo test --locked -p threers-ui --test keyboard_never_panics --test virtual_keyboard
[ "$MODE" = full ] && step cargo test --locked --release --lib --no-default-features --features render,ui,sketch,parallel -- curve overlay:: ui::
df -h $root | tail -1
echo ALLDONE

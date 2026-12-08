#!/bin/bash
# Missing -dev packages unpacked into a folder of our own (no root, nothing
# system-wide changed); the build is pointed at it.
set -u
S=/var/tmp/skill-ui-check-$USER/sysroot
mkdir -p $S/debs && cd $S/debs || exit
apt-get -s install "$@" 2>/dev/null | awk '/^Inst /{print $2}' > list
echo "$(wc -l < list) packages"
xargs -a list apt-get download -q >/dev/null 2>&1
ls *.deb | wc -l
for d in *.deb; do dpkg -x "$d" $S; done
# Their .pc files name /usr: our folder instead.
find $S/usr -name '*.pc' -exec sed -i "s|=/usr/|=$S/usr/|g; s|=/usr\$|=$S/usr|" {} +
# A dev link to a library not unpacked (installed already): the system's.
find $S/usr/lib -type l | while read -r l; do [ -e "$l" ] || ln -sf "/usr/lib/x86_64-linux-gnu/$(basename "$(readlink "$l")")" "$l"; done
echo "sysroot ready"

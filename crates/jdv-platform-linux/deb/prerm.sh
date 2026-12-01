#!/bin/sh
# jdv's prerm, written from deb-systemd-invoke(1) and Debian Policy; no
# debhelper snippet is copied. An upgrade stops nothing: postinst restarts jdvd when no session is live.
set -e

case "$1" in
remove)
    if [ -d /run/systemd/system ]; then
        deb-systemd-invoke stop jdvd.service
    fi
    # Only jdv's entry; xfce4-terminal's own stays.
    update-alternatives --remove x-terminal-emulator /usr/lib/jdv/x-terminal-emulator
    ;;
esac

exit 0

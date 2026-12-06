#!/bin/sh
# jdv's postrm, written from deb-systemd-helper(1) and Debian Policy;
# no debhelper snippet is copied.
set -e

# debconf-devel(7): forget the answer on purge. First, because sourcing the confmodule may run this script again.
if [ "$1" = purge ] && [ -e /usr/share/debconf/confmodule ]; then
    . /usr/share/debconf/confmodule
    db_purge
fi

case "$1" in
remove | purge)
    # The OpenH264 file isn't in the package, so dpkg leaves it, and with it /usr/lib/jdv.
    rm -f /usr/lib/jdv/libopenh264.so
    [ ! -d /usr/lib/jdv ] || rmdir --ignore-fail-on-non-empty /usr/lib/jdv
    if [ -d /run/systemd/system ]; then
        systemctl --system daemon-reload
    fi
    ;;
esac

if [ "$1" = purge ]; then
    deb-systemd-helper purge jdvd.service
    deb-systemd-helper unmask jdvd.service
    rm -rf /var/lib/jdv
    # jdv-users goes only when nobody is in it: a listed member keeps it, and groupdel refuses an account's
    # primary group.
    if entry=$(getent group jdv-users); then
        if [ -n "${entry##*:}" ] || ! groupdel jdv-users; then
            echo "jdv: the group jdv-users still has members, so it stays; 'groupdel jdv-users' removes it." >&2
        fi
    fi
fi

exit 0

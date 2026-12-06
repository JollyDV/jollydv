#!/bin/sh
# jdv's postinst, written from deb-systemd-helper(1),
# deb-systemd-invoke(1), debconf-devel(7) and Debian Policy; no debhelper snippet is copied.
# `configure <last configured version>`: empty on a first install; DEBCONF_RECONFIGURE=1 from dpkg-reconfigure.
set -e
# debconf-devel(7): at the top, so the frontend it starts runs this script again before anything is done.
. /usr/share/debconf/confmodule

unit=jdvd.service
pending=/run/jdv-restart-pending
helper=/usr/lib/jdv/jdv-openh264
lib=/usr/lib/jdv/libopenh264.so
noticed=

# The OpenH264 file's SHA-256, empty when it is absent.
lib_sum() {
    [ ! -e "$lib" ] || sha256sum <"$lib"
}

# idle: true only if jdvd isn't active (or there is no systemd), or `jdv session list` answers with no session.
# A jdvd that is active and doesn't answer, or answers late, counts as live.
idle() {
    if [ -d /run/systemd/system ]; then
        systemctl is-active --quiet "$unit" || return 0
        list=$(timeout 10 jdv session list) || return 1
        [ "$list" = "$(printf 'ID\tUSER\tKIND\tATTACHED')" ]
        return
    fi
    return 0
}

# The held-restart notice, printed at most once per run.
notice() {
    [ -z "$noticed" ] || return 0
    noticed=1
    echo "jdv: a JollyDV session is live, or jdvd doesn't answer, so jdvd was left running as it was. Run" >&2
    echo "jdv: 'dpkg-reconfigure jollydv' once 'jdv session list' is empty, or 'systemctl restart jdvd', which ends every session." >&2
}

case "$1" in
configure | abort-*)
    # The session's terminal is xfce4-terminal. 60 is above gnome-terminal's and xfce4-terminal's 40; an
    # admin's manual choice stays. abort-* puts it back after a failed remove or upgrade.
    update-alternatives --install /usr/bin/x-terminal-emulator x-terminal-emulator \
        /usr/lib/jdv/x-terminal-emulator 60
    ;;
esac

case "$1" in
configure)
    first=
    [ -n "$2" ] || first=1
    # A record of the unit means the jdv package had it, so taking over from jdv is an upgrade.
    if [ -n "$first" ] && deb-systemd-helper debian-installed "$unit"; then
        first=
    fi
    upgrade=
    [ -n "$first" ] || [ "${DEBCONF_RECONFIGURE:-}" = 1 ] || upgrade=1

    # jdv removed rather than upgraded: warn. dpkg-query prints `rc ` and exits 1 for an unknown package.
    old=$(dpkg-query -W -f '${db:Status-Abbrev}' jdv 2>/dev/null) || old=
    if [ "$old" = "rc " ]; then
        echo "jdv: the jdv package was removed rather than upgraded; don't purge it, or the certificate and the" >&2
        echo "jdv: service's state go. Run 'apt install ./jdv_<version>_all.deb'; 'apt purge jdv' is safe after." >&2
    fi

    # The group whose members may sign in when jdvd is given no --allow-group: made once, as a system group
    # with nobody in it. One that exists, made here or by the admin, is left as it is.
    getent group jdv-users >/dev/null || groupadd --system jdv-users

    # 1. /tmp/.X11-unix from the tmpfiles line, at install as at each start.
    systemd-tmpfiles --create /usr/lib/tmpfiles.d/jdv.conf || echo "jdv: systemd-tmpfiles failed" >&2

    # 2. Is a session live? Asked once, so every later step sees the same answer.
    live=
    idle || live=1

    # 3. OpenH264 by the debconf answer, only with no session live. A changed file is a reason to
    # restart (step 6). A failure only warns: it never fails the install.
    changed=
    if [ -n "$live" ]; then
        notice
    else
        before=$(lib_sum)
        db_get jollydv/openh264 || RET=
        case $RET in
        true) "$helper" enable || echo "jdv: H.264 stays off; 'dpkg-reconfigure jollydv' tries again." >&2 ;;
        false) "$helper" disable || echo "jdv: $helper disable failed" >&2 ;;
        esac
        [ "$(lib_sum)" = "$before" ] || changed=1
    fi
    db_stop

    # 4. The unit's enablement state.
    deb-systemd-helper unmask "$unit"
    if [ -n "$first" ] || deb-systemd-helper --quiet was-enabled "$unit"; then
        deb-systemd-helper enable "$unit"
    else
        deb-systemd-helper update-state "$unit"
    fi

    if [ -d /run/systemd/system ]; then # 5.
        systemctl --system daemon-reload
    fi

    # 6. Start, restart, or hold the restart back. deb-systemd-invoke leaves a disabled unit stopped.
    if [ -n "$first" ]; then
        if [ -d /run/systemd/system ]; then
            deb-systemd-invoke start "$unit"
        fi
    elif [ -n "$upgrade" ] || [ -n "$changed" ] || [ -e "$pending" ]; then
        if [ -z "$live" ]; then
            if [ -d /run/systemd/system ]; then
                deb-systemd-invoke restart "$unit"
            fi
            rm -f "$pending"
        else
            touch "$pending"
            notice
        fi
    fi
    ;;
esac

exit 0

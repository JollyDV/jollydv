#!/bin/sh
# jdv's debconf config script, written from debconf-devel(7):
# asks jollydv/openh264 at priority high. postinst acts on the answer.
set -e
. /usr/share/debconf/confmodule

# While the new question is unseen, carry jdv/openh264's answer over, and its seen
# flag, so an upgrade from jdv asks nothing. Every call that may fail is guarded, under set -e.
db_fget jollydv/openh264 seen || RET=true
if [ "$RET" = false ] && db_get jdv/openh264; then
    db_set jollydv/openh264 "$RET" || true
    db_fget jdv/openh264 seen || RET=false
    if [ "$RET" = true ]; then
        db_fset jollydv/openh264 seen true || true
    fi
fi

db_input high jollydv/openh264 || true
db_go || true

exit 0

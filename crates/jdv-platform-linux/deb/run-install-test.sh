#!/bin/bash
# run-install-test.sh <deb>: runs test-install.sh as root in a privileged ubuntu:24.04 container with systemd as
# PID 1 and the host's cgroup namespace, so Delegate=yes works.
# Prints the test's output and exits with its status. The container is removed however the run ends.
# JDV_BOOT_WAIT (seconds, default 120) bounds the wait for systemd to come up.
set -euo pipefail

[ $# -eq 1 ] && [ -f "$1" ] || {
    echo "usage: $0 <deb>" >&2
    exit 2
}
deb=$1
here=$(cd "$(dirname "$0")" && pwd)
data=$here/../data
wait_s=${JDV_BOOT_WAIT:-120}
dir=/tmp/jdv-install

cid=
cleanup() {
    [ -z "$cid" ] || docker rm -f "$cid" >/dev/null 2>&1 || true
}
trap cleanup EXIT

cid=$(docker run -d --privileged --cgroupns=host --tmpfs /run --tmpfs /run/lock ubuntu:24.04 bash -c \
    'rm -f /etc/dpkg/dpkg.cfg.d/excludes && apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q systemd systemd-sysv iproute2 && exec /sbin/init')

state=
deadline=$((SECONDS + wait_s))
while :; do
    state=$(docker exec "$cid" systemctl is-system-running 2>/dev/null || true)
    case $state in
        running | degraded) break ;;
    esac
    if [ "$SECONDS" -ge "$deadline" ]; then
        echo "run-install-test: systemd didn't come up in ${wait_s} s (state: ${state:-none})" >&2
        docker logs --tail 50 "$cid" >&2 || true
        exit 1
    fi
    sleep 1
done

docker exec "$cid" mkdir -p "$dir/data/pam.d"
docker cp "$deb" "$cid:$dir/jdv.deb"
docker cp "$here/test-install.sh" "$cid:$dir/test-install.sh"
docker cp "$data/pam.d/jdv" "$cid:$dir/data/pam.d/jdv"
docker cp "$data/jdv-dummy.conf" "$cid:$dir/data/jdv-dummy.conf"

# The image's policy-rc.d (exit 101) stops package scripts starting services. The .deb's dependencies go in with it
# in place, since some of their services can't start in a container; then it goes, so jdv's postinst starts jdvd as
# on a real system.
# Recommends stay out: firefox is a snap on 24.04, and snapd can't run in a container (only a real system checks it).
docker exec "$cid" sh -c 'echo "APT::Install-Recommends \"false\";" >/etc/apt/apt.conf.d/99jdv-install-test'
docker exec "$cid" bash -c 'DEBIAN_FRONTEND=noninteractive apt-get satisfy -y -q "$(dpkg-deb -f "$1" Depends)" >/dev/null && rm -f /usr/sbin/policy-rc.d' _ "$dir/jdv.deb" ||
    { echo "run-install-test: installing the .deb's dependencies failed" >&2; exit 1; }

status=0
docker exec "$cid" bash "$dir/test-install.sh" "$dir/jdv.deb" "$dir/data" || status=$?
exit "$status"

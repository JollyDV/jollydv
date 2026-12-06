#!/bin/bash
# run-upgrade-test.sh OLD NEW TRANS [SCENARIO]: runs test-upgrade.sh as root in a privileged ubuntu:24.04 container
# with systemd as PID 1, as run-install-test.sh does.
# OLD is the jdv package (in `from-release`, a released jollydv package), NEW the jollydv package, TRANS the
# transitional jdv package. SCENARIO defaults to `all`.
# Prints the test's output and exits with its status. The container is removed however the run ends.
# JDV_BOOT_WAIT (seconds, default 120) bounds the wait for systemd to come up.
set -euo pipefail

[ $# -ge 3 ] && [ $# -le 4 ] && [ -f "$1" ] && [ -f "$2" ] && [ -f "$3" ] || {
    echo "usage: $0 OLD NEW TRANS [SCENARIO]" >&2
    exit 2
}
old=$1
new=$2
trans=$3
scenario=${4:-all}
here=$(cd "$(dirname "$0")" && pwd)
data=$here/../data
wait_s=${JDV_BOOT_WAIT:-120}
dir=/tmp/jdv-upgrade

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
        echo "run-upgrade-test: systemd didn't come up in ${wait_s} s (state: ${state:-none})" >&2
        docker logs --tail 50 "$cid" >&2 || true
        exit 1
    fi
    sleep 1
done

docker exec "$cid" mkdir -p "$dir/data/pam.d"
docker cp "$old" "$cid:$dir/old.deb"
docker cp "$new" "$cid:$dir/new.deb"
docker cp "$trans" "$cid:$dir/trans.deb"
docker cp "$here/test-upgrade.sh" "$cid:$dir/test-upgrade.sh"
docker cp "$data/pam.d/jdv" "$cid:$dir/data/pam.d/jdv"
docker cp "$data/jdv-dummy.conf" "$cid:$dir/data/jdv-dummy.conf"

# NEW's dependencies go in with the image's policy-rc.d in place, then it goes (as in run-install-test.sh).
docker exec "$cid" sh -c 'echo "APT::Install-Recommends \"false\";" >/etc/apt/apt.conf.d/99jdv-install-test'
docker exec "$cid" bash -c 'DEBIAN_FRONTEND=noninteractive apt-get satisfy -y -q "$(dpkg-deb -f "$1" Depends)" >/dev/null && rm -f /usr/sbin/policy-rc.d' _ "$dir/new.deb" ||
    { echo "run-upgrade-test: installing the .deb's dependencies failed" >&2; exit 1; }

status=0
docker exec "$cid" bash "$dir/test-upgrade.sh" "$dir/old.deb" "$dir/new.deb" "$dir/trans.deb" "$dir/data" "$scenario" || status=$?
exit "$status"

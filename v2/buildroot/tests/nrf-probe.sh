#!/usr/bin/env bash
# Host test. All GPIO and probe operations are local stand-ins.
set -euo pipefail
project=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
cc -Wall -Wextra -Werror -Os "$project/device/nrf-probe.c" \
    "$project/tests/nrf-probe-mock.c" -Wl,--wrap={open,ioctl,execv} -o sim
port='[--probe][0:0:/dev/spidev1.1][--protocol][swd]'
[[ $(./sim list) == '[list]' ]]
[[ $(./sim download --help) == '[help][download]' ]]
if ./sim info >log 2>err; then exit 1; fi
[[ ! -s log ]]

touch chip
[[ $(./sim run --speed 8000 --verify --rtt-channel-mode no-block-skip manager) == \
   $'high\n'"[run]${port}[--chip][nRF52840_xxAA][--speed][8000][--verify][--rtt-channel-mode][no-block-skip][manager]"$'\nlow' ]]
[[ $(./sim info --speed 100) == $'high\n'"[info]${port}[--speed][100]"$'\nlow' ]]
[[ $(./sim download --verify --reset 'my app') == \
   $'high\n'"[download]${port}[--chip][nRF52840_xxAA][--verify][--reset][my app]"$'\nlow' ]]

rc=0
FAIL=1 ./sim reset >log || rc=$?
[[ $rc == 42 && $(tail -1 log) == low ]]
NO_PROBE=1 ./sim info >log 2>err || rc=$?
[[ $rc == 127 && $(cat log) == $'high\nlow' ]]

for sig in INT TERM HUP; do
    HOLD=1 ./sim run manager >"log-$sig" &
    pid=$!
    for _ in {1..100}; do
        if grep -q '^\[run\]' "log-$sig" 2>/dev/null; then break; fi
        sleep 0.01
    done
    grep -q '^\[run\]' "log-$sig"
    if ./sim info >busy 2>err; then exit 1; fi
    [[ ! -s busy ]]
    kill -s "$sig" "$pid"
    rc=0
    wait "$pid" || rc=$?
    [[ $rc == $((128 + $(kill -l "$sig"))) && $(tail -1 "log-$sig") == low ]]
done
echo 'nrf-probe tests passed'

#!/usr/bin/env bash
# Run the deploy action in a disposable project, without SSH or SWD hardware.
set -euo pipefail
project=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
mkdir buildroot manager card bin
ln -s card sdcard
sed "s|/sdcard|$tmp/sdcard|g" "$project/lyra-build" >buildroot/lyra-build
export PATH="$tmp/bin:$PATH" LYRA_SSH_HOST=test-host LYRA_SSH_USER=test-user
export LYRA_SSH_KEY="$tmp/test-key" CARGO_TARGET_DIR="target dir"
unset LYRA_NRF_SPEED_KHZ

cat >bin/cargo <<'SCRIPT'
#!/bin/bash
set -eu
[[ $PWD == */manager && "$*" == "build --locked --release --bin manager --target thumbv7em-none-eabi --target-dir "* ]]
[[ $FAIL != build ]]
dir="${!#}/thumbv7em-none-eabi/release"
mkdir -p "$dir"
echo release >"$dir/manager"
SCRIPT
cat >bin/ssh <<'SCRIPT'
#!/bin/bash
set -eu
[[ "$*" == *"-i $LYRA_SSH_KEY "* ]]
if [[ "$*" == *"nrf-probe run"* && -t 2 ]]; then
    [[ "$*" == *" -tt "* ]]
else
    [[ "$*" != *" -tt "* ]]
fi
while [[ $1 != test-user@test-host ]]; do shift; done
shift
exec sh -c "$*"
SCRIPT
cat >bin/scp <<'SCRIPT'
#!/bin/bash
set -eu
[[ "$*" == *"-i $LYRA_SSH_KEY "* && ${!#} == test-user@test-host:* ]]
[[ $FAIL != upload ]]
destination=${!#}
file=${destination#*:}
cp "${@: -2:1}" "$file"
if [[ $FAIL == corrupt ]]; then echo damaged >>"$file"; fi
SCRIPT
cat >bin/mountpoint <<'SCRIPT'
#!/bin/bash
[[ $1 == -q && $2 == "$PWD/card" && $FAIL != unmounted ]]
SCRIPT
cat >bin/nrf-probe <<'SCRIPT'
#!/bin/bash
set -eu
echo "$3" >>calls
[[ $1 == run && $2 == --speed && $4 == --verify && $5 == --rtt-channel-mode ]]
[[ $6 == no-block-skip && $(cat "$7") == release ]]
[[ $FAIL != flash ]]
echo "RTT test message"
SCRIPT
chmod +x bin/*

echo previous >card/manager.elf
for fail in unmounted build upload corrupt flash; do
    if FAIL=$fail bash buildroot/lyra-build nrf-ssh >log 2>&1; then
        echo "Unexpected success for $fail" >&2
        exit 1
    fi
    [[ $(cat card/manager.elf) == previous ]]
    if compgen -G 'card/.manager-*' >/dev/null; then exit 1; fi
    if [[ $fail != flash ]]; then [[ ! -e calls ]]; fi
done
[[ $(cat calls) == 8000 ]]
FAIL=none bash buildroot/lyra-build nrf-ssh
[[ $(cat card/manager.elf) == release ]]
FAIL=none LYRA_NRF_SPEED_KHZ=4000 bash buildroot/lyra-build nrf-ssh >log 2>&1
grep -qx 'RTT test message' log
for bad in 0 124 8001 '1000;exit'; do
    if FAIL=none LYRA_NRF_SPEED_KHZ="$bad" bash buildroot/lyra-build nrf-ssh >log 2>&1; then
        exit 1
    fi
done
[[ $(cat calls) == $'8000\n8000\n4000' ]]
echo 'nrf-ssh tests passed'

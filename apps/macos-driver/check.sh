#!/bin/sh
# Tries out the microphone on this Mac: runs the tests, builds the driver, installs it, records what
# is played into it, replaces it, records again, and removes it. That takes a few minutes, asks for
# the password for sudo, and interrupts the sound of the Mac three times. If something goes wrong,
# it shows what macOS has to say about it.
set -eu
cd "$(dirname "$0")"

driver="target/bundle/Quell Microphone.driver"
installed="/Library/Audio/Plug-Ins/HAL/Quell Microphone.driver"
check=target/release/quell-check

title() {
    printf '\n== %s\n' "$*"
}

# Runs a step. If it fails, the others follow all the same, because they may tell why.
failed=
step() {
    title "$1"
    shift
    "$@" || failed="$failed '$*'"
}

# Shows the last lines that the log of macOS has for a condition.
log_of() {
    sudo log show --last 15m --style compact --info --predicate "$1" | tail -n 150 || true
}

explain() {
    status=$?
    [ $status -ne 0 ] || exit 0
    if [ -x $check ]; then
        title "What another program sees now"
        $check list || true
    fi
    title "The installed driver"
    ls -leO@R "$installed" || true
    codesign --verify --strict --verbose=2 "$installed" || true
    title "The processes of Core Audio"
    pgrep -lf 'coreaudiod|Core.Audio.Driver' || true
    title "What the log says about Quell"
    log_of 'eventMessage CONTAINS[c] "quell"'
    title "What the log says about code that was not loaded"
    log_of 'process == "amfid" OR process == "taskgated-helper" OR process == "syspolicyd"
        OR (process == "kernel" AND eventMessage CONTAINS "AMFI")'
    title "What the log says about Core Audio"
    log_of 'process == "coreaudiod" OR process CONTAINS "Core Audio"
        OR process CONTAINS "Core-Audio-Driver"'
    title "Who may use the microphone, and who has started this"
    # What holds for the Mac, and what the person has decided, which macOS 27 keeps elsewhere.
    sudo sh -c '
        list="Library/Application Support/com.apple.TCC/TCC.db"
        new="/private/var/containers/Data/ProtectedSystem"
        for file in "/$list" "$1/$list" "$new"/*/Data/"$list"; do
            [ ! -e "$file" ] || sqlite3 "$file" "$2"
        done
    ' sh ~ "select client, auth_value from access where service = 'kTCCServiceMicrophone'" || true
    process=$$
    while [ "$process" -gt 0 ]; do
        ps -o pid= -o user= -o comm= -p "$process" || true
        process=$(($(ps -o ppid= -p "$process" || echo 0)))
    done
    title "Programs that crashed lately"
    ls -t /Library/Logs/DiagnosticReports ~/Library/Logs/DiagnosticReports | head -n 20 || true
    if [ -e "$installed" ]; then
        title "Removing it"
        sudo $check remove || true
    fi
    title "This has failed:${failed:- see above, before all the explanations}"
    exit $status
}

if [ -e "$installed" ]; then
    echo "The microphone is installed already. Remove it first, in Quell."
    exit 1
fi
trap explain EXIT

title "This Mac"
sw_vers
uname -m
csrutil status

title "The tests"
cargo test --workspace --locked

title "The driver"
./bundle.sh target/bundle
cargo build --release --locked -p quell-check

title "Installing it"
sudo $check install "$driver"
step "What Core Audio knows" $check list
step "What the system's own report shows" system_profiler SPAudioDataType
step "The sound" $check sound
step "Replacing it" sudo $check install "$driver"
step "The sound after that" $check sound
# What there is to explain has to be looked at while the driver is still there.
[ -z "$failed" ] || exit 1
title "Removing it"
sudo $check remove

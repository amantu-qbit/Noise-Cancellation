#!/bin/sh
# Tries out the microphone on this Mac: runs the tests, builds the driver, installs it, records what
# is played into it, replaces it by another version, records again, and removes it. That takes a few
# minutes, asks for the password for sudo, and interrupts the sound of the Mac three times. If
# something goes wrong, it shows what macOS has to say about it.
set -eu
cd "$(dirname "$0")"

driver="target/bundle/Quell Microphone.driver"
next="target/next/bundle/Quell Microphone.driver"
installed="/Library/Audio/Plug-Ins/HAL/Quell Microphone.driver"
check=target/release/quell-check
start=$(date "+%Y-%m-%d %H:%M:%S")
mkdir -p target/report
touch target/report/start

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

# Shows what the log of macOS has for a condition since we began: the first lines and the last.
# target/report has all of it.
log_of() {
    title "What the log says about $1"
    file="target/report/log of $1.txt"
    sudo log show --start "$start" --style compact --info --predicate "$2" > "$file" || true
    lines=$(wc -l < "$file")
    if [ "$lines" -gt 200 ]; then
        head -n 100 "$file"
        echo "… $((lines - 200)) lines more …"
        tail -n 100 "$file"
    else
        cat "$file"
    fi
}

# Shows the reports about programs that have crashed since we began, if they have to do with sound.
crashes_in() {
    sudo find "$1" -type f -newer target/report/start 2> /dev/null |
        grep -i 'audio\|quell' | while read -r report; do
            title "$report"
            sudo cat "$report" | tee "target/report/$(basename "$report")" | head -n 200
        done || true
}

# The driver says that it has been loaded. People are told to look for it, so it has to be there.
greeting() {
    sudo log show --start "$start" --style compact --info \
        --predicate 'eventMessage CONTAINS "Quell Microphone" AND eventMessage CONTAINS "loaded"' |
        grep "is loaded" || echo "::warning title=Greeting::the log does not have it"
}

explain() {
    status=$?
    [ $status -ne 0 ] || exit 0
    # First of all, before what follows fills the log.
    log_of "Quell" 'eventMessage CONTAINS[c] "quell" AND NOT process IN
        {"audiomxd", "audioaccessoryd", "runningboardd", "opendirectoryd", "tccd"}'
    log_of "code that was not loaded" 'process == "amfid" OR process == "taskgated-helper"
        OR process == "syspolicyd" OR (process == "kernel" AND eventMessage CONTAINS "AMFI")'
    log_of "Core Audio" 'process == "coreaudiod" OR process CONTAINS "Core Audio"
        OR process CONTAINS "Core-Audio-Driver"'
    crashes_in /Library/Logs/DiagnosticReports
    crashes_in ~/Library/Logs/DiagnosticReports
    if [ -x $check ]; then
        title "What another program sees now"
        $check list || true
    fi
    title "The installed driver"
    ls -leO@R "$installed" || true
    codesign --verify --strict --verbose=2 "$installed" || true
    title "The processes of Core Audio"
    pgrep -lf 'coreaudiod|Core.Audio.Driver' || true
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

title "Its next version"
rm -rf target/next
mkdir -p target/next
cp -R Cargo.toml Cargo.lock bundle.sh driver feed check target/next
sed 's/^version = .*/version = "99.0.0"/' driver/Cargo.toml > target/next/driver/Cargo.toml
(cd target/next && cargo update --workspace --offline && ./bundle.sh bundle)

title "Installing it"
sudo $check install "$driver"
step "Its greeting in the log" greeting
step "What Core Audio knows" $check list
step "What the system's own report shows" system_profiler SPAudioDataType
step "The sound" $check sound
step "Replacing it by its next version" sudo $check install "$next"
step "What Core Audio knows after that" $check list
step "The sound after that" $check sound
title "What keeps this Mac from going to sleep now"
pmset -g assertions | grep -i 'audio\|quell' || echo "nothing that has to do with sound"
# What there is to explain has to be looked at while the driver is still there.
[ -z "$failed" ] || exit 1
title "Removing it"
sudo $check remove

#!/usr/bin/env bash
# Build the command line tool, the server, its load tester and the C library
# for this kind of machine, try them, and pack them into out/.
#
#     packaging/programs.sh NAME TARGET [TARGET]
#
# NAME is that of the archive. Two targets go into the same files, which only
# macOS knows.
set -euo pipefail
cd "$(dirname "$0")/.."

name=$1
shift
programs=(quell quelld quell-loadtest)
folder=out/$name
rm -rf "$folder"
mkdir -p "$folder/include"

ending=""
case $1 in
    *windows*) ending=.exe; libraries=(quell_ffi.dll quell_ffi.dll.lib quell_ffi.lib) ;;
    *apple*) libraries=(libquell_ffi.dylib libquell_ffi.a) ;;
    *) libraries=(libquell_ffi.so libquell_ffi.a) ;;
esac

# One file for every kind of processor, or the only one as it is.
join() {
    local file=$1 parts=()
    shift
    for target in "$@"; do parts+=("target/$target/release/$file"); done
    if [ ${#parts[@]} -gt 1 ]; then
        lipo -create "${parts[@]}" -output "$folder/$file"
    else
        cp "${parts[0]}" "$folder/$file"
    fi
}

for target in "$@"; do
    rustup target add "$target"
    cargo build --release --locked --target "$target" -p quell-cli -p quell-server
done
for program in "${programs[@]}"; do join "$program$ending" "$@"; done

# On Linux the programs bring their own C library and run anywhere. A library
# for other programs has to use the one of the system.
hosts=()
for target in "$@"; do
    host=${target/-musl/-gnu}
    rustup target add "$host"
    cargo build --release --locked --target "$host" -p quell-ffi
    hosts+=("$host")
done
for library in "${libraries[@]}"; do join "$library" "${hosts[@]}"; done
# What only a debugger wants is a third of the static library.
if [ -f "$folder/libquell_ffi.a" ]; then strip -S "$folder/libquell_ffi.a"; fi
# Names inside of a library for macOS are those of the machine it was built on.
if [ -f "$folder/libquell_ffi.dylib" ]; then
    install_name_tool -id @rpath/libquell_ffi.dylib "$folder/libquell_ffi.dylib"
    codesign --force --sign - "$folder/libquell_ffi.dylib" "${programs[@]/#/$folder/}"
fi
cp crates/quell-ffi/include/quell.h "$folder/include/"
cp LICENSE README.md CHANGELOG.md "$folder/"

# Do they work?
"$folder/quell$ending" --version
"$folder/quell$ending" synth --seconds 3 -o out/noisy.wav
"$folder/quell$ending" denoise out/noisy.wav out/clean.wav
"$folder/quelld$ending" --listen 127.0.0.1:8099 &
server=$!
trap 'kill $server 2>/dev/null || true' EXIT
for _ in $(seq 50); do
    "$folder/quelld$ending" --listen 127.0.0.1:8099 --check 2>/dev/null && break
    sleep 0.2
done
"$folder/quell-loadtest$ending" -c 20 -d 2 127.0.0.1:8099
kill $server
rm out/noisy.wav out/clean.wav

cd out
if [ -n "$ending" ]; then
    7z a -bso0 "$name.zip" "$name"
else
    tar -czf "$name.tar.gz" "$name"
fi
rm -r "$name"
ls -l

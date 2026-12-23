#!/bin/sh
# Install the app in a fresh container, start it, see whether its window comes
# up, and remove it. Also start the AppImage.
#
#     packaging/try-linux.sh FOLDER
set -eu
folder=$1
arch=$(uname -m)

# A screen that nobody sees, and what a desktop session offers.
start() {
    export HOME=/tmp/home XDG_RUNTIME_DIR=/tmp/run
    mkdir -p "$HOME" "$XDG_RUNTIME_DIR"
    chmod 700 "$XDG_RUNTIME_DIR"
    # The web view keeps its processes in a sandbox that needs rights which a
    # container does not have.
    export WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1
    timeout 90 xvfb-run -a dbus-run-session -- "$@" --check
}

if command -v apt-get >/dev/null; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends xvfb xauth dbus "$folder/Quell-linux-$arch.deb"
    start quell-desktop
    apt-get remove -y -qq quell
else
    dnf install -y -q xorg-x11-server-Xvfb dbus-daemon "$folder/Quell-linux-$arch.rpm"
    start quell-desktop
    # The AppImage counts on some libraries that every desktop has, such as the
    # one for fonts. Here they came with the package, and are to stay.
    dnf remove -y -q --setopt=clean_requirements_on_remove=False quell
fi
if command -v quell-desktop >/dev/null; then
    echo "The app is still there after it was removed." >&2
    exit 1
fi

cp "$folder/Quell-linux-$arch.AppImage" /tmp/Quell.AppImage
chmod +x /tmp/Quell.AppImage
# Containers have no FUSE.
start env APPIMAGE_EXTRACT_AND_RUN=1 /tmp/Quell.AppImage

#!/bin/bash
# For CI: installs the package from a folder in a fresh container, with what it
# recommends, plus the tools tests/distro.sh needs.
set -euo pipefail
dir=$(realpath "$1")
if command -v apt-get >/dev/null; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq "$dir"/cardioid_*_"$(dpkg --print-architecture)".deb \
        pipewire-pulse dbus ffmpeg procps >/dev/null
else
    dnf -q -y install "$dir"/cardioid-*."$(uname -m)".rpm \
        pipewire-pulseaudio dbus-daemon ffmpeg-free procps-ng >/dev/null
fi
cardioid --version

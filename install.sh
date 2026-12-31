#!/bin/sh
# Installs Cardioid for the current user and starts it at login.
# ./install.sh --uninstall removes it again. Settings stay in ~/.config/cardioid.
set -eu
cd "$(dirname "$0")"

bin="$HOME/.local/bin/cardioid"
apps="$HOME/.local/share/applications"
icons="$HOME/.local/share/icons/hicolor/scalable/apps"
autostart="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"

if [ "${1:-}" = "--uninstall" ]; then
    pkill -x cardioid || true
    rm -f "$bin" "$apps/cardioid.desktop" "$autostart/cardioid.desktop" "$icons/cardioid.svg" "$icons/cardioid-muted.svg"
    echo "Removed Cardioid."
    exit 0
fi

for tool in pipewire pw-cli pw-dump pw-metadata pw-record pw-play pactl; do
    command -v "$tool" >/dev/null || { echo "Missing $tool, see Requirements in the README." >&2; exit 1; }
done

# Missing plugins only cost their own stage, so this informs and goes on.
if command -v pacman >/dev/null; then
    hint="sudo pacman -S --needed lsp-plugins-lv2 calf noise-suppression-for-voice"
elif command -v apt-get >/dev/null; then
    hint="sudo apt install lsp-plugins-lv2 calf-plugins"
elif command -v dnf >/dev/null; then
    hint="sudo dnf install lsp-plugins-lv2 lv2-calf-plugins pipewire-module-filter-chain-lv2"
else
    hint="see Requirements in the README"
fi

# A release download ships the binary next to this script; a git clone builds it.
if [ -x ./cardioid ]; then
    built=./cardioid
else
    command -v cargo >/dev/null || { echo "Missing cargo, see Requirements in the README." >&2; exit 1; }
    cargo build --release --locked
    built=target/release/cardioid
fi

# An update keeps "Start at login" off if it was turned off in the app.
login=yes
if [ -e "$bin" ] && [ ! -e "$autostart/cardioid.desktop" ]; then login=no; fi

mkdir -p "$(dirname "$bin")" "$apps" "$icons" "$autostart"
pkill -x cardioid || true
install -m755 "$built" "$bin"
install -m644 assets/cardioid.svg assets/cardioid-muted.svg "$icons/"

entry() {
    cat <<DESKTOP
[Desktop Entry]
Type=Application
Name=Cardioid
Comment=Filtered virtual microphone for OBS, Discord and other apps
Exec="$bin"$1
Icon=cardioid
Categories=AudioVideo;Audio;Mixer;
Keywords=microphone;noise;voice;pipewire;
StartupWMClass=cardioid
DESKTOP
}
{
    entry ""
    cat <<DESKTOP
Actions=mute;bypass;quit;

[Desktop Action mute]
Name=Mute or unmute
Exec="$bin" --toggle-mute

[Desktop Action bypass]
Name=Bypass filters on or off
Exec="$bin" --toggle-bypass

[Desktop Action quit]
Name=Quit
Exec="$bin" --quit
DESKTOP
} > "$apps/cardioid.desktop"
if [ "$login" = yes ]; then entry " --background" > "$autostart/cardioid.desktop"; fi

# Running KDE processes index icon folders at startup, so a new icon stays
# missing until they rescan. Must happen before the tray item registers.
dbus-send --session --type=signal /KIconLoader org.kde.KIconLoader.iconChanged int32:0 2>/dev/null || true

"$bin" --background >/dev/null 2>&1 &
echo "Installed. Cardioid is running."
echo "Filter plugins, if the app says one is missing: $hint"

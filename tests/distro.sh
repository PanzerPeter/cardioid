#!/bin/bash
# Runs Cardioid's real filter chain against fake mics in a private PipeWire
# session, for containers without sound hardware. Needs pipewire, wireplumber,
# pactl, ffmpeg, dbus-daemon and the filter plugins.
#   tests/distro.sh path/to/bin/cardioid
# WITHOUT lists plugins the distro is known to lack, such as WITHOUT="nr".
set -u
[ -e /dev/snd ] && { echo "Real sound hardware here. Run this in a container." >&2; exit 2; }
cardioid=$(realpath "$1")
work=$(mktemp -d)
export HOME="$work" XDG_RUNTIME_DIR="$work/run" XDG_CONFIG_HOME="$work/config"
mkdir -m700 "$XDG_RUNTIME_DIR"
mkdir -p "$XDG_CONFIG_HOME/cardioid"
DBUS_SESSION_BUS_ADDRESS=$(dbus-daemon --session --fork --print-address)
export DBUS_SESSION_BUS_ADDRESS
log="$XDG_RUNTIME_DIR/cardioid/chain.log"
failed=0

check() { # description command...
    local what=$1
    shift
    if "$@"; then echo "ok    $what"; else echo "FAIL  $what"; failed=1; fi
}
wait_for() { for _ in $(seq 50); do "$@" >/dev/null 2>&1 && return; sleep 0.1; done; return 1; }
has_port() { { pw-link -o; pw-link -i; } | grep -q "^$1"; }

mic() { # name frequency: a stereo mic with a tone on its left input only
    ffmpeg -loglevel error -y -f lavfi -i "aevalsrc=0.1*sin($2*2*PI*t)|0:s=48000:d=120" "$work/$1.wav"
    pw-cli create-node adapter "{ factory.name=support.null-audio-sink node.name=$1
        media.class=Audio/Source/Virtual audio.position=[ FL FR ] object.linger=true }" >/dev/null
    wait_for has_port "$1:input_FR"
    pw-play -P "{ node.name=feed-$1 node.autoconnect=false }" "$work/$1.wav" &
    wait_for has_port "feed-$1:output_FR"
    pw-link "feed-$1:output_FL" "$1:input_FL"
    pw-link "feed-$1:output_FR" "$1:input_FR"
}

peak() { # whole dB that apps hear from Cardioid, -99 for silence
    timeout 1.6 pw-record --target cardioid --channels 1 \
        -P "{ node.dont-fallback=true node.linger=true }" "$work/out.wav" 2>/dev/null
    ffmpeg -hide_banner -ss 0.6 -i "$work/out.wav" -af astats=measure_overall=Peak_level:measure_perchannel=none \
        -f null - 2>&1 | sed -n 's/.*Peak level dB: //p' | sed 's/-inf/-99/' | xargs printf '%.0f'
}
hears() { local p; p=$(peak); [ "$p" -ge "$(($1 - 1))" ] && [ "$p" -le "$(($1 + 1))" ] || { echo "      heard $p dB, expected $1 dB"; false; }; }

start() { # settings fields
    "$cardioid" --quit 2>/dev/null
    wait_for sh -c "! pgrep -x cardioid"
    echo "{\"device\":\"desk\",\"output_gain\":0,$1}" > "$XDG_CONFIG_HOME/cardioid/settings.json"
    "$cardioid" --background 2>"$work/service.log" &
    wait_for has_port cardioid:capture_MONO || cat "$log"
    sleep 1
}
props() { pw-cli e cardioid_capture Props; }
loaded() { props | grep -q "\"$1:"; }
unlinked() { ! pw-link -l | grep -A1 "^cardioid_capture:input" | grep -q "|<-"; }

pipewire 2>"$work/pipewire.log" &
wait_for pw-cli info 0
wireplumber 2>"$work/wireplumber.log" &
pipewire-pulse 2>/dev/null &
wait_for pactl info
mic desk 440
mic other 880
# The fallback a session manager would pick is a loud mic, so a leak shows.
wait_for pactl set-default-source other

start '"bypass":true,"channel":"First"'
check "the left input arrives at full level" hears -20
"$cardioid" --mute
check "mute is silent" hears -99
"$cardioid" --unmute
check "unmute brings it back" hears -20
pw-cli destroy desk
sleep 1.5
check "an unplugged mic leaves nothing connected" unlinked
check "an unplugged mic is silence, not the other mic" hears -99
mic desk 440
sleep 1.5
check "the mic is picked up again" hears -20

start '"bypass":true,"channel":"Second"'
check "the right input is silent" hears -99
start '"bypass":true'
check "the mix of both is 6 dB lower" hears -26

start '"channel":"First"'
for node in nr hp gate comp ds eq lim; do
    case " ${WITHOUT:-} " in
        *" $node "*) ;;
        *) check "plugin $node is in the chain" loaded "$node" ;;
    esac
done
check "the filters start without errors" sh -c "! grep '^\[E\]' '$log' | grep -v 'mod.rt '"
check "presets switch" "$cardioid" --preset "noisy room"
sleep 0.5
check "the preset reaches the filters" sh -c "pw-cli e cardioid_capture Props | tr , . | grep -A1 'nr:VAD Threshold' | grep -q 85"
check "an unknown preset is refused" sh -c "! '$cardioid' --preset nope 2>/dev/null"
"$cardioid" --quit
check "quit removes the input" wait_for sh -c "! pw-link -o | grep -q ^cardioid:"

if [ $failed = 1 ]; then cat "$work/service.log" "$log"; fi
kill $(jobs -p) 2>/dev/null
exit $failed

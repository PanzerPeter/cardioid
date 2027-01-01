<p align="center"><img src="assets/cardioid.svg" width="96" alt=""></p>

# Cardioid

A virtual microphone for PipeWire. Cardioid reads one physical mic, runs it
through noise reduction, a filter, gate, compressor, de-esser, equalizer and
limiter, and offers the result to OBS, Discord and other apps as an input called
Cardioid.

Guided setup listens to your room and your voice and sets the levels for your mic.
After that, four sliders are enough for most people, and every control of the
filters is one click away. Mute and presets also work from the tray or a keyboard
shortcut.

It handles the microphone and nothing else. Desktop audio has no route into the
chain, and if the mic is unplugged the input stays silent until the mic returns.
It never falls back to another source. The name comes from the cardioid pickup
pattern, which takes sound from the front of a mic and rejects the rest.

![The simple view, with four sliders next to the live levels](assets/screenshot.png)

![The advanced view, with the filter chain across the top and the equalizer below](assets/screenshot-advanced.png)

## Filters

| Stage | Plugin | Broadcast preset |
| --- | --- | --- |
| Noise reduction | RNNoise, or DeepFilterNet if you install it | Voice threshold 65 % |
| Filter | LSP Filter | High-pass at 90 Hz, 24 dB per octave |
| Gate | LSP Gate | Opens at -50 dB, reduces by 40 dB |
| Compressor | LSP Compressor | 3.2:1 from -18 dB, 5 dB makeup |
| De-esser | Calf Deesser | -22 dB at 4.8 kHz |
| Equalizer | LSP Parametric Equalizer x8 | About -2 dB near 270 Hz, up to +3 dB at 3 to 5 kHz |
| Limiter | LSP Limiter | -3 dB, lifted back to 0 dB |

A stage whose plugin isn't installed is skipped, and the window says what to
install. The other stages keep working.

After the limiter, Output level lowers the result by 1 dB so that apps which
convert the sound don't clip it.

Broadcast is the default and was tuned by ear on a HyperX DuoCast. Natural, Noisy
room and Deep voice are starting points that haven't been tuned on real voices.
Run guided setup on any mic, because the presets expect a voice at the level it
sets.

## Requirements

- PipeWire with WirePlumber, including the `pw-*` tools and `pactl`
- The filter plugins below. The `.deb` and `.rpm` install them for you.
- Rust 1.95 or newer, only when building from source
- For the tray icon, a desktop with a StatusNotifierItem tray. KDE Plasma has one
  built in, GNOME needs the AppIndicator extension. Cardioid also works without a
  tray.

| Distro | Plugins |
| --- | --- |
| Arch | `sudo pacman -S lsp-plugins-lv2 calf noise-suppression-for-voice` |
| Debian 13 | `sudo apt install lsp-plugins-lv2 calf-plugins` |
| Ubuntu 26.04 | `sudo apt install lsp-plugins-lv2 calf-plugins libspa-0.2-modules-extra` |
| Fedora | `sudo dnf install lsp-plugins-lv2 lv2-calf-plugins pipewire-module-filter-chain-lv2` |

**Ubuntu 24.04 and Linux Mint 22** have a PipeWire without LV2 support. Noise
reduction, gain and mute work there, the other stages are skipped.

RNNoise comes with the downloads. When you build from source on a distro that
doesn't package it, put `librnnoise_ladspa.so` from the
[noise-suppression-for-voice release](https://github.com/werman/noise-suppression-for-voice/releases)
in `~/.ladspa`. Plugins in other folders are found through `LADSPA_PATH` and
`LV2_PATH`.

Every change is tested in containers with Debian 13, Ubuntu 24.04 and 26.04, and
Fedora, using made-up mics. On real hardware Cardioid is developed on CachyOS with
KDE Plasma on Wayland. If it doesn't work for you, please open an issue with the
contents of `$XDG_RUNTIME_DIR/cardioid/chain.log`.

### DeepFilterNet

DeepFilterNet is a second noise reduction engine. In a test with constant noise it
used about 37 % of one processor core, RNNoise about 2 %. Install
`deepfilternet-ladspa` on Arch, or put `libdeep_filter_ladspa-*.so` for your
processor from the
[DeepFilterNet release](https://github.com/Rikorose/DeepFilterNet/releases) in
`~/.ladspa`. Reopen Cardioid and choose it in the Noise stage of the advanced view.

## Install

Get the file for your distro and processor from the
[releases page](https://github.com/PanzerPeter/cardioid/releases).

Debian and Ubuntu:

    sudo apt install ./cardioid_*.deb

Fedora:

    sudo dnf install ./cardioid-*.rpm

Then open Cardioid from the app menu. Turn on Start at login in its settings if you
want the filters to always run.

Any other distro, installed for your user only:

    tar -xzf cardioid-*-unknown-linux-gnu.tar.gz
    cd cardioid-*-unknown-linux-gnu
    ./install.sh

To build from source instead:

    git clone https://github.com/PanzerPeter/cardioid
    cd cardioid
    ./install.sh

`install.sh` puts Cardioid into `~/.local/bin`, building it first when run from a
clone, adds it to the app menu and starts it at login. `./install.sh --uninstall`
removes all of that and keeps your settings. Use either the package or the script,
not both.

## Use

Choose your mic, click **Set up my mic** and follow the two steps. Then pick
Cardioid as the input in OBS, Discord or any other app, or turn on Use as default
microphone in Settings. Turn off the app's own noise suppression and automatic gain
so they don't work against the filters.

With a stereo mic or an audio interface, Left / 1 and Right / 2 use one of its
inputs alone. Mix blends both, which makes a mic on a single input 6 dB quieter.
Only the first two inputs of an interface can be chosen.

Each mic keeps its own gain, input choice and filters, and gets them back when you
switch to it again.

Closing the window leaves the filters running. Quit in the tray menu or under
Settings stops them. While no app is listening the mic stays closed, and it opens while the
Cardioid window is open so the meters can show a level.

Drag or scroll a knob to change it, hold Shift for fine control, and double-click
to go back to the default. Click the number under it to type a value. Settings are
saved to `~/.config/cardioid/settings.json`.

The sliders of the simple view move controls of the advanced one: Noise removal the
voice threshold, Warmth and Clarity a low and a high shelf of the equalizer,
Loudness the compressor's makeup gain.

Settings also holds the theme, the interface size and Start at login.

### Presets

A preset sets the filters and leaves your mic, its gain and mute alone. After you
change something, Save as stores it under a name. Saved presets are files in
`~/.config/cardioid/presets`, so you can share one by copying it.

### Shortcuts

Bind these commands to keys in your desktop's shortcut settings. They act on the
running Cardioid.

| Command | Effect |
| --- | --- |
| `cardioid --toggle-mute` | Mutes or unmutes the virtual mic |
| `cardioid --mute`, `cardioid --unmute` | For push-to-talk and macro keys |
| `cardioid --preset "Noisy room"` | Switches to a preset, `--list-presets` shows the names |
| `cardioid --toggle-bypass` | Turns all filters off or back on |
| `cardioid --quit` | Stops the filters and closes Cardioid |

A middle click on the tray icon also toggles mute, on desktops that support it.

### Hearing yourself

Hear myself plays what apps hear on your default output until you turn it off or
close the window. Use headphones, because speakers feed back into the mic.

### Test recording

Record a test captures 10 seconds before and after the filters at the same time,
so With filters and Original play back the same words. Playback goes to your
default output and never reaches the virtual mic. The takes are stored in
`$XDG_RUNTIME_DIR/cardioid` and deleted when you close the window.

## Troubleshooting

| Problem | Fix |
| --- | --- |
| The app says the mic is sending pure silence | Check the mic's mute switch and gain. |
| The app says the filters can't start | The full error is in `$XDG_RUNTIME_DIR/cardioid/chain.log`. |
| A stage says Not installed | Install its plugin, then quit and reopen Cardioid. If all but Noise say so, PipeWire's LV2 support is missing, see Requirements. |
| Setup says your voice didn't stand out | Move closer to the mic, or turn down what makes the noise. |
| Settings are back to the defaults | An unreadable settings file is moved to `~/.config/cardioid/settings.json.bad`. |
| Cardioid isn't listed in an app | Check that it's running with `pactl list short sources`, then restart the app. |
| No tray icon on GNOME | Install the AppIndicator extension. |

## How it works

PipeWire's filter-chain module hosts the plugins in a separate `pipewire -c`
process, so no audio passes through the Rust code. Its capture stream targets one
device with `node.dont-fallback` and `node.linger`, which makes WirePlumber wait for
that device instead of linking anything else. WirePlumber 0.4 doesn't know those
settings, so there Cardioid makes the connection itself with `pw-link`.

The background service owns the tray icon and restarts the filter process if it
stops. The window is its own process that sends parameter changes with `pw-cli`,
so closing it frees its memory.

Run the tests with `cargo test`. `cargo test -- --ignored` also checks a running
service and a connected mic. `tests/distro.sh` runs the real filters against fake
mics and is meant for containers. `packaging/build.sh` builds the release files.

## License

MIT, see [LICENSE](LICENSE). Fira Sans in `assets/fonts` is under the SIL Open Font
License. The audio plugins are separate projects that PipeWire loads at runtime. The
downloads include one of them, the RNNoise plugin
[noise-suppression-for-voice](https://github.com/werman/noise-suppression-for-voice),
under the GPL version 3. Its source is attached to each release.

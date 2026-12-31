<p align="center"><img src="assets/cardioid.svg" width="96" alt=""></p>

# Cardioid

A virtual microphone for PipeWire. Cardioid reads one physical mic, runs it
through noise reduction, a filter, gate, compressor, de-esser, equalizer and
limiter, and offers the result to OBS, Discord and other apps as an input called
Cardioid.

Four presets are built in and you can save your own. The window has a dark and a
light theme, and mute works from the window, the tray or a keyboard shortcut.

It handles the microphone and nothing else. Desktop audio has no route into the
chain, and if the mic is unplugged the input stays silent until the mic returns.
It never falls back to another source. The name comes from the cardioid pickup
pattern, which takes sound from the front of a mic and rejects the rest.

![The Cardioid window, with the filter chain across the top and live levels below](assets/screenshot.png)

## Filters

| Stage | Plugin | Broadcast preset |
| --- | --- | --- |
| Noise reduction | RNNoise | Voice threshold 65 % |
| Filter | LSP Filter | High-pass at 90 Hz, 24 dB per octave |
| Gate | LSP Gate | Opens at -50 dB, reduces by 40 dB |
| Compressor | LSP Compressor | 3.2:1 from -18 dB, 5 dB makeup |
| De-esser | Calf Deesser | -22 dB at 4.8 kHz |
| Equalizer | LSP Parametric Equalizer x8 | About -2 dB near 270 Hz, up to +3 dB at 3 to 5 kHz |
| Limiter | LSP Limiter | -3 dB, lifted back to 0 dB |

A stage whose plugin isn't installed is skipped, and the window says what to
install. The other stages keep working.

Broadcast is the default and was tuned by ear on a HyperX DuoCast. Natural, Noisy
room and Deep voice are starting points that haven't been tuned on real voices.
Other mics will probably need different input gain and gate settings.

## Requirements

- PipeWire with WirePlumber 0.5 or newer, including the `pw-*` tools and `pactl`.
  Older WirePlumber versions don't know the settings that pin Cardioid to one mic.
- The filter plugins below
- Rust 1.95 or newer, only when building from source
- For the tray icon, a desktop with a StatusNotifierItem tray. KDE Plasma has one
  built in, GNOME needs the AppIndicator extension. Cardioid also works without a
  tray.

| Distro | Plugins |
| --- | --- |
| Arch | `sudo pacman -S lsp-plugins-lv2 calf noise-suppression-for-voice` |
| Debian, Ubuntu | `sudo apt install lsp-plugins-lv2 calf-plugins` |
| Fedora | `sudo dnf install lsp-plugins-lv2 lv2-calf-plugins pipewire-module-filter-chain-lv2` |

Debian, Ubuntu and Fedora don't package RNNoise for PipeWire. For noise reduction
there, download the
[noise-suppression-for-voice release](https://github.com/werman/noise-suppression-for-voice/releases)
and put `librnnoise_ladspa.so` in `~/.ladspa`. Plugins in other folders are found
through `LADSPA_PATH` and `LV2_PATH`.

Cardioid is developed on CachyOS with KDE Plasma on Wayland and PipeWire 1.6, and
hasn't been tested anywhere else. If it doesn't work on your distro, please open an
issue with the contents of `$XDG_RUNTIME_DIR/cardioid/chain.log`.

## Install

Download the archive for your processor (`x86_64` or `aarch64`) from the
[releases page](https://github.com/PanzerPeter/cardioid/releases), then:

    tar -xzf cardioid-*-unknown-linux-gnu.tar.gz
    cd cardioid-*-unknown-linux-gnu
    ./install.sh

To build from source instead:

    git clone https://github.com/PanzerPeter/cardioid
    cd cardioid
    ./install.sh

The script installs Cardioid into `~/.local/bin`, building it first when run from a
clone, adds it to the app menu and starts it at login. `./install.sh --uninstall` removes all of that and keeps your settings.

## Use

Pick Cardioid as the input in OBS, Discord or any other app, then turn off that
app's own noise suppression and automatic gain so they don't work against the
filters.

Closing the window leaves the filters running. Quit in the tray menu or under
Settings stops them. While no app is listening the mic stays closed, and it opens while the
Cardioid window is open so the meters can show a level.

Drag or scroll a knob to change it, hold Shift for fine control, and double-click
to go back to the default. Click the number under it to type a value. Settings are
saved to `~/.config/cardioid/settings.json`.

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
| `cardioid --toggle-bypass` | Turns all filters off or back on |
| `cardioid --quit` | Stops the filters and closes Cardioid |

A middle click on the tray icon also toggles mute, on desktops that support it.

### Test recording

Record a test captures 10 seconds before and after the filters at the same time,
so With filters and Original play back the same words. Playback goes to your
default output and never reaches the virtual mic. The takes are stored in
`$XDG_RUNTIME_DIR/cardioid` and deleted when you close the window.

## Troubleshooting

| Problem | Fix |
| --- | --- |
| The app says the mic is sending pure silence | Check the mic's mute switch and gain. |
| The app says the filters can't start | The full error is in `$XDG_RUNTIME_DIR/cardioid/chain.log`. On Fedora, check that `pipewire-module-filter-chain-lv2` is installed. |
| A stage says Not installed | Install its plugin, then quit and reopen Cardioid. |
| Settings are back to the defaults | An unreadable settings file is moved to `~/.config/cardioid/settings.json.bad`. |
| Cardioid isn't listed in an app | Check that it's running with `pactl list short sources`, then restart the app. |
| No tray icon on GNOME | Install the AppIndicator extension. |

## How it works

PipeWire's filter-chain module hosts the plugins in a separate `pipewire -c`
process, so no audio passes through the Rust code. Its capture stream targets one
device with `node.dont-fallback` and `node.linger`, which makes WirePlumber wait for
that device instead of linking anything else.

The background service owns the tray icon and restarts the filter process if it
stops. The window is its own process that sends parameter changes with `pw-cli`,
so closing it frees its memory.

Run the tests with `cargo test`. `cargo test -- --ignored` also checks a running
service and a connected mic.

## License

MIT, see [LICENSE](LICENSE). Fira Sans in `assets/fonts` is under the SIL Open Font
License. The audio plugins are separate projects that PipeWire loads at runtime,
and Cardioid doesn't include them.

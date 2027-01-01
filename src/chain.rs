//! Filter chain model. `ports()` is the single source of truth: it feeds both
//! the generated PipeWire config and the live parameter updates.

use crate::plugins::Plugins;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{env, fs};

pub const NODE: &str = "cardioid";
pub const CAPTURE: &str = "cardioid_capture";
pub const SAMPLE_RATE: f32 = 48000.0;
pub const INPUT_GAIN: f32 = 20.0;
/// Only lowers: the limiter already peaks at 0 dB, so more would clip.
pub const OUTPUT_GAIN: (f32, f32) = (-24.0, 0.0);
pub const EQ_GAIN: f32 = 12.0;
pub const EQ_FREQ: (f32, f32) = (20.0, 20000.0);
pub const EQ_Q: (f32, f32) = (0.2, 10.0);
pub const ZOOM: (f32, f32) = (0.8, 1.5);

pub const NOISE: usize = 0;
pub const FILTER: usize = 1;
pub const GATE: usize = 2;
pub const COMPRESSOR: usize = 3;
pub const DEESSER: usize = 4;
pub const EQ: usize = 5;
pub const LIMITER: usize = 6;
pub const STAGES: [&str; 7] = [
    "Noise reduction",
    "Filter",
    "Gate",
    "Compressor",
    "De-esser",
    "Equalizer",
    "Limiter",
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Unit {
    Db,
    /// dB for a plugin that takes dB instead of a linear gain.
    PlainDb,
    Ms,
    Hz,
    Ratio,
    Plain,
    Percent,
    Choice,
}

pub struct Param {
    pub stage: usize,
    pub key: &'static str,
    pub label: &'static str,
    pub unit: Unit,
    pub min: f32,
    pub max: f32,
    pub preset: f32,
    pub port: &'static str,
    pub choices: &'static [(&'static str, f32)],
}

const fn knob(
    stage: usize,
    key: &'static str,
    label: &'static str,
    unit: Unit,
    range: (f32, f32),
    preset: f32,
    port: &'static str,
) -> Param {
    Param {
        stage,
        key,
        label,
        unit,
        min: range.0,
        max: range.1,
        preset,
        port,
        choices: &[],
    }
}

const fn choice(
    stage: usize,
    key: &'static str,
    label: &'static str,
    preset: f32,
    port: &'static str,
    choices: &'static [(&'static str, f32)],
) -> Param {
    Param {
        stage,
        key,
        label,
        unit: Unit::Choice,
        min: 0.0,
        max: 0.0,
        preset,
        port,
        choices,
    }
}

const OFF_ON: &[(&str, f32)] = &[("Off", 0.0), ("On", 1.0)];

/// Preset values were tuned by ear on a HyperX DuoCast.
#[rustfmt::skip]
pub const PARAMS: &[Param] = &[
    knob(NOISE, "nr.vad", "Voice threshold", Unit::Percent, (0.0, 99.0), 65.0, "nr:VAD Threshold (%)"),
    knob(NOISE, "nr.grace", "Speech hold", Unit::Ms, (0.0, 1000.0), 200.0, "nr:VAD Grace Period (ms)"),
    knob(NOISE, "nr.retro", "Keep word starts", Unit::Ms, (0.0, 200.0), 0.0, "nr:Retroactive VAD Grace (ms)"),
    knob(NOISE, "df.limit", "Most removed", Unit::PlainDb, (0.0, 100.0), 100.0, "df:Attenuation Limit (dB)"),
    knob(NOISE, "df.post", "Extra cleaning", Unit::Plain, (0.0, 0.05), 0.0, "df:Post Filter Beta"),
    knob(FILTER, "hp.freq", "Cutoff", Unit::Hz, (20.0, 500.0), 90.0, "hp:f"),
    choice(FILTER, "hp.slope", "Slope", 1.0, "hp:s", &[("12 dB", 0.0), ("24 dB", 1.0), ("36 dB", 2.0), ("48 dB", 3.0)]),
    knob(GATE, "gate.threshold", "Threshold", Unit::Db, (-80.0, 0.0), -50.0, "gate:gt"),
    knob(GATE, "gate.reduction", "Reduction", Unit::Db, (-72.0, 0.0), -40.0, "gate:gr"),
    knob(GATE, "gate.attack", "Attack", Unit::Ms, (0.1, 500.0), 10.0, "gate:at"),
    knob(GATE, "gate.hold", "Hold", Unit::Ms, (0.0, 1000.0), 0.0, "gate:hold"),
    knob(GATE, "gate.release", "Release", Unit::Ms, (1.0, 5000.0), 145.0, "gate:rt"),
    knob(GATE, "gate.hyst_th", "Close below", Unit::Db, (-40.0, 0.0), -10.0, "gate:ht"),
    choice(GATE, "gate.hyst", "Hysteresis", 1.0, "gate:gh", OFF_ON),
    knob(COMPRESSOR, "comp.threshold", "Threshold", Unit::Db, (-60.0, 0.0), -18.0, "comp:al"),
    knob(COMPRESSOR, "comp.ratio", "Ratio", Unit::Ratio, (1.0, 20.0), 3.2, "comp:cr"),
    knob(COMPRESSOR, "comp.knee", "Knee", Unit::Db, (-24.0, 0.0), -6.0, "comp:kn"),
    knob(COMPRESSOR, "comp.attack", "Attack", Unit::Ms, (0.1, 200.0), 10.0, "comp:at"),
    knob(COMPRESSOR, "comp.release", "Release", Unit::Ms, (1.0, 2000.0), 100.0, "comp:rt"),
    knob(COMPRESSOR, "comp.makeup", "Makeup", Unit::Db, (0.0, 24.0), 5.0, "comp:mk"),
    knob(DEESSER, "ds.threshold", "Threshold", Unit::Db, (-60.0, 0.0), -22.0, "ds:threshold"),
    knob(DEESSER, "ds.ratio", "Ratio", Unit::Ratio, (1.0, 20.0), 3.0, "ds:ratio"),
    knob(DEESSER, "ds.peak", "Sibilance", Unit::Hz, (2000.0, 12000.0), 4800.0, "ds:f2_freq"),
    knob(DEESSER, "ds.split", "Split", Unit::Hz, (2000.0, 12000.0), 6000.0, "ds:f1_freq"),
    choice(DEESSER, "ds.mode", "Reduce", 0.0, "ds:mode", &[("Whole signal", 0.0), ("Highs only", 1.0)]),
    knob(LIMITER, "lim.threshold", "Threshold", Unit::Db, (-24.0, 0.0), -3.0, "lim:th"),
    knob(LIMITER, "lim.attack", "Attack", Unit::Ms, (0.25, 20.0), 5.0, "lim:at"),
    knob(LIMITER, "lim.release", "Release", Unit::Ms, (0.25, 20.0), 20.0, "lim:rt"),
    knob(LIMITER, "lim.lookahead", "Lookahead", Unit::Ms, (0.1, 20.0), 5.0, "lim:lk"),
    choice(LIMITER, "lim.boost", "Lift to 0 dB", 1.0, "lim:boost", OFF_ON),
];

/// Ports that never change at runtime.
const FIXED: &[(&str, f32)] = &[
    ("hp:ft", 1.0),   // hi-pass
    ("hp:fm", 3.0),   // BWC (MT)
    ("lim:alr", 0.0), // automatic level regulation off
    ("lim:ovs", 12.0),
];

/// (label, LSP `ft` value)
pub const BAND_KINDS: &[(&str, u8)] =
    &[("Off", 0), ("Bell", 1), ("Low shelf", 5), ("High shelf", 3)];
const BELL: u8 = 1;
pub const LOW_SHELF: u8 = 5;
pub const HIGH_SHELF: u8 = 3;

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Band {
    pub kind: u8,
    pub freq: f32,
    pub gain: f32,
    pub q: f32,
}

const fn band(kind: u8, freq: f32, gain: f32, q: f32) -> Band {
    Band {
        kind,
        freq,
        gain,
        q,
    }
}

const fn bell(freq: f32, gain: f32) -> Band {
    band(BELL, freq, gain, 4.36)
}

const OFF_BAND: Band = band(0, 1000.0, 0.0, 1.0);

/// A small cut around 270 Hz and a lift across 3 to 5 kHz and near 9 kHz.
pub const PRESET_EQ: [Band; 8] = [
    bell(239.0, -2.05),
    bell(297.0, -1.9),
    bell(3192.0, 2.02),
    bell(3961.0, 2.93),
    bell(4915.0, 2.02),
    bell(9394.0, 1.39),
    OFF_BAND,
    OFF_BAND,
];

/// Which inputs of a stereo mic or audio interface to use.
#[derive(Clone, Copy, PartialEq, Debug, Default, Serialize, Deserialize)]
pub enum Channel {
    #[default]
    Mix,
    First,
    Second,
}

impl Channel {
    /// Mixer gains for the two inputs. A mono mic arrives on both of them.
    fn gains(self) -> [f32; 2] {
        match self {
            Channel::Mix => [0.5, 0.5],
            Channel::First => [1.0, 0.0],
            Channel::Second => [0.0, 1.0],
        }
    }
}

/// What is remembered for a mic while another one is in use.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct MicSetup {
    input_gain: f32,
    output_gain: f32,
    channel: Channel,
    sound: Preset,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub device: String,
    pub bypass: bool,
    pub muted: bool,
    pub light: bool,
    pub zoom: f32,
    pub input_gain: f32,
    pub output_gain: f32,
    pub channel: Channel,
    /// DeepFilterNet instead of RNNoise.
    pub deep_filter: bool,
    /// The window with a few sliders. Off for settings saved before it
    /// existed, so an update doesn't hide the controls someone is used to.
    #[serde(default)]
    pub simple: bool,
    /// Setups of the mics that aren't in use, by node name.
    pub mics: BTreeMap<String, MicSetup>,
    pub on: [bool; 7],
    pub values: BTreeMap<String, f32>,
    pub eq: [Band; 8],
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            device: String::new(),
            bypass: false,
            muted: false,
            light: false,
            zoom: 1.0,
            input_gain: 0.0,
            output_gain: -1.0,
            channel: Channel::Mix,
            deep_filter: false,
            simple: true,
            mics: BTreeMap::new(),
            on: [true; 7],
            values: BTreeMap::new(),
            eq: PRESET_EQ,
        }
    }
}

/// The part of the settings that shapes the sound. The mic, its gain and the
/// window preferences stay as they are when a preset is applied.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Preset {
    pub on: [bool; 7],
    pub values: BTreeMap<String, f32>,
    pub eq: [Band; 8],
}

const NATURAL_EQ: [Band; 8] = [
    band(BELL, 280.0, -1.5, 1.0),
    band(BELL, 4000.0, 1.5, 0.8),
    OFF_BAND,
    OFF_BAND,
    OFF_BAND,
    OFF_BAND,
    OFF_BAND,
    OFF_BAND,
];
const DEEP_EQ: [Band; 8] = [
    band(LOW_SHELF, 140.0, 2.5, 0.7),
    band(BELL, 320.0, -2.5, 1.2),
    band(BELL, 3500.0, 2.0, 1.0),
    OFF_BAND,
    OFF_BAND,
    OFF_BAND,
    OFF_BAND,
    OFF_BAND,
];

type Builtin = (
    &'static str,
    &'static [usize],
    &'static [(&'static str, f32)],
    [Band; 8],
);

/// (name, stages turned off, differences from the defaults, equalizer)
#[rustfmt::skip]
const BUILTINS: &[Builtin] = &[
    ("Broadcast", &[], &[], PRESET_EQ),
    ("Natural", &[GATE], &[
        ("nr.vad", 50.0), ("nr.grace", 300.0), ("hp.freq", 80.0),
        ("comp.threshold", -20.0), ("comp.ratio", 2.0), ("comp.makeup", 3.0),
    ], NATURAL_EQ),
    ("Noisy room", &[], &[
        ("nr.vad", 85.0), ("nr.retro", 20.0), ("hp.freq", 110.0), ("hp.slope", 2.0),
        ("gate.threshold", -42.0), ("comp.ratio", 2.5), ("comp.makeup", 3.0),
    ], PRESET_EQ),
    ("Deep voice", &[], &[("hp.freq", 70.0)], DEEP_EQ),
];

pub fn builtin_presets() -> Vec<(String, Preset)> {
    BUILTINS
        .iter()
        .map(|(name, off, values, eq)| {
            let s = Settings {
                on: std::array::from_fn(|stage| !off.contains(&stage)),
                values: values.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
                eq: *eq,
                ..Default::default()
            };
            (name.to_string(), s.preset())
        })
        .collect()
}

pub fn all_presets() -> Vec<(String, Preset)> {
    let mut presets = builtin_presets();
    presets.extend(saved_presets(&presets_dir()));
    presets
}

/// A preset name is also its file name.
pub fn valid_preset_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 40
        && !name.starts_with('.')
        && !name.contains(|c: char| c == '/' || c.is_control())
        && !BUILTINS.iter().any(|b| b.0.eq_ignore_ascii_case(name))
}

pub fn presets_dir() -> PathBuf {
    config_home().join("cardioid/presets")
}

pub fn saved_presets(dir: &Path) -> Vec<(String, Preset)> {
    let mut presets: Vec<(String, Preset)> = fs::read_dir(dir)
        .into_iter()
        .flat_map(|files| files.flatten())
        .filter_map(|file| {
            let path = file.path();
            let name = path.file_stem()?.to_str()?.to_string();
            if path.extension()? != "json" || !valid_preset_name(&name) {
                return None;
            }
            // Same fields as the settings file, so it gets the same checks.
            let s: Settings = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
            Some((name, s.checked().preset()))
        })
        .collect();
    presets.sort_by_key(|(name, _)| name.to_lowercase());
    presets
}

pub fn save_preset(dir: &Path, name: &str, preset: &Preset) -> std::io::Result<()> {
    write_json(&dir.join(format!("{name}.json")), preset)
}

/// Writes a whole new file first, so a crash can't leave half of one.
fn write_json(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    fs::create_dir_all(path.parent().expect("config files have a parent"))?;
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    fs::rename(tmp, path)
}

pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

pub fn param(key: &str) -> &'static Param {
    PARAMS
        .iter()
        .find(|p| p.key == key)
        .expect("known param key")
}

impl Settings {
    pub fn get(&self, key: &str) -> f32 {
        self.values.get(key).copied().unwrap_or(param(key).preset)
    }

    pub fn set(&mut self, key: &str, value: f32) {
        self.values.insert(key.into(), value);
    }

    pub fn preset(&self) -> Preset {
        Preset {
            on: self.on,
            values: PARAMS
                .iter()
                .map(|p| (p.key.to_string(), self.get(p.key)))
                .collect(),
            eq: self.eq,
        }
    }

    pub fn apply(&mut self, preset: &Preset) {
        self.on = preset.on;
        self.values = preset.values.clone();
        self.eq = preset.eq;
    }

    /// Whether a control belongs to the noise engine in use, or to another stage.
    pub fn uses(&self, p: &Param) -> bool {
        p.stage != NOISE || p.key.starts_with("df.") == self.deep_filter
    }

    /// Keeps the current mic's setup and brings back the new one's. A mic seen
    /// for the first time keeps the filters, but not a gain meant for another.
    pub fn switch_device(&mut self, device: &str) {
        if self.device == device {
            return;
        }
        if !self.device.is_empty() {
            let setup = MicSetup {
                input_gain: self.input_gain,
                output_gain: self.output_gain,
                channel: self.channel,
                sound: self.preset(),
            };
            self.mics.insert(std::mem::take(&mut self.device), setup);
        }
        self.device = device.into();
        match self.mics.remove(device) {
            Some(setup) => self.restore(setup),
            None => {
                self.input_gain = 0.0;
                self.channel = Channel::Mix;
            }
        }
    }

    fn restore(&mut self, setup: MicSetup) {
        self.input_gain = setup.input_gain;
        self.output_gain = setup.output_gain;
        self.channel = setup.channel;
        self.apply(&setup.sound);
    }

    /// The equalizer band behind a tone slider: the first one of that shape,
    /// or an unused one that can become it.
    pub fn tone_band(&self, kind: u8) -> Option<usize> {
        let find = |kind| self.eq.iter().position(|b| b.kind == kind);
        find(kind).or_else(|| self.eq.iter().rposition(|b| b.kind == 0))
    }

    /// Files can be edited or shared, so nothing out of range may reach a plugin.
    fn checked(mut self) -> Self {
        for setup in self.mics.values_mut() {
            let mut mic = Settings::default();
            mic.restore(setup.clone());
            let mic = mic.checked();
            *setup = MicSetup {
                input_gain: mic.input_gain,
                output_gain: mic.output_gain,
                channel: mic.channel,
                sound: mic.preset(),
            };
        }
        self.output_gain = self.output_gain.clamp(OUTPUT_GAIN.0, OUTPUT_GAIN.1);
        self.input_gain = self.input_gain.clamp(-INPUT_GAIN, INPUT_GAIN);
        self.zoom = self.zoom.clamp(ZOOM.0, ZOOM.1);
        self.values.retain(|key, value| {
            let Some(p) = PARAMS.iter().find(|p| p.key == key) else {
                return false;
            };
            if p.unit == Unit::Choice {
                return p.choices.iter().any(|c| c.1 == *value);
            }
            *value = value.clamp(p.min, p.max);
            true
        });
        for (b, preset) in self.eq.iter_mut().zip(PRESET_EQ) {
            if !BAND_KINDS.iter().any(|(_, kind)| *kind == b.kind) {
                *b = preset;
            }
            b.freq = b.freq.clamp(EQ_FREQ.0, EQ_FREQ.1);
            b.gain = b.gain.clamp(-EQ_GAIN, EQ_GAIN);
            b.q = b.q.clamp(EQ_Q.0, EQ_Q.1);
        }
        self
    }

    fn active(&self, stage: usize) -> bool {
        self.on[stage] && !self.bypass
    }

    pub fn ports(&self) -> BTreeMap<String, f32> {
        let mut ports: BTreeMap<String, f32> =
            FIXED.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        for p in PARAMS {
            let v = self.get(p.key);
            ports.insert(
                p.port.into(),
                if p.unit == Unit::Db { db_to_gain(v) } else { v },
            );
        }
        for (i, b) in self.eq.iter().enumerate() {
            ports.insert(format!("eq:ft_{i}"), b.kind as f32);
            ports.insert(format!("eq:f_{i}"), b.freq);
            ports.insert(format!("eq:g_{i}"), db_to_gain(b.gain));
            ports.insert(format!("eq:q_{i}"), b.q);
        }
        let gain = db_to_gain(self.input_gain);
        for (i, share) in self.channel.gains().into_iter().enumerate() {
            ports.insert(format!("mix:Gain {}", i + 1), gain * share);
        }
        // Muted at the end, so nothing still inside a filter gets out.
        let level = if self.muted {
            0.0
        } else {
            db_to_gain(self.output_gain)
        };
        ports.insert("out:Gain 1".into(), level);
        let enabled = |stage| if self.active(stage) { 1.0 } else { 0.0 };
        ports.insert("nr:Dry Mix".into(), 1.0 - enabled(NOISE));
        if !self.active(NOISE) {
            // DeepFilterNet has no bypass, but may be told to remove nothing.
            ports.insert(param("df.limit").port.into(), 0.0);
        }
        ports.insert("hp:enabled".into(), enabled(FILTER));
        ports.insert("gate:enabled".into(), enabled(GATE));
        ports.insert("comp:enabled".into(), enabled(COMPRESSOR));
        ports.insert("ds:bypass".into(), 1.0 - enabled(DEESSER));
        ports.insert("eq:enabled".into(), enabled(EQ));
        ports.insert("lim:enabled".into(), enabled(LIMITER));
        ports
    }

    /// Ports that differ from an earlier state.
    pub fn changed_ports(&self, old: &BTreeMap<String, f32>) -> BTreeMap<String, f32> {
        let mut ports = self.ports();
        ports.retain(|k, v| old.get(k) != Some(v));
        ports
    }

    pub fn load() -> Self {
        Self::load_from(&settings_path())
    }

    fn load_from(path: &Path) -> Self {
        let Ok(bytes) = fs::read(path) else {
            return Self::default();
        };
        match serde_json::from_slice::<Self>(&bytes) {
            Ok(settings) => settings.checked(),
            Err(e) => {
                // Kept aside, because the next save would overwrite it.
                let aside = path.with_extension("json.bad");
                eprintln!("{}: {e}, moved to {}", path.display(), aside.display());
                let _ = fs::rename(path, aside);
                Self::default()
            }
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        write_json(&settings_path(), self)
    }
}

pub fn config_home() -> PathBuf {
    env::var_os("XDG_CONFIG_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env::var_os("HOME").expect("HOME is set")).join(".config"))
}

fn settings_path() -> PathBuf {
    config_home().join("cardioid/settings.json")
}

/// An LV2 plugin and the names of its audio ports.
pub struct Node {
    name: &'static str,
    pub uri: &'static str,
    input: &'static str,
    output: &'static str,
}

const fn lsp(name: &'static str, uri: &'static str) -> Node {
    Node {
        name,
        uri,
        input: "in",
        output: "out",
    }
}

/// One plugin per stage after noise reduction, in stage order.
pub const LV2: [Node; 6] = [
    lsp("hp", "http://lsp-plug.in/plugins/lv2/filter_mono"),
    lsp("gate", "http://lsp-plug.in/plugins/lv2/gate_mono"),
    lsp("comp", "http://lsp-plug.in/plugins/lv2/compressor_mono"),
    Node {
        name: "ds",
        uri: "http://calf.sourceforge.net/plugins/Deesser",
        input: "in_l",
        output: "out_l",
    },
    lsp(
        "eq",
        "http://lsp-plug.in/plugins/lv2/para_equalizer_x8_mono",
    ),
    lsp("lim", "http://lsp-plug.in/plugins/lv2/limiter_mono"),
];

/// Config for `pipewire -c`, with only the installed plugins in the chain. The
/// capture side is pinned to one device: `dont-fallback` + `linger` make it wait
/// silently when the mic is gone, so it can never pick up another source or a
/// desktop monitor. A session manager that doesn't know those two (`pins` is
/// false) is told not to connect it at all, and `pw::link_mic` does that.
/// `passive` keeps the mic closed while no app is listening.
pub fn conf(s: &Settings, plugins: &Plugins, pins: bool) -> String {
    let ports = s.ports();
    let node = |name: &str, plugin: &str| {
        let prefix = format!("{name}:");
        let control: String = ports
            .iter()
            .filter_map(|(k, v)| k.strip_prefix(&prefix).map(|k| format!("\"{k}\" = {v} ")))
            .collect();
        format!("{{ name = {name} {plugin} control = {{ {control}}} }}\n")
    };
    let mut nodes = node("mix", "type = builtin label = mixer");
    let mut links = String::new();
    let mut last = "mix:Out".to_string();
    let mut connect = |name: &str, plugin: &str, input: &str, output: &str| {
        nodes += &node(name, plugin);
        links += &format!("{{ output = \"{last}\" input = \"{name}:{input}\" }}\n");
        last = format!("{name}:{output}");
    };
    if let Some(path) = plugins.noise(s.deep_filter) {
        let (name, label, input, output) = if s.deep_filter {
            ("df", "deep_filter_mono", "Audio In", "Audio Out")
        } else {
            ("nr", "noise_suppressor_mono", "Input", "Output")
        };
        let path = serde_json::to_string(&path.to_string_lossy()).expect("string serializes");
        let plugin = format!("type = ladspa plugin = {path} label = {label}");
        connect(name, &plugin, input, output);
    }
    for (n, _) in LV2.iter().zip(plugins.lv2).filter(|(_, found)| *found) {
        let plugin = format!("type = lv2 plugin = \"{}\"", n.uri);
        connect(n.name, &plugin, n.input, n.output);
    }
    connect("out", "type = builtin label = mixer", "In 1", "Out");
    let target = serde_json::to_string(&s.device).expect("string serializes");
    format!(
        r#"context.properties = {{ log.level = 2 }}
context.spa-libs = {{ audio.convert.* = audioconvert/libspa-audioconvert support.* = support/libspa-support }}
context.modules = [
{{ name = libpipewire-module-rt flags = [ ifexists nofail ] }}
{{ name = libpipewire-module-protocol-native }}
{{ name = libpipewire-module-client-node }}
{{ name = libpipewire-module-adapter }}
{{ name = libpipewire-module-filter-chain args = {{
  node.description = "Cardioid"
  media.name = "Cardioid"
  audio.rate = 48000
  filter.graph = {{
    nodes = [
{nodes}    ]
    links = [
{links}    ]
    inputs = [ "mix:In 1" "mix:In 2" ]
    outputs = [ "{last}" ]
  }}
  capture.props = {{
    node.name = "{CAPTURE}"
    node.passive = true
    audio.position = [ FL FR ]
    node.autoconnect = {pins}
    target.object = {target}
    node.dont-fallback = true
    node.linger = true
  }}
  playback.props = {{
    node.name = "{NODE}"
    media.class = Audio/Source
    audio.position = [ MONO ]
  }}
}} }}
]
"#
    )
}

fn biquad_db(b: &Band, f: f32) -> f32 {
    let a = 10f64.powf(b.gain as f64 / 40.0);
    let w0 = std::f64::consts::TAU * b.freq as f64 / SAMPLE_RATE as f64;
    let (sin, cos) = w0.sin_cos();
    let alpha = sin / (2.0 * b.q.max(0.1) as f64);
    let root = 2.0 * a.sqrt() * alpha;
    let (b0, b1, b2, a0, a1, a2) = match b.kind {
        BELL => (
            1.0 + alpha * a,
            -2.0 * cos,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cos,
            1.0 - alpha / a,
        ),
        LOW_SHELF => (
            a * ((a + 1.0) - (a - 1.0) * cos + root),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
            a * ((a + 1.0) - (a - 1.0) * cos - root),
            (a + 1.0) + (a - 1.0) * cos + root,
            -2.0 * ((a - 1.0) + (a + 1.0) * cos),
            (a + 1.0) + (a - 1.0) * cos - root,
        ),
        HIGH_SHELF => (
            a * ((a + 1.0) + (a - 1.0) * cos + root),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
            a * ((a + 1.0) + (a - 1.0) * cos - root),
            (a + 1.0) - (a - 1.0) * cos + root,
            2.0 * ((a - 1.0) - (a + 1.0) * cos),
            (a + 1.0) - (a - 1.0) * cos - root,
        ),
        _ => return 0.0,
    };
    let w = std::f64::consts::TAU * f as f64 / SAMPLE_RATE as f64;
    let (s1, c1) = w.sin_cos();
    let (s2, c2) = (2.0 * w).sin_cos();
    let mag =
        |x0: f64, x1: f64, x2: f64| (x0 + x1 * c1 + x2 * c2).powi(2) + (x1 * s1 + x2 * s2).powi(2);
    (10.0 * (mag(b0, b1, b2) / mag(a0, a1, a2)).log10()) as f32
}

/// Display approximation of the LSP filters (RBJ biquads).
pub fn eq_db(bands: &[Band], f: f32) -> f32 {
    bands.iter().map(|b| biquad_db(b, f)).sum()
}

/// Butterworth hi-pass magnitude. Slope index 0 is 12 dB/oct.
pub fn highpass_db(cutoff: f32, slope: f32, f: f32) -> f32 {
    let order = 2.0 * (slope + 1.0);
    -10.0 * (1.0 + (cutoff / f).powf(2.0 * order)).log10()
}

pub fn gate_out(input: f32, threshold: f32, reduction: f32) -> f32 {
    if input >= threshold {
        input
    } else {
        input + reduction
    }
}

/// Soft-knee downward compressor curve, makeup included.
pub fn compressor_out(input: f32, threshold: f32, ratio: f32, knee: f32, makeup: f32) -> f32 {
    let width = -knee * 2.0;
    let over = input - threshold;
    let reduced = if over <= -width / 2.0 {
        input
    } else if over >= width / 2.0 {
        threshold + over / ratio
    } else {
        input + (1.0 / ratio - 1.0) * (over + width / 2.0).powi(2) / (2.0 * width)
    };
    reduced + makeup
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, tol: f32) {
        assert!((a - b).abs() < tol, "{a} != {b}");
    }

    fn all_plugins() -> Plugins {
        Plugins {
            lv2: [true; 6],
            lv2_host: true,
            rnnoise: Some("/lib/rnnoise.so".into()),
            deep_filter: Some("/lib/df.so".into()),
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("cardioid-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_plugins_are_left_out_and_the_rest_stays_connected() {
        let mut plugins = all_plugins();
        plugins.rnnoise = None;
        plugins.lv2[DEESSER - 1] = false;
        plugins.lv2[LIMITER - 1] = false;
        let c = conf(&Settings::default(), &plugins, true);
        assert!(!c.contains("ladspa") && !c.contains("Deesser"));
        assert!(c.contains(r#"output = "mix:Out" input = "hp:in""#));
        assert!(c.contains(r#"output = "comp:out" input = "eq:in""#));
        assert!(c.contains(r#"output = "eq:out" input = "out:In 1""#));
        assert!(c.contains(r#"outputs = [ "out:Out" ]"#));

        plugins.lv2 = [false; 6];
        let c = conf(&Settings::default(), &plugins, true);
        assert!(c.contains(r#"output = "mix:Out" input = "out:In 1""#));
    }

    #[test]
    fn the_noise_engine_decides_the_plugin_and_its_controls() {
        let s = Settings {
            deep_filter: true,
            ..Default::default()
        };
        let c = conf(&s, &all_plugins(), true);
        assert!(c.contains("deep_filter_mono") && !c.contains("noise_suppressor_mono"));
        assert!(c.contains(r#"output = "df:Audio Out" input = "hp:in""#));
        let shown = |s: &Settings| PARAMS.iter().filter(|p| s.uses(p)).count();
        assert_eq!(shown(&s), PARAMS.len() - 3);
        assert_eq!(shown(&Settings::default()), PARAMS.len() - 2);
    }

    #[test]
    fn each_mic_keeps_its_own_setup() {
        let mut s = Settings {
            device: "desk".into(),
            input_gain: 7.0,
            channel: Channel::Second,
            ..Default::default()
        };
        s.values.insert("gate.threshold".into(), -40.0);
        let desk = s.clone();
        s.switch_device("headset");
        assert_eq!((s.input_gain, s.channel), (0.0, Channel::Mix));
        assert_eq!(s.get("gate.threshold"), -40.0);
        s.input_gain = 2.0;
        s.values.insert("gate.threshold".into(), -60.0);

        let json = serde_json::to_string(&s).unwrap();
        let mut s = serde_json::from_str::<Settings>(&json).unwrap().checked();
        s.switch_device("desk");
        assert_eq!((s.input_gain, s.channel), (7.0, Channel::Second));
        assert_eq!(s.preset(), desk.preset());
        s.switch_device("headset");
        assert_eq!((s.input_gain, s.get("gate.threshold")), (2.0, -60.0));
    }

    #[test]
    fn channels_mix_to_the_level_of_one_mic() {
        let gains = |channel| {
            let p = Settings {
                channel,
                ..Default::default()
            }
            .ports();
            (p["mix:Gain 1"], p["mix:Gain 2"])
        };
        assert_eq!(gains(Channel::Mix), (0.5, 0.5));
        assert_eq!(gains(Channel::First), (1.0, 0.0));
        assert_eq!(gains(Channel::Second), (0.0, 1.0));
    }

    #[test]
    fn tone_sliders_reuse_a_shelf_before_taking_a_free_band() {
        let mut s = Settings::default();
        assert_eq!(s.tone_band(LOW_SHELF), Some(7));
        s.eq[2].kind = LOW_SHELF;
        assert_eq!(s.tone_band(LOW_SHELF), Some(2));
        s.eq = [bell(1000.0, 1.0); 8];
        assert_eq!(s.tone_band(LOW_SHELF), None);
    }

    #[test]
    fn mute_wins_over_input_gain_and_bypass() {
        let s = Settings {
            muted: true,
            bypass: true,
            input_gain: 12.0,
            ..Default::default()
        };
        assert_eq!(s.ports()["out:Gain 1"], 0.0);
    }

    #[test]
    fn builtin_presets_are_in_range_and_keep_mic_choices() {
        for (name, preset) in builtin_presets() {
            let mut s = Settings {
                device: "mic".into(),
                input_gain: 7.0,
                ..Default::default()
            };
            s.apply(&preset);
            assert_eq!(s.clone().checked().preset(), preset, "{name}");
            assert_eq!((s.device.as_str(), s.input_gain), ("mic", 7.0));
        }
        assert_eq!(builtin_presets()[0].1, Settings::default().preset());
    }

    #[test]
    fn saved_presets_round_trip_and_reject_unsafe_names() {
        let dir = scratch("presets");
        let mut s = Settings::default();
        s.values.insert("comp.ratio".into(), 5.0);
        save_preset(&dir, "My voice 2.0", &s.preset()).unwrap();
        fs::write(dir.join("broken.json"), "{").unwrap();
        assert_eq!(
            saved_presets(&dir),
            vec![("My voice 2.0".to_string(), s.preset())]
        );
        fs::remove_dir_all(dir).unwrap();
        for bad in ["", "../x", ".hidden", "broadcast", "a\nb"] {
            assert!(!valid_preset_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn unreadable_settings_are_kept_aside() {
        let dir = scratch("settings");
        let path = dir.join("settings.json");
        fs::write(&path, "{ \"device\": ").unwrap();
        assert_eq!(Settings::load_from(&path), Settings::default());
        assert!(!path.exists());
        assert!(dir.join("settings.json.bad").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn out_of_range_values_are_corrected() {
        let s: Settings = serde_json::from_str(
            &r#"{"input_gain":900,"output_gain":30,"mics":{"m":{"input_gain":-99,"output_gain":0,
                "channel":"Mix","sound":{"on":[true,true,true,true,true,true,true],
                "values":{"comp.ratio":99},"eq":EQ}}},"zoom":0,"values":{"comp.ratio":1e30,"hp.slope":7,"nope":1}}"#
                .replace("EQ", &serde_json::to_string(&PRESET_EQ).unwrap()),
        )
        .unwrap();
        let s = s.checked();
        assert_eq!((s.input_gain, s.zoom), (INPUT_GAIN, ZOOM.0));
        assert_eq!(s.output_gain, OUTPUT_GAIN.1);
        assert_eq!(s.mics["m"].input_gain, -INPUT_GAIN);
        assert_eq!(s.mics["m"].sound.values["comp.ratio"], 20.0);
        assert_eq!(s.get("comp.ratio"), 20.0);
        assert_eq!(s.get("hp.slope"), 1.0);
        assert!(!s.values.contains_key("nope"));
    }

    #[test]
    fn preset_maps_to_plugin_units() {
        let p = Settings::default().ports();
        close(p["gate:gt"], 0.00316, 1e-4);
        close(p["gate:gr"], 0.01, 1e-4);
        close(p["comp:mk"], 1.778, 1e-3);
        close(p["comp:cr"], 3.2, 1e-6);
        close(p["lim:th"], 0.708, 1e-3);
        close(p["ds:threshold"], 0.0794, 1e-3);
        assert_eq!(p["hp:ft"], 1.0);
    }

    #[test]
    fn every_preset_is_within_its_range() {
        for p in PARAMS.iter().filter(|p| p.unit != Unit::Choice) {
            assert!(p.min <= p.preset && p.preset <= p.max, "{}", p.key);
        }
    }

    #[test]
    fn bypass_disables_every_stage_but_keeps_input_gain() {
        let s = Settings {
            bypass: true,
            input_gain: 6.0,
            ..Default::default()
        };
        let p = s.ports();
        for k in [
            "hp:enabled",
            "gate:enabled",
            "comp:enabled",
            "eq:enabled",
            "lim:enabled",
        ] {
            assert_eq!(p[k], 0.0, "{k}");
        }
        assert_eq!(p["ds:bypass"], 1.0);
        assert_eq!(p["nr:Dry Mix"], 1.0);
        assert_eq!(p["df:Attenuation Limit (dB)"], 0.0);
        close(p["mix:Gain 1"] + p["mix:Gain 2"], 1.995, 1e-3);
    }

    #[test]
    fn single_stage_toggle_only_touches_that_stage() {
        let mut s = Settings::default();
        s.on[DEESSER] = false;
        let p = s.ports();
        assert_eq!(p["ds:bypass"], 1.0);
        assert_eq!(p["gate:enabled"], 1.0);
        assert_eq!(p["nr:Dry Mix"], 0.0);
    }

    #[test]
    fn conf_pins_capture_to_the_mic_only() {
        let s = Settings {
            device: "alsa_input.a\"b".into(),
            ..Default::default()
        };
        let c = conf(&s, &all_plugins(), true);
        assert!(c.contains(r#"target.object = "alsa_input.a\"b""#));
        assert!(c.contains("node.dont-fallback = true"));
        assert!(c.contains("node.linger = true"));
        assert!(c.contains("node.passive = true"));
        assert!(c.contains("node.autoconnect = true"));
        assert!(conf(&s, &all_plugins(), false).contains("node.autoconnect = false"));
        assert!(!c.contains("stream.capture.sink"));
        assert!(c.contains(r#""VAD Threshold (%)" = 65"#));
    }

    #[test]
    fn saved_settings_without_new_fields_still_load() {
        let s: Settings = serde_json::from_str(r#"{"device":"mic"}"#).unwrap();
        assert_eq!(s.device, "mic");
        assert!(!s.simple && Settings::default().simple);
        assert_eq!(s.eq, PRESET_EQ);
        assert_eq!(s.get("comp.ratio"), 3.2);
    }

    #[test]
    fn eq_curve_hits_band_gain_at_center() {
        let bands = [bell(1000.0, 6.0)];
        close(eq_db(&bands, 1000.0), 6.0, 0.01);
        close(eq_db(&bands, 100.0), 0.0, 0.1);
        let shelf = [Band {
            kind: HIGH_SHELF,
            freq: 2000.0,
            gain: 6.0,
            q: 0.7,
        }];
        close(eq_db(&shelf, 18000.0), 6.0, 0.3);
        close(eq_db(&shelf, 100.0), 0.0, 0.1);
        close(eq_db(&[OFF_BAND], 1000.0), 0.0, 1e-6);
    }

    #[test]
    fn highpass_is_3db_down_at_cutoff() {
        close(highpass_db(90.0, 1.0, 90.0), -3.01, 0.02);
        assert!(highpass_db(90.0, 1.0, 45.0) < -20.0);
    }

    #[test]
    fn dynamics_curves() {
        assert_eq!(gate_out(-30.0, -50.0, -40.0), -30.0);
        assert_eq!(gate_out(-60.0, -50.0, -40.0), -100.0);
        close(compressor_out(-40.0, -20.0, 4.0, -3.0, 0.0), -40.0, 1e-4);
        close(compressor_out(0.0, -20.0, 4.0, -3.0, 0.0), -15.0, 1e-4);
        close(compressor_out(-40.0, -20.0, 4.0, -3.0, 5.0), -35.0, 1e-4);
    }
}

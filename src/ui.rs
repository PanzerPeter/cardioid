//! The window: a channel strip with the chain across the top and the selected
//! stage's controls below it.

use crate::chain::{
    self, Band, COMPRESSOR, Channel, DEESSER, EQ, FILTER, GATE, HIGH_SHELF, LIMITER, LOW_SHELF,
    NODE, NOISE, Param, Preset, Settings, Unit,
};
use crate::pw::{self, Block, Graph, Meter, Mic};
use crate::setup::{self, Outcome};
use crate::spectrum;
use crate::theme::{self, medium, pal};
use crate::{autostart, plugins};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    Ui, UiBuilder, Vec2, pos2, vec2,
};
use std::collections::VecDeque;
use std::io::BufRead;
use std::path::PathBuf;
use std::process::Child;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SHORT: [&str; 7] = [
    "Noise",
    "Filter",
    "Gate",
    "Compressor",
    "De-esser",
    "EQ",
    "Limiter",
];
const BLURBS: [&str; 7] = [
    "Removes fans, keyboards and room noise. Sound below the voice threshold is muted.",
    "Cuts rumble and desk thumps below the cutoff.",
    "Turns your mic down when you stop talking.",
    "Evens out loud and quiet speech, then brings the level back up.",
    "Softens harsh S and T sounds.",
    "Shapes the tone. Drag a point on the curve, scroll over it to change its width.",
    "Stops loud moments from clipping. This is the last stage before your apps.",
];
const DEEP_FILTER_BLURB: &str = "Removes noise with a larger neural network. Needs more processor time and memory than RNNoise.";

const METER_FLOOR: f32 = -60.0;
const LEVEL_STEP: Duration = Duration::from_millis(33);
const HISTORY: usize = 300;
const HISTORY_SECONDS: u32 = 10;
const METER_DECAY_DB: f32 = 1.5;
const SILENCE_STEPS: u32 = 60;
const TEST_SECONDS: f32 = 10.0;
const EQ_RANGE: f32 = chain::EQ_GAIN;
const SIZE: Vec2 = vec2(1000.0, 700.0);
const MIN_SIZE: Vec2 = vec2(900.0, 660.0);
const METER_RETRY: Duration = Duration::from_secs(1);

const DEEP_FILTER: &str = "the DeepFilterNet LADSPA plugin";

/// What to install when a stage's plugin is missing.
const PACKAGES: [&str; 7] = [
    "RNNoise (noise-suppression-for-voice)",
    LSP,
    LSP,
    LSP,
    "the Calf plugins",
    LSP,
    LSP,
];
const LSP: &str = "the LSP plugins in LV2 format";

pub fn run() -> eframe::Result {
    let zoom = Settings::load().zoom;
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/cardioid.png"))
        .expect("bundled icon is a valid PNG");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Cardioid")
            .with_app_id("cardioid")
            .with_icon(icon)
            .with_inner_size(SIZE * zoom)
            .with_min_inner_size(MIN_SIZE * zoom),
        ..Default::default()
    };
    eframe::run_native(
        "Cardioid",
        options,
        Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)))),
    )
}

/// Applies changes off the UI thread, newest first, and saves once idle.
fn engine(rx: Receiver<Settings>, mut applied: Settings) {
    let mut dirty = false;
    loop {
        match rx.recv_timeout(Duration::from_millis(400)) {
            Ok(mut latest) => {
                while let Ok(next) = rx.try_recv() {
                    latest = next;
                }
                let changes = latest.changed_ports(&applied.ports());
                if !changes.is_empty() {
                    pw::set_ports(&changes);
                }
                if latest.device != applied.device {
                    pw::set_device(&latest.device);
                }
                if latest.deep_filter != applied.deep_filter {
                    // The service reads the file, so it has to be there first.
                    if let Err(e) = latest.save() {
                        eprintln!("save settings: {e}");
                    }
                    let _ = pw::tell_service("restart");
                }
                applied = latest;
                dirty = true;
                std::thread::sleep(Duration::from_millis(30));
            }
            Err(RecvTimeoutError::Timeout) => {
                if dirty {
                    if let Err(e) = applied.save() {
                        eprintln!("save settings: {e}");
                    }
                    // Keeps the tray's checkmarks right.
                    let _ = pw::tell_service("saved");
                    dirty = false;
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Meter state, advanced by the clock. egui repaints on every mouse move, so
/// anything counted per frame would run faster while the pointer moves.
struct Levels {
    last: Instant,
    input: f32,
    output: f32,
    history: VecDeque<(f32, f32)>,
    silent_steps: u32,
    /// Linear input and output peaks since the last step.
    heard: (f32, f32),
}

impl Levels {
    fn new(now: Instant) -> Self {
        Self {
            last: now,
            input: METER_FLOOR,
            output: METER_FLOOR,
            history: VecDeque::with_capacity(HISTORY),
            silent_steps: 0,
            heard: (0.0, 0.0),
        }
    }

    fn hear(&mut self, input: &[Block], output: &[Block]) {
        let peak = |from: f32, blocks: &[Block]| blocks.iter().map(|b| b.peak).fold(from, f32::max);
        self.heard = (peak(self.heard.0, input), peak(self.heard.1, output));
    }

    fn advance(&mut self, now: Instant) {
        let steps = (now - self.last).as_millis() as u32 / LEVEL_STEP.as_millis() as u32;
        if steps == 0 {
            return;
        }
        self.last += LEVEL_STEP * steps;
        let (input, output) = std::mem::take(&mut self.heard);
        self.silent_steps = if input == 0.0 {
            self.silent_steps + steps
        } else {
            0
        };
        let to_db = |peak: f32| (20.0 * peak.max(1e-6).log10()).max(METER_FLOOR);
        let (mut input, mut output) = (to_db(input), to_db(output));
        for _ in 0..steps.min(HISTORY as u32) {
            self.input = input.max(self.input - METER_DECAY_DB);
            self.output = output.max(self.output - METER_DECAY_DB);
            (input, output) = (METER_FLOOR, METER_FLOOR);
            if self.history.len() == HISTORY {
                self.history.pop_front();
            }
            self.history.push_back((self.input, self.output));
        }
    }

    fn mic_is_silent(&self) -> bool {
        self.silent_steps >= SILENCE_STEPS
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Take {
    Filtered,
    Original,
}

impl Take {
    fn path(self) -> PathBuf {
        pw::runtime_dir().join(match self {
            Take::Filtered => "test-filtered.wav",
            Take::Original => "test-original.wav",
        })
    }
}

enum TestState {
    Idle,
    Recording {
        filtered: Child,
        original: Child,
        started: Instant,
    },
    Playing {
        child: Child,
        take: Take,
        started: Instant,
    },
}

/// Records the mic before and after the filters at the same time, so the two
/// takes are the same words and can be compared.
struct TestRecorder {
    state: TestState,
    length: Option<f32>,
    error: Option<&'static str>,
}

impl TestRecorder {
    fn record(&mut self, device: &str, channel: Channel) {
        self.stop_playback();
        self.length = None;
        self.error = None;
        let started = pw::record(NODE, Channel::Mix, &Take::Filtered.path()).and_then(|filtered| {
            match pw::record(device, channel, &Take::Original.path()) {
                Ok(original) => Ok((filtered, original)),
                Err(e) => {
                    pw::stop_recording(filtered);
                    Err(e)
                }
            }
        });
        match started {
            Ok((filtered, original)) => {
                self.state = TestState::Recording {
                    filtered,
                    original,
                    started: Instant::now(),
                };
            }
            Err(_) => self.error = Some("Recording needs pw-record. Install the PipeWire tools."),
        }
    }

    fn finish_recording(&mut self) {
        if let TestState::Recording {
            filtered,
            original,
            started,
        } = std::mem::replace(&mut self.state, TestState::Idle)
        {
            pw::stop_recording(filtered);
            pw::stop_recording(original);
            let wrote = |take: Take| std::fs::metadata(take.path()).is_ok_and(|m| m.len() > 4096);
            if wrote(Take::Filtered) && wrote(Take::Original) {
                self.length = Some(started.elapsed().as_secs_f32());
            } else {
                self.error = Some("Nothing was recorded. Check that the microphone is connected.");
            }
        }
    }

    fn play(&mut self, take: Take) {
        self.stop_playback();
        match pw::play(&take.path()) {
            Ok(child) => {
                self.state = TestState::Playing {
                    child,
                    take,
                    started: Instant::now(),
                }
            }
            Err(_) => self.error = Some("Playback needs pw-play. Install the PipeWire tools."),
        }
    }

    fn stop_playback(&mut self) {
        if let TestState::Playing { child, .. } = &mut self.state {
            let _ = child.kill();
            let _ = child.wait();
            self.state = TestState::Idle;
        }
    }

    fn advance(&mut self) {
        match &mut self.state {
            TestState::Recording { started, .. } => {
                if started.elapsed().as_secs_f32() >= TEST_SECONDS {
                    self.finish_recording();
                }
            }
            TestState::Playing { child, .. } => {
                if !matches!(child.try_wait(), Ok(None)) {
                    self.state = TestState::Idle;
                }
            }
            TestState::Idle => {}
        }
    }
}

/// The guided setup. Time is counted in sound received, so a window that isn't
/// drawn for a moment doesn't cut it short.
enum SetupStep {
    Quiet(Vec<Block>),
    Talk(Vec<Block>, Vec<Block>),
    Done(Result<Option<&'static str>, &'static str>),
}

impl SetupStep {
    fn hear(&mut self, blocks: &[Block], settings: &Settings) -> Option<Settings> {
        let full = |heard: &[Block], seconds: f32| {
            heard.len() as f32 >= seconds * setup::BLOCKS_PER_SECOND
        };
        match self {
            SetupStep::Quiet(quiet) => {
                quiet.extend(blocks);
                if full(quiet, setup::QUIET_SECONDS) {
                    *self = SetupStep::Talk(std::mem::take(quiet), Vec::new());
                }
            }
            SetupStep::Talk(quiet, talk) => {
                talk.extend(blocks);
                if full(talk, setup::TALK_SECONDS) {
                    match setup::analyse(settings, quiet, talk) {
                        Ok(Outcome { settings, advice }) => {
                            *self = SetupStep::Done(Ok(advice));
                            return Some(settings);
                        }
                        Err(problem) => *self = SetupStep::Done(Err(problem)),
                    }
                }
            }
            SetupStep::Done(_) => {}
        }
        None
    }
}

struct App {
    settings: Settings,
    sent: Settings,
    tx: Sender<Settings>,
    graph: Arc<Mutex<Option<Graph>>>,
    selected: usize,
    band: usize,
    input: Option<Meter>,
    output: Option<Meter>,
    metered: (String, Channel),
    levels: Levels,
    spectrum: [f32; spectrum::BINS],
    setup: Option<SetupStep>,
    /// Plays the filtered mic back while "Hear myself" is on.
    monitor: Option<Child>,
    test: TestRecorder,
    mic_ready: bool,
    /// (settings before a preset, settings with the preset)
    undo: Option<(Settings, Settings)>,
    builtin: Vec<(String, Preset)>,
    saved: Vec<(String, Preset)>,
    new_preset: String,
    plugins: plugins::Plugins,
    autostart: bool,
    meter_retry: Instant,
    /// Changes the service made: "muted true", "bypass false".
    changes: Receiver<String>,
    /// A failed action, shown in the status line until the next click.
    problem: Option<String>,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        let settings = Settings::load();
        theme::load_fonts(ctx);
        theme::apply(ctx, settings.light);
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        ctx.set_zoom_factor(settings.zoom);
        let (tx, rx) = mpsc::channel();
        let applied = settings.clone();
        std::thread::spawn(move || engine(rx, applied));

        let graph = Arc::new(Mutex::new(None));
        let shared = graph.clone();
        std::thread::spawn(move || {
            loop {
                *shared.lock().expect("graph lock") = Some(pw::graph_with_error());
                std::thread::sleep(Duration::from_secs(2));
            }
        });

        let raise = ctx.clone();
        let (changes_tx, changes) = mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                match line.as_str() {
                    "show" => {
                        raise.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        raise.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    "close" => raise.send_viewport_cmd(egui::ViewportCommand::Close),
                    _ => drop(changes_tx.send(line)),
                }
                raise.request_repaint();
            }
        });

        Self {
            sent: settings.clone(),
            settings,
            tx,
            graph,
            selected: EQ,
            band: 0,
            input: None,
            output: None,
            metered: (String::new(), Channel::Mix),
            levels: Levels::new(Instant::now()),
            spectrum: [spectrum::FLOOR_DB; spectrum::BINS],
            setup: None,
            monitor: None,
            test: TestRecorder {
                state: TestState::Idle,
                length: None,
                error: None,
            },
            mic_ready: false,
            undo: None,
            builtin: chain::builtin_presets(),
            saved: chain::saved_presets(&chain::presets_dir()),
            new_preset: String::new(),
            plugins: plugins::detect(),
            autostart: autostart::enabled(),
            meter_retry: Instant::now(),
            changes,
            problem: None,
        }
    }

    fn update_meters(&mut self) {
        let metered = (self.settings.device.clone(), self.settings.channel);
        if self.metered != metered {
            self.input = None;
            self.metered = metered;
            self.meter_retry = Instant::now();
        }
        // A mic that is gone must not be measured: WirePlumber 0.4 would hand
        // us another one.
        let connected = self.mic().is_some();
        if !connected {
            self.input = None;
        }
        // Not on every frame: while PipeWire is down each try fails at once.
        if Instant::now() >= self.meter_retry {
            self.meter_retry = Instant::now() + METER_RETRY;
            if connected {
                restart_if_dead(&mut self.input, &self.metered.0, self.metered.1);
            }
            restart_if_dead(&mut self.output, NODE, Channel::Mix);
        }
        let take = |meter: &Option<Meter>| meter.as_ref().map(Meter::take).unwrap_or_default();
        let (input, output) = (take(&self.input), take(&self.output));
        if let Some(step) = &mut self.setup
            && let Some(tuned) = step.hear(&input, &self.settings)
        {
            let before = std::mem::replace(&mut self.settings, tuned);
            self.undo = Some((before, self.settings.clone()));
        }
        self.levels.hear(&input, &output);
        self.levels.advance(Instant::now());
    }

    fn mic(&self) -> Option<Mic> {
        let graph = self.graph.lock().expect("graph lock");
        let mics = &graph.as_ref()?.mics;
        mics.iter()
            .find(|m| m.name == self.settings.device)
            .cloned()
    }

    fn take_changes(&mut self) {
        while let Ok(change) = self.changes.try_recv() {
            match change.as_str() {
                "muted true" => self.settings.muted = true,
                "muted false" => self.settings.muted = false,
                "bypass true" => self.settings.bypass = true,
                "bypass false" => self.settings.bypass = false,
                other => {
                    let name = other.strip_prefix("preset ").unwrap_or_default();
                    self.saved = chain::saved_presets(&chain::presets_dir());
                    let mut all = self.builtin.iter().chain(&self.saved);
                    if let Some((_, preset)) = all.find(|(n, _)| n.eq_ignore_ascii_case(name)) {
                        self.settings.apply(preset);
                    }
                }
            }
        }
    }

    fn header(&mut self, ui: &mut Ui) {
        let graph = self.graph.lock().expect("graph lock").clone();
        let mics = graph.as_ref().map(|g| g.mics.clone()).unwrap_or_default();
        let current = mics.iter().find(|mic| mic.name == self.settings.device);
        let shown = match current {
            Some(mic) => mic.label.as_str(),
            None if graph.is_none() => "Looking for microphones",
            None if self.settings.device.is_empty() => "Choose a microphone",
            None => "Not connected",
        };
        row(ui, |ui| {
            let label = ui.label(RichText::new("Microphone").color(pal().muted));
            let mut device = self.settings.device.clone();
            egui::ComboBox::from_id_salt("mic")
                .width(280.0)
                .truncate()
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    for mic in &mics {
                        ui.selectable_value(&mut device, mic.name.clone(), &mic.label);
                    }
                    if mics.is_empty() {
                        ui.label(RichText::new("No microphone found").color(pal().muted));
                    }
                })
                .response
                .labelled_by(label.id);
            if device != self.settings.device {
                self.settings.switch_device(&device);
                self.setup = None;
            }
            if current.is_some_and(|mic| mic.channels > 1) {
                ui.add_space(6.0);
                let inputs = [
                    ("Mix", Channel::Mix),
                    ("Left / 1", Channel::First),
                    ("Right / 2", Channel::Second),
                ];
                if segmented(ui, pal().caps[GATE], &inputs, &mut self.settings.channel) {
                    self.setup = None;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.settings_menu(ui, graph.as_ref());
                switch(ui, "Bypass all", pal().warn, &mut self.settings.bypass);
                switch(ui, "Mute", pal().meter_clip, &mut self.settings.muted);
            });
        });
        row(ui, |ui| {
            let gains = [
                ("Input gain", -chain::INPUT_GAIN, chain::INPUT_GAIN, 0.0),
                (
                    "Output level",
                    chain::OUTPUT_GAIN.0,
                    chain::OUTPUT_GAIN.1,
                    -1.0,
                ),
            ];
            let s = &mut self.settings;
            for ((name, min, max, normal), value) in gains
                .into_iter()
                .zip([&mut s.input_gain, &mut s.output_gain])
            {
                let label = ui.label(RichText::new(name).color(pal().muted));
                let slider = egui::Slider::new(value, min..=max)
                    .suffix(" dB")
                    .fixed_decimals(1);
                if ui.add(slider).labelled_by(label.id).double_clicked() {
                    *value = normal;
                }
                ui.add_space(12.0);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.preset_controls(ui);
            });
        });

        let running = graph.as_ref().is_none_or(|g| g.capture_id.is_some());
        let connected = graph.is_none() || current.is_some();
        self.mic_ready = running && connected;
        let (message, color) = self.status(graph.as_ref(), running, connected);
        row(ui, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let views = [("Simple", true), ("Advanced", false)];
                segmented(ui, pal().caps[GATE], &views, &mut self.settings.simple);
                let ready = self.mic_ready && current.is_some() && self.setup.is_none();
                let button = ui
                    .add_enabled(ready, egui::Button::new("Set up my mic"))
                    .on_hover_text("Listens to your room and your voice, then sets the levels.");
                if button.clicked() {
                    self.setup = Some(SetupStep::Quiet(Vec::new()));
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(message).color(color)).truncate());
                });
            });
        });
    }

    fn installed(&self) -> [bool; 7] {
        self.plugins.stages(self.settings.deep_filter)
    }

    /// The most important thing to know right now, and its colour.
    fn status(&self, graph: Option<&Graph>, running: bool, connected: bool) -> (String, Color32) {
        let installed = self.installed();
        let missing: Vec<&str> = (0..7)
            .filter(|i| !installed[*i])
            .map(|i| SHORT[i])
            .collect();
        let problem = if let Some(problem) = &self.problem {
            problem.clone()
        } else if !running {
            match graph.and_then(|g| g.error.as_ref()) {
                Some(error) => format!("The filters can't start: {error}"),
                None => "The filters aren't running yet.".into(),
            }
        } else if self.settings.device.is_empty() {
            "Choose your microphone to start.".into()
        } else if !connected {
            "This microphone isn't connected. Cardioid stays silent until it's back.".into()
        } else if self.settings.muted {
            "Muted. Apps hear silence.".into()
        } else if self.levels.mic_is_silent() {
            "This microphone is sending pure silence. Check its mute switch and gain.".into()
        } else if self.settings.bypass {
            "All filters are bypassed. Apps hear your raw microphone.".into()
        } else if !missing.is_empty() {
            let missing = missing.join(", ");
            format!("Not installed: {missing}. Select a stage under Advanced for details.")
        } else {
            let hint = if graph.is_some_and(|g| g.default_source == NODE) {
                "Cardioid is the default microphone. Apps use it unless told otherwise."
            } else {
                "Pick Cardioid as the input in OBS, Discord or any other app."
            };
            return (hint.into(), pal().muted);
        };
        (problem, pal().warn)
    }

    /// Laid out right to left.
    fn preset_controls(&mut self, ui: &mut Ui) {
        let sound = self.settings.preset();
        let all = || self.builtin.iter().chain(&self.saved);
        let current = all()
            .find(|(_, preset)| *preset == sound)
            .map(|(name, _)| name.clone());
        let is_saved = self.saved.iter().any(|(n, _)| Some(n) == current.as_ref());

        match &current {
            None => self.save_menu(ui, &sound),
            Some(name) if is_saved => {
                let delete = ui
                    .button("Delete")
                    .on_hover_text("Deletes the saved preset. The sound stays as it is.");
                if delete.clicked() {
                    let file = chain::presets_dir().join(format!("{name}.json"));
                    self.problem = std::fs::remove_file(file)
                        .err()
                        .map(|e| format!("Couldn't delete the preset: {e}"));
                    self.saved = chain::saved_presets(&chain::presets_dir());
                }
            }
            Some(_) => {}
        }
        if let Some((before, after)) = self.undo.take()
            && after == self.settings
        {
            if ui.button("Undo").clicked() {
                self.settings = before;
            } else {
                self.undo = Some((before, after));
            }
        }

        let mut chosen = None;
        let combo = egui::ComboBox::from_id_salt("preset")
            .width(150.0)
            .truncate()
            .selected_text(current.as_deref().unwrap_or("Custom"))
            .show_ui(ui, |ui| {
                for (i, (name, preset)) in self.builtin.iter().chain(&self.saved).enumerate() {
                    if i == self.builtin.len() {
                        ui.separator();
                    }
                    let selected = current.as_ref() == Some(name);
                    if ui.selectable_label(selected, name).clicked() && !selected {
                        chosen = Some(preset.clone());
                    }
                }
            });
        let label = ui.label(RichText::new("Preset").color(pal().muted));
        combo.response.labelled_by(label.id);
        if let Some(preset) = chosen {
            let before = self.settings.clone();
            self.settings.apply(&preset);
            self.undo = Some((before, self.settings.clone()));
        }
    }

    fn save_menu(&mut self, ui: &mut Ui, sound: &Preset) {
        let button = ui.button("Save as");
        egui::Popup::menu(&button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(230.0);
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.new_preset)
                        .hint_text("Preset name")
                        .desired_width(f32::INFINITY),
                );
                if button.clicked() {
                    edit.request_focus();
                }
                let name = self.new_preset.trim().to_string();
                let valid = chain::valid_preset_name(&name);
                if !name.is_empty() && !valid {
                    let hint = "This name is taken or can't be used as a file name.";
                    ui.label(RichText::new(hint).color(pal().warn));
                }
                let exists = self.saved.iter().any(|(n, _)| *n == name);
                let action = if exists { "Replace" } else { "Save" };
                let clicked = ui.add_enabled(valid, egui::Button::new(action)).clicked();
                let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if clicked || (entered && valid) {
                    let dir = chain::presets_dir();
                    self.problem = chain::save_preset(&dir, &name, sound)
                        .err()
                        .map(|e| format!("Couldn't save the preset: {e}"));
                    self.saved = chain::saved_presets(&dir);
                    self.new_preset.clear();
                    ui.close();
                }
            });
    }

    fn settings_menu(&mut self, ui: &mut Ui, graph: Option<&Graph>) {
        let button = ui.button("Settings");
        egui::Popup::menu(&button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(270.0);
                let cap = pal().caps[GATE];
                row(ui, |ui| {
                    ui.label(RichText::new("Theme").color(pal().muted));
                    let themes = [("Dark", false), ("Light", true)];
                    if segmented(ui, cap, &themes, &mut self.settings.light) {
                        theme::apply(ui.ctx(), self.settings.light);
                    }
                });
                row(ui, |ui| {
                    ui.label(RichText::new("Size").color(pal().muted));
                    let sizes = [("90%", 0.9), ("100%", 1.0), ("125%", 1.25), ("150%", 1.5)];
                    if segmented(ui, cap, &sizes, &mut self.settings.zoom) {
                        // These commands still run at the old zoom.
                        let scale = self.settings.zoom / ui.ctx().zoom_factor();
                        for command in [
                            egui::ViewportCommand::MinInnerSize(MIN_SIZE * scale),
                            egui::ViewportCommand::InnerSize(SIZE * scale),
                        ] {
                            ui.ctx().send_viewport_cmd(command);
                        }
                        ui.ctx().set_zoom_factor(self.settings.zoom);
                    }
                });
                let mut login = self.autostart;
                if ui.checkbox(&mut login, "Start at login").changed() {
                    self.problem = autostart::set(login)
                        .err()
                        .map(|e| format!("Couldn't change the login entry: {e}"));
                    self.autostart = autostart::enabled();
                }
                let was = graph.is_some_and(|g| g.default_source == NODE);
                let mut default = was;
                let usable = graph.is_some() && (!was || !self.settings.device.is_empty());
                let toggle = egui::Checkbox::new(&mut default, "Use as default microphone");
                let hint = "Apps that follow the system default use Cardioid. Turning it off goes back to your mic.";
                if ui.add_enabled(usable, toggle).on_hover_text(hint).changed() {
                    let source = if default { NODE } else { &self.settings.device };
                    match pw::set_default_source(source) {
                        // Shown at once, the next look at PipeWire is 2 s away.
                        Ok(()) => {
                            if let Some(g) = self.graph.lock().expect("graph lock").as_mut() {
                                g.default_source = source.into();
                            }
                        }
                        Err(e) => {
                            self.problem =
                                Some(format!("Couldn't change the default microphone: {e}"));
                        }
                    }
                }
                ui.separator();
                row(ui, |ui| {
                    let version = concat!("Cardioid ", env!("CARGO_PKG_VERSION"));
                    ui.label(RichText::new(version).color(pal().muted));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let quit = ui
                            .add(egui::Button::new("Quit").fill(pal().raised))
                            .on_hover_text("Stops the filters. Apps lose the Cardioid input.");
                        if quit.clicked() && pw::tell_service("quit").is_err() {
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                });
            });
    }

    fn strip(&mut self, ui: &mut Ui) {
        const HEIGHT: f32 = 112.0;
        const METER_W: f32 = 58.0;
        const GAP: f32 = 16.0;
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::hover());
        let painter = ui.painter().clone();
        let left = Rect::from_min_size(rect.min, vec2(METER_W, HEIGHT));
        let right = Rect::from_min_size(
            pos2(rect.max.x - METER_W, rect.min.y),
            vec2(METER_W, HEIGHT),
        );
        let (input_db, output_db) = (self.levels.input, self.levels.output);
        draw_meter(&painter, left, "In", input_db);
        draw_meter(&painter, right, "Out", output_db);

        let start = left.max.x + GAP;
        let width = (right.min.x - GAP - start - GAP * 6.0) / 7.0;

        // Each piece of wire lights up in its upstream stage's colour, at the
        // level heard at that point in the chain.
        let y = rect.center().y;
        for gap in 0..8 {
            let x = start - GAP + gap as f32 * (width + GAP);
            let db = input_db + (output_db - input_db) * gap as f32 / 7.0;
            let signal = ((db - METER_FLOOR) / -METER_FLOOR).clamp(0.0, 1.0);
            let wire = pal().line.lerp_to_gamma(pal().caps[gap.max(1) - 1], signal);
            painter.line_segment([pos2(x, y), pos2(x + GAP, y)], Stroke::new(2.0, wire));
        }

        for i in 0..7 {
            let x = start + i as f32 * (width + GAP);
            let tile = Rect::from_min_size(pos2(x, rect.min.y), vec2(width, HEIGHT));
            self.stage_tile(ui, tile, i);
        }
    }

    fn stage_tile(&mut self, ui: &mut Ui, tile: Rect, i: usize) {
        let cap = pal().caps[i];
        let id = ui.scope_id().with(("stage", i));
        let response = ui.interact(tile, id, Sense::click());
        if response.clicked() {
            self.selected = i;
        }
        let power = Rect::from_center_size(
            pos2(tile.max.x - 18.0, tile.min.y + 24.0),
            Vec2::splat(24.0),
        );
        let toggle = ui.interact(power, id.with("power"), Sense::click());
        let installed = self.installed()[i];
        if toggle.clicked() && installed {
            self.settings.on[i] = !self.settings.on[i];
        }
        let live = installed && self.settings.on[i] && !self.settings.bypass;
        let selected = self.selected == i;

        let painter = ui.painter();
        let fill = if selected {
            pal().raised
        } else if response.hovered() {
            pal().hover
        } else {
            pal().panel
        };
        let radius = CornerRadius::same(8);
        painter.rect_filled(tile, radius, fill);
        let border = if selected { cap } else { pal().line };
        painter.rect_stroke(
            tile,
            radius,
            Stroke::new(if selected { 2.0 } else { 1.0 }, border),
            StrokeKind::Inside,
        );
        let cap_rect = Rect::from_min_size(tile.min + vec2(12.0, 14.0), vec2(22.0, 5.0));
        painter.rect_filled(
            cap_rect,
            CornerRadius::same(2),
            if live { cap } else { pal().line },
        );

        let text = if live { pal().text } else { pal().muted };
        painter.text(
            tile.min + vec2(12.0, 40.0),
            Align2::LEFT_TOP,
            SHORT[i],
            medium(14.5),
            text,
        );
        let summary = if !installed {
            "Not installed".into()
        } else if live {
            self.summary(i)
        } else {
            "Off".into()
        };
        painter.text(
            tile.min + vec2(12.0, 62.0),
            Align2::LEFT_TOP,
            summary,
            FontId::proportional(13.5),
            pal().muted,
        );

        let center = power.center();
        let ring = if toggle.hovered() {
            pal().text
        } else if live {
            cap
        } else {
            pal().muted
        };
        if installed {
            power_icon(painter, center, ring);
        }
        let on = self.settings.on[i];
        toggle.widget_info(|| {
            let label = format!("{} on", chain::STAGES[i]);
            egui::WidgetInfo::selected(egui::Role::CheckBox, installed, on, label)
        });
        toggle.clone().on_hover_text(if !installed {
            "Not installed"
        } else if on {
            "Turn off"
        } else {
            "Turn on"
        });
        if toggle.has_focus() || response.has_focus() {
            ui.painter().rect_stroke(
                tile.expand(2.0),
                radius,
                Stroke::new(1.5, pal().text),
                StrokeKind::Outside,
            );
        }
        let label = format!("{}, {}", chain::STAGES[i], if live { "on" } else { "off" });
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    }

    fn summary(&self, stage: usize) -> String {
        let s = &self.settings;
        match stage {
            NOISE if s.deep_filter => "DeepFilterNet".into(),
            NOISE => format_value(Unit::Percent, s.get("nr.vad")),
            FILTER => format_value(Unit::Hz, s.get("hp.freq")),
            GATE => format_value(Unit::Db, s.get("gate.threshold")),
            COMPRESSOR => format_value(Unit::Ratio, s.get("comp.ratio")),
            DEESSER => format_value(Unit::Hz, s.get("ds.peak")),
            EQ => match s.eq.iter().filter(|b| b.kind != 0).count() {
                1 => "1 band".into(),
                n => format!("{n} bands"),
            },
            _ => format_value(Unit::Db, s.get("lim.threshold")),
        }
    }

    fn controls(&mut self, ui: &mut Ui) {
        let stage = self.selected;
        ui.label(RichText::new(chain::STAGES[stage]).font(medium(20.0)));
        let deep_filter = stage == NOISE && self.settings.deep_filter;
        ui.label(
            RichText::new(if deep_filter {
                DEEP_FILTER_BLURB
            } else {
                BLURBS[stage]
            })
            .color(pal().muted),
        );
        if stage == NOISE {
            self.engine_choice(ui);
        }
        if !self.installed()[stage] {
            let package = if deep_filter {
                DEEP_FILTER
            } else {
                PACKAGES[stage]
            };
            let hint = if stage != NOISE && !self.plugins.lv2_host {
                "This stage is skipped because PipeWire here can't run LV2 plugins. The README lists the package that adds it. Ubuntu 24.04 and Linux Mint 22 don't have one.".to_string()
            } else {
                format!(
                    "This stage is skipped because its plugin isn't installed. Install {package}, then quit and reopen Cardioid."
                )
            };
            ui.label(RichText::new(hint).color(pal().warn));
            return;
        }
        ui.add_space(6.0);
        if stage == EQ {
            self.eq_controls(ui);
            return;
        }
        let knobs: Vec<&Param> = chain::PARAMS
            .iter()
            .filter(|p| p.stage == stage && p.unit != Unit::Choice && self.settings.uses(p))
            .collect();
        for row_of_knobs in knobs.chunks(4) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for p in row_of_knobs {
                    let mut value = self.settings.get(p.key);
                    let usable = matters(&self.settings, p.key);
                    let spec = Spec::of(p);
                    let changed = ui.add_enabled_ui(usable, |ui| {
                        knob(ui, pal().caps[stage], p.label, spec, &mut value)
                    });
                    if changed.inner {
                        self.settings.set(p.key, value);
                    }
                }
            });
        }
        for p in chain::PARAMS
            .iter()
            .filter(|p| p.stage == stage && p.unit == Unit::Choice)
        {
            ui.add_space(4.0);
            row(ui, |ui| {
                ui.label(RichText::new(p.label).color(pal().muted));
                let mut current = self.settings.get(p.key);
                if segmented(ui, pal().caps[stage], p.choices, &mut current) {
                    self.settings.set(p.key, current);
                }
            });
        }
    }

    fn engine_choice(&mut self, ui: &mut Ui) {
        row(ui, |ui| {
            ui.label(RichText::new("Engine").color(pal().muted));
            // Without the plugin there is nothing to switch to, only back.
            let usable = self.plugins.deep_filter.is_some() || self.settings.deep_filter;
            let engines = [("RNNoise", false), ("DeepFilterNet", true)];
            let choice = ui.add_enabled_ui(usable, |ui| {
                segmented(
                    ui,
                    pal().caps[NOISE],
                    &engines,
                    &mut self.settings.deep_filter,
                );
            });
            choice.response.on_hover_text(if usable {
                "Switching restarts the filters, so apps lose Cardioid for a moment."
            } else {
                "DeepFilterNet isn't installed. The README says where to get it."
            });
        });
    }

    /// Four sliders, each tied to one control of the full view.
    fn simple_controls(&mut self, ui: &mut Ui) {
        let installed = self.installed();
        let deep_filter = self.settings.deep_filter;
        let noise = if deep_filter { "df.limit" } else { "nr.vad" };
        let tone = |kind| move |s: &Settings| s.tone_band(kind).map(|i| s.eq[i].gain);
        let set_tone = |kind, freq| {
            move |s: &mut Settings, gain: f32| {
                let Some(i) = s.tone_band(kind) else { return };
                if s.eq[i].kind == kind {
                    s.eq[i].gain = gain;
                } else {
                    s.eq[i] = Band {
                        kind,
                        freq,
                        gain,
                        q: 0.7,
                    };
                }
            }
        };
        let s = &mut self.settings;
        let limits = |key| (chain::param(key).min, chain::param(key).max);
        let eq = (-EQ_RANGE, EQ_RANGE);
        macro_slider(
            ui,
            s,
            (NOISE, installed[NOISE]),
            ("Noise removal", "Fans, keyboards and room noise"),
            limits(noise),
            |s| Some(s.get(noise)),
            |s, v| s.set(noise, v),
        );
        macro_slider(
            ui,
            s,
            (EQ, installed[EQ]),
            ("Warmth", "More or less low end"),
            eq,
            tone(LOW_SHELF),
            set_tone(LOW_SHELF, 160.0),
        );
        macro_slider(
            ui,
            s,
            (EQ, installed[EQ]),
            ("Clarity", "More or less brightness"),
            eq,
            tone(HIGH_SHELF),
            set_tone(HIGH_SHELF, 5000.0),
        );
        macro_slider(
            ui,
            s,
            (COMPRESSOR, installed[COMPRESSOR]),
            ("Loudness", "How loud apps hear you"),
            limits("comp.makeup"),
            |s| Some(s.get("comp.makeup")),
            |s, v| s.set("comp.makeup", v),
        );
    }

    fn setup_panel(&mut self, ui: &mut Ui) {
        let Some(step) = &self.setup else { return };
        let (title, text, progress) = match step {
            SetupStep::Quiet(heard) => (
                "Stay quiet",
                "Cardioid is listening to your room. Leave fans and anything else that usually runs switched on.".to_string(),
                Some(heard.len() as f32 / setup::BLOCKS_PER_SECOND / setup::QUIET_SECONDS),
            ),
            SetupStep::Talk(_, heard) => (
                "Now talk",
                "Speak the way you do in a call or a stream, from your usual distance. Anything will do, like what you did today.".to_string(),
                Some(heard.len() as f32 / setup::BLOCKS_PER_SECOND / setup::TALK_SECONDS),
            ),
            SetupStep::Done(Ok(advice)) => {
                let s = &self.settings;
                let text = format!(
                    "Input gain is {} and the gate opens at {}. Record a test below to hear the result. Undo brings back what you had.",
                    format_value(Unit::Db, s.input_gain),
                    format_value(Unit::Db, s.get("gate.threshold")),
                );
                ("Your mic is set up", advice.map_or(text.clone(), |a| format!("{text}\n\n{a}")), None)
            }
            SetupStep::Done(Err(problem)) => ("Nothing was changed", problem.to_string(), None),
        };
        let failed = matches!(step, SetupStep::Done(Err(_)));
        ui.label(RichText::new(title).font(medium(20.0)));
        ui.label(RichText::new(text).color(pal().muted));
        ui.add_space(10.0);
        if let Some(progress) = progress {
            ui.add(egui::ProgressBar::new(progress).fill(pal().caps[GATE]));
            ui.add_space(10.0);
        }
        ui.horizontal(|ui| {
            if failed && ui.button("Try again").clicked() {
                self.setup = Some(SetupStep::Quiet(Vec::new()));
            }
            let close = if progress.is_some() {
                "Cancel"
            } else {
                "Close"
            };
            if ui.button(close).clicked() {
                self.setup = None;
            }
        });
    }

    fn draw_spectrum(&mut self, painter: &egui::Painter, plot: Rect) {
        let samples = self.output.as_ref().map(Meter::recent).unwrap_or_default();
        if samples.len() == pw::RECENT {
            let now = spectrum::levels(&samples, chain::SAMPLE_RATE);
            for (shown, level) in self.spectrum.iter_mut().zip(now) {
                *shown = level.max(*shown + (level - *shown) * 0.2);
            }
        }
        let width = plot.width() / spectrum::BINS as f32;
        for (i, level) in self.spectrum.iter().enumerate() {
            let height = (1.0 - level / spectrum::FLOOR_DB).clamp(0.0, 1.0) * plot.height();
            let corner = pos2(plot.min.x + i as f32 * width, plot.max.y - height);
            let bar = Rect::from_min_size(corner, vec2(width - 1.0, height));
            painter.rect_filled(bar, CornerRadius::ZERO, pal().raised);
        }
    }

    fn eq_controls(&mut self, ui: &mut Ui) {
        let cap = pal().caps[EQ];
        row(ui, |ui| {
            ui.label(RichText::new("Band").color(pal().muted));
            let bands: Vec<(String, usize)> = (0..8).map(|i| ((i + 1).to_string(), i)).collect();
            segmented(ui, cap, &bands, &mut self.band);
        });
        let band = &mut self.settings.eq[self.band];
        row(ui, |ui| {
            ui.label(RichText::new("Shape").color(pal().muted));
            segmented(ui, cap, chain::BAND_KINDS, &mut band.kind);
        });
        let preset = chain::PRESET_EQ[self.band];
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let spec = |unit, min, max, preset| Spec {
                unit,
                min,
                max,
                preset,
            };
            knob(
                ui,
                cap,
                "Frequency",
                spec(Unit::Hz, chain::EQ_FREQ.0, chain::EQ_FREQ.1, preset.freq),
                &mut band.freq,
            );
            knob(
                ui,
                cap,
                "Gain",
                spec(Unit::Db, -EQ_RANGE, EQ_RANGE, preset.gain),
                &mut band.gain,
            );
            knob(
                ui,
                cap,
                "Width (Q)",
                spec(Unit::Plain, chain::EQ_Q.0, chain::EQ_Q.1, preset.q),
                &mut band.q,
            );
        });
    }

    fn display(&mut self, ui: &mut Ui, rect: Rect) {
        ui.allocate_rect(rect, Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(8), pal().panel);
        let plot = Rect::from_min_max(rect.min + vec2(44.0, 16.0), rect.max - vec2(16.0, 30.0));
        if self.settings.simple || self.setup.is_some() {
            history(&painter, plot, pal().caps[NOISE], &self.levels.history);
            return;
        }
        if matches!(self.selected, FILTER | EQ) {
            self.draw_spectrum(&painter, plot);
        }
        let cap = pal().caps[self.selected];
        let s = &self.settings;
        let level = self.levels.input + s.input_gain;
        match self.selected {
            FILTER => {
                let (cutoff, slope) = (s.get("hp.freq"), s.get("hp.slope"));
                freq_grid(&painter, plot, 24.0);
                freq_curve(&painter, plot, 24.0, cap, |f| {
                    chain::highpass_db(cutoff, slope, f)
                });
            }
            EQ => {
                freq_grid(&painter, plot, EQ_RANGE);
                let bands = s.eq;
                freq_curve(&painter, plot, EQ_RANGE, cap, |f| chain::eq_db(&bands, f));
                self.eq_points(ui, plot);
            }
            GATE => {
                let (t, r) = (s.get("gate.threshold"), s.get("gate.reduction"));
                transfer(&painter, plot, cap, Some(level), |x| {
                    chain::gate_out(x, t, r)
                });
            }
            COMPRESSOR => {
                let (t, r, k, m) = (
                    s.get("comp.threshold"),
                    s.get("comp.ratio"),
                    s.get("comp.knee"),
                    s.get("comp.makeup"),
                );
                transfer(&painter, plot, cap, Some(level), |x| {
                    chain::compressor_out(x, t, r, k, m)
                });
            }
            LIMITER => {
                let t = s.get("lim.threshold");
                let lift = if s.get("lim.boost") > 0.5 { -t } else { 0.0 };
                transfer(&painter, plot, cap, None, |x| x.min(t) + lift);
            }
            NOISE | DEESSER => history(&painter, plot, cap, &self.levels.history),
            _ => {}
        }
    }

    fn eq_points(&mut self, ui: &mut Ui, plot: Rect) {
        for i in 0..8 {
            let band: Band = self.settings.eq[i];
            if band.kind == 0 {
                continue;
            }
            let center = pos2(freq_x(plot, band.freq), db_y(plot, EQ_RANGE, band.gain));
            let id = ui.scope_id().with(("band", i));
            let hit = ui.interact(
                Rect::from_center_size(center, Vec2::splat(22.0)),
                id,
                Sense::click_and_drag(),
            );
            if hit.clicked() || hit.drag_started() {
                self.band = i;
            }
            if hit.dragged()
                && let Some(p) = hit.interact_pointer_pos()
            {
                let band = &mut self.settings.eq[i];
                band.freq = x_freq(plot, p.x).clamp(chain::EQ_FREQ.0, chain::EQ_FREQ.1);
                band.gain = y_db(plot, EQ_RANGE, p.y).clamp(-EQ_RANGE, EQ_RANGE);
            }
            if hit.hovered() {
                let scroll = ui.input(|input| input.smooth_scroll_delta.y);
                let band = &mut self.settings.eq[i];
                band.q = (band.q * (1.0 + scroll * 0.004)).clamp(chain::EQ_Q.0, chain::EQ_Q.1);
            }
            let chosen = self.band == i;
            let painter = ui.painter();
            painter.circle_filled(
                center,
                if chosen { 8.0 } else { 6.0 },
                if chosen { pal().caps[EQ] } else { pal().panel },
            );
            painter.circle_stroke(
                center,
                if chosen { 8.0 } else { 6.0 },
                Stroke::new(1.6, pal().caps[EQ]),
            );
            let number = if chosen { pal().bg } else { pal().text };
            painter.text(
                center,
                Align2::CENTER_CENTER,
                (i + 1).to_string(),
                FontId::proportional(10.0),
                number,
            );
        }
    }
}

/// Whether a control has any effect with the current settings.
fn matters(settings: &Settings, key: &str) -> bool {
    match key {
        "gate.hyst_th" => settings.get("gate.hyst") > 0.5,
        "ds.split" => settings.get("ds.mode") > 0.5,
        _ => true,
    }
}

/// A row with labels centred against the taller buttons beside them.
fn row(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let size = vec2(ui.available_width(), 30.0);
    ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), add);
}

fn restart_if_dead(meter: &mut Option<Meter>, target: &str, channel: Channel) {
    if !meter.as_mut().is_some_and(Meter::alive) && !target.is_empty() {
        *meter = Meter::start(target, channel).ok();
    }
}

/// A slider of the simple view. `get` is `None` when there's nothing it could
/// change, and moving it turns its stage on.
fn macro_slider(
    ui: &mut Ui,
    settings: &mut Settings,
    (stage, installed): (usize, bool),
    (name, hint): (&str, &str),
    (min, max): (f32, f32),
    get: impl Fn(&Settings) -> Option<f32>,
    set: impl Fn(&mut Settings, f32),
) {
    let value = get(settings).filter(|_| installed);
    ui.add_space(8.0);
    let label = ui
        .horizontal(|ui| {
            let label = ui.label(RichText::new(name).font(medium(15.0)));
            let note = if !installed {
                "Not installed"
            } else if value.is_none() {
                "All equalizer bands are in use"
            } else if !settings.on[stage] {
                "Off. Move it to turn it on."
            } else {
                hint
            };
            ui.label(RichText::new(note).color(pal().muted));
            label
        })
        .inner;
    let before = (value.unwrap_or(min) - min) / (max - min) * 100.0;
    let mut t = before;
    ui.spacing_mut().slider_width = 330.0;
    let slider = egui::Slider::new(&mut t, 0.0..=100.0)
        .suffix(" %")
        // Formatted here instead of with `fixed_decimals`, which also rounds
        // the value and so would change the settings just by being drawn.
        .custom_formatter(|v, _| format!("{v:.0}"));
    let response = ui
        .add_enabled(value.is_some(), slider)
        .labelled_by(label.id);
    if response.changed() {
        set(settings, min + (max - min) * t / 100.0);
        settings.on[stage] = true;
    }
}

impl App {
    fn test_bar(&mut self, ui: &mut Ui) {
        enum Action {
            Record,
            StopRecording,
            Play(Take),
            StopPlayback,
        }
        self.test.advance();
        let mut action = None;
        let recording = matches!(self.test.state, TestState::Recording { .. });
        let playing = match self.test.state {
            TestState::Playing { take, .. } => Some(take),
            _ => None,
        };
        row(ui, |ui| {
            if recording {
                if icon_button(ui, Icon::Stop, pal().meter_clip, "Stop recording").clicked() {
                    action = Some(Action::StopRecording);
                }
            } else {
                let label = if self.test.length.is_some() {
                    "Record again"
                } else {
                    "Record a test"
                };
                let ready = self.mic_ready;
                let button = ui.add_enabled_ui(ready, |ui| {
                    icon_button(ui, Icon::Record, pal().meter_clip, label)
                });
                if button.inner.clicked() {
                    action = Some(Action::Record);
                }
            }
            if self.test.length.is_some() {
                for (take, label) in [
                    (Take::Filtered, "With filters"),
                    (Take::Original, "Original"),
                ] {
                    let active = playing == Some(take);
                    let icon = if active { Icon::Stop } else { Icon::Play };
                    if icon_button(ui, icon, pal().caps[GATE], label).clicked() {
                        action = Some(if active {
                            Action::StopPlayback
                        } else {
                            Action::Play(take)
                        });
                    }
                }
            }
            if let Some(child) = &mut self.monitor
                && !matches!(child.try_wait(), Ok(None))
            {
                self.monitor = None;
            }
            let was = self.monitor.is_some();
            let mut hear = was;
            switch(ui, "Hear myself", pal().warn, &mut hear);
            if hear != was {
                self.stop_monitor();
                if hear {
                    match pw::monitor() {
                        Ok(child) => self.monitor = Some(child),
                        Err(e) => self.problem = Some(format!("Can't play your mic back: {e}")),
                    }
                }
            }
            ui.add_space(6.0);
            let (message, color, progress) = self.test_status();
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
            let painter = ui.painter();
            let text_at = if progress.is_some() {
                rect.left_top() + vec2(0.0, 3.0)
            } else {
                rect.left_center()
            };
            let anchor = if progress.is_some() {
                Align2::LEFT_TOP
            } else {
                Align2::LEFT_CENTER
            };
            painter.text(text_at, anchor, message, FontId::proportional(13.5), color);
            if let Some(t) = progress {
                let track = Rect::from_min_max(pos2(rect.min.x, rect.max.y - 5.0), rect.max);
                painter.rect_filled(track, CornerRadius::same(2), pal().raised);
                let done = Rect::from_min_size(
                    track.min,
                    vec2(track.width() * t.clamp(0.0, 1.0), track.height()),
                );
                painter.rect_filled(
                    done,
                    CornerRadius::same(2),
                    if recording {
                        pal().meter_clip
                    } else {
                        pal().caps[GATE]
                    },
                );
            }
        });
        match action {
            Some(Action::Record) => {
                let device = self.settings.device.clone();
                self.test.record(&device, self.settings.channel);
            }
            Some(Action::StopRecording) => self.test.finish_recording(),
            Some(Action::Play(take)) => self.test.play(take),
            Some(Action::StopPlayback) => self.test.stop_playback(),
            None => {}
        }
    }

    fn stop_monitor(&mut self) {
        if let Some(mut child) = self.monitor.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn test_status(&self) -> (String, Color32, Option<f32>) {
        match &self.test.state {
            TestState::Recording { started, .. } => {
                let elapsed = started.elapsed().as_secs_f32();
                let left = (TEST_SECONDS - elapsed).ceil();
                (
                    format!("Talk normally. {left:.0} s left"),
                    pal().text,
                    Some(elapsed / TEST_SECONDS),
                )
            }
            TestState::Playing { started, .. } => {
                let length = self.test.length.unwrap_or(TEST_SECONDS);
                let elapsed = started.elapsed().as_secs_f32();
                (
                    "Playing on your default output".into(),
                    pal().text,
                    Some(elapsed / length),
                )
            }
            TestState::Idle if self.monitor.is_some() => (
                "You hear what apps hear. Use headphones, speakers will howl.".into(),
                pal().warn,
                None,
            ),
            TestState::Idle => match (self.test.error, self.test.length) {
                (Some(error), _) => (error.into(), pal().warn, None),
                (None, Some(_)) => (
                    "Same words, before and after the filters.".into(),
                    pal().muted,
                    None,
                ),
                (None, None) => (
                    "Records 10 seconds of your mic, before and after the filters.".into(),
                    pal().muted,
                    None,
                ),
            },
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.take_changes();
        if ui.input(|i| i.pointer.any_pressed()) {
            self.problem = None;
        }
        self.update_meters();
        egui::Panel::top("top")
            .frame(
                egui::Frame::new()
                    .fill(pal().bg)
                    .inner_margin(egui::Margin {
                        left: 18,
                        right: 18,
                        top: 14,
                        bottom: 10,
                    }),
            )
            .show_separator_line(false)
            .show(ui, |ui| {
                self.header(ui);
                if !self.settings.simple {
                    ui.add_space(4.0);
                    self.strip(ui);
                }
            });
        egui::Panel::bottom("test")
            .frame(
                egui::Frame::new()
                    .fill(pal().panel)
                    .inner_margin(egui::Margin {
                        left: 18,
                        right: 18,
                        top: 10,
                        bottom: 10,
                    }),
            )
            .show_separator_line(false)
            .show(ui, |ui| self.test_bar(ui));
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(pal().bg)
                    .inner_margin(egui::Margin {
                        left: 18,
                        right: 18,
                        top: 8,
                        bottom: 14,
                    }),
            )
            .show(ui, |ui| {
                let area = ui.available_rect_before_wrap();
                let split = area.min.x + 432.0;
                let left = Rect::from_min_max(area.min, pos2(split, area.max.y));
                let right = Rect::from_min_max(pos2(split + 16.0, area.min.y), area.max);
                ui.scope_builder(UiBuilder::new().max_rect(left), |ui| {
                    if self.setup.is_some() {
                        self.setup_panel(ui);
                    } else if self.settings.simple {
                        self.simple_controls(ui);
                    } else {
                        self.controls(ui);
                    }
                });
                self.display(ui, right);
            });
        if self.settings != self.sent {
            self.sent = self.settings.clone();
            let _ = self.tx.send(self.sent.clone());
        }
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.take_changes();
        if let Err(e) = self.settings.save() {
            eprintln!("save settings: {e}");
        }
        self.stop_monitor();
        self.test.finish_recording();
        self.test.stop_playback();
        for take in [Take::Filtered, Take::Original] {
            let _ = std::fs::remove_file(take.path());
        }
    }
}

#[derive(Clone, Copy)]
struct Spec {
    unit: Unit,
    min: f32,
    max: f32,
    preset: f32,
}

impl Spec {
    fn of(p: &Param) -> Self {
        Self {
            unit: p.unit,
            min: p.min,
            max: p.max,
            preset: p.preset,
        }
    }

    /// Time, frequency and ratio feel right on a log scale when the range allows it.
    fn log(self) -> bool {
        self.min > 0.0 && matches!(self.unit, Unit::Hz | Unit::Ms | Unit::Ratio | Unit::Plain)
    }

    fn position(self, v: f32) -> f32 {
        let t = if self.log() {
            (v / self.min).ln() / (self.max / self.min).ln()
        } else {
            (v - self.min) / (self.max - self.min)
        };
        t.clamp(0.0, 1.0)
    }

    fn value_at(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        if self.log() {
            self.min * (self.max / self.min).powf(t)
        } else {
            self.min + (self.max - self.min) * t
        }
    }
}

fn format_value(unit: Unit, v: f32) -> String {
    match unit {
        Unit::Db => format!("{v:.1} dB"),
        Unit::PlainDb => format!("{v:.0} dB"),
        Unit::Ms if v >= 100.0 => format!("{v:.0} ms"),
        Unit::Ms => format!("{v:.1} ms"),
        Unit::Hz if v >= 1000.0 => format!("{:.2} kHz", v / 1000.0),
        Unit::Hz => format!("{v:.0} Hz"),
        Unit::Ratio => format!("{v:.1}:1"),
        Unit::Plain if v < 0.1 => format!("{v:.3}"),
        Unit::Plain => format!("{v:.2}"),
        Unit::Percent => format!("{v:.0} %"),
        Unit::Choice => String::new(),
    }
}

/// Reads what `format_value` prints, and looser input like "4.8k" or "1,5".
fn parse_value(unit: Unit, text: &str) -> Option<f32> {
    let text = text.trim().to_lowercase().replace(',', ".");
    let end = text
        .find(|c: char| !c.is_ascii_digit() && !"+-.".contains(c))
        .unwrap_or(text.len());
    let number: f32 = text[..end].parse().ok()?;
    let suffix = text[end..].trim();
    let thousands = match unit {
        Unit::Hz => suffix.starts_with('k'),
        Unit::Ms => suffix == "s",
        _ => false,
    };
    Some(if thousands { number * 1000.0 } else { number })
}

/// The number under a knob. Click it to type an exact value.
fn value_field(ui: &mut Ui, rect: Rect, label: &str, spec: Spec, value: &mut f32) {
    let current = *value;
    let speed = if spec.log() {
        current * 0.01
    } else {
        (spec.max - spec.min) / 300.0
    };
    // A child that allocates nothing: the knob already owns this space.
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
    child.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    child.spacing_mut().button_padding = vec2(4.0, 1.0);
    child.spacing_mut().interact_size.y = rect.height();
    let field = egui::DragValue::new(value)
        .speed(speed)
        .range(spec.min..=spec.max)
        .update_while_editing(false)
        .custom_formatter(|v, _| format_value(spec.unit, v as f32))
        .custom_parser(|text| {
            // Leaving the field untouched must not round the value.
            if text == format_value(spec.unit, current) {
                return Some(current as f64);
            }
            parse_value(spec.unit, text).map(f64::from)
        });
    let hint = format!("{label}. Click to type a value.");
    child.put(rect, field).on_hover_text(hint);
}

/// Drag up or down, scroll, or use the arrow keys. Shift is fine control,
/// double-click restores the default. Returns true when the value changed.
fn knob(ui: &mut Ui, cap: Color32, label: &str, spec: Spec, value: &mut f32) -> bool {
    use std::f32::consts::PI;
    const START: f32 = 0.75 * PI;
    const SWEEP: f32 = 1.5 * PI;

    const VALUE_H: f32 = 22.0;

    let (rect, _) = ui.allocate_exact_size(vec2(100.0, 108.0), Sense::hover());
    let dial = rect.with_max_y(rect.max.y - VALUE_H);
    let id = ui.scope_id().with(("knob", label));
    let response = ui.interact(dial, id, Sense::click_and_drag());
    let before = *value;
    let mut t = spec.position(*value);
    let fine = ui.input(|i| i.modifiers.shift);
    if response.dragged() {
        t -= response.drag_delta().y / if fine { 900.0 } else { 180.0 };
    }
    if response.hovered() {
        t += ui.input(|i| i.smooth_scroll_delta.y) / 1200.0;
    }
    if response.has_focus() {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    vertical_arrows: true,
                    ..Default::default()
                },
            )
        });
        let step = if fine { 0.002 } else { 0.01 };
        let (up, down) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowDown),
            )
        });
        t += step * (up as i32 - down as i32) as f32;
    }
    if t != spec.position(*value) {
        *value = spec.value_at(t);
    }
    if response.double_clicked() {
        *value = spec.preset;
    }

    let painter = ui.painter();
    painter.text(
        rect.center_top() + vec2(0.0, 2.0),
        Align2::CENTER_TOP,
        label,
        FontId::proportional(13.0),
        pal().muted,
    );
    let center = rect.center();
    let radius = 26.0;
    let arc = |from: f32, to: f32| -> Vec<Pos2> {
        (0..=40)
            .map(|i| {
                let a = START + SWEEP * (from + (to - from) * i as f32 / 40.0);
                center + radius * Vec2::angled(a)
            })
            .collect()
    };
    let shown = spec.position(*value);
    painter.add(egui::Shape::line(
        arc(0.0, 1.0),
        Stroke::new(5.0, pal().raised),
    ));
    painter.add(egui::Shape::line(arc(0.0, shown), Stroke::new(5.0, cap)));
    let dir = Vec2::angled(START + SWEEP * shown);
    painter.line_segment(
        [center + dir * 8.0, center + dir * 18.0],
        Stroke::new(2.5, pal().text),
    );
    if response.has_focus() {
        painter.rect_stroke(
            dial,
            CornerRadius::same(6),
            Stroke::new(1.5, pal().text),
            StrokeKind::Inside,
        );
    }
    let text = format!("{label} {}", format_value(spec.unit, *value));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, &text));
    response.on_hover_text(
        "Drag or scroll. Hold Shift for fine control. Double-click for the default.",
    );
    let field = Rect::from_center_size(
        pos2(rect.center().x, rect.max.y - VALUE_H / 2.0),
        vec2(84.0, VALUE_H - 2.0),
    );
    value_field(ui, field, label, spec, value);
    *value != before
}

/// A button that stays filled while it's on.
fn switch(ui: &mut Ui, label: &str, color: Color32, on: &mut bool) {
    let (fill, text) = if *on {
        (color, pal().bg)
    } else {
        (pal().raised, pal().text)
    };
    let button = ui.add(egui::Button::new(RichText::new(label).color(text)).fill(fill));
    if button.clicked() {
        *on = !*on;
    }
    let on = *on;
    button.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, label));
}

/// One-of-several control that takes the stage's cap colour when selected.
fn segmented<S: AsRef<str>, T: Copy + PartialEq>(
    ui: &mut Ui,
    cap: Color32,
    options: &[(S, T)],
    current: &mut T,
) -> bool {
    const PADDING: f32 = 11.0;
    const HEIGHT: f32 = 28.0;
    let font = FontId::proportional(13.5);
    let widths: Vec<f32> = options
        .iter()
        .map(|(label, _)| {
            let galley =
                ui.painter()
                    .layout_no_wrap(label.as_ref().into(), font.clone(), pal().text);
            galley.size().x + PADDING * 2.0
        })
        .collect();
    let (rect, _) = ui.allocate_exact_size(vec2(widths.iter().sum(), HEIGHT), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(6), pal().raised);
    let mut x = rect.min.x;
    let mut changed = false;
    for ((label, value), width) in options.iter().zip(widths) {
        let segment = Rect::from_min_size(pos2(x, rect.min.y), vec2(width, HEIGHT));
        x += width;
        let id = ui
            .scope_id()
            .with(("segment", label.as_ref(), rect.min.y as i32));
        let response = ui.interact(segment, id, Sense::click());
        if response.clicked() && *current != *value {
            *current = *value;
            changed = true;
        }
        let selected = *current == *value;
        let painter = ui.painter();
        let inner = segment.shrink(2.0);
        if selected {
            painter.rect_filled(inner, CornerRadius::same(4), cap);
        } else if response.hovered() {
            painter.rect_filled(inner, CornerRadius::same(4), pal().line);
        }
        let color = if selected { pal().bg } else { pal().text };
        painter.text(
            segment.center(),
            Align2::CENTER_CENTER,
            label.as_ref(),
            font.clone(),
            color,
        );
        if response.has_focus() {
            painter.rect_stroke(
                segment,
                CornerRadius::same(5),
                Stroke::new(1.5, pal().text),
                StrokeKind::Inside,
            );
        }
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, label.as_ref())
        });
    }
    changed
}

#[derive(Clone, Copy)]
enum Icon {
    Record,
    Play,
    Stop,
}

fn icon_button(ui: &mut Ui, icon: Icon, color: Color32, label: &str) -> egui::Response {
    let font = FontId::proportional(14.0);
    let text_width = ui
        .painter()
        .layout_no_wrap(label.into(), font.clone(), pal().text)
        .size()
        .x;
    let (rect, response) = ui.allocate_exact_size(vec2(text_width + 46.0, 32.0), Sense::click());
    let painter = ui.painter();
    let fill = if response.hovered() {
        pal().line
    } else {
        pal().raised
    };
    painter.rect_filled(rect, CornerRadius::same(6), fill);
    let center = pos2(rect.min.x + 19.0, rect.center().y);
    match icon {
        Icon::Record => {
            painter.circle_filled(center, 5.5, color);
        }
        Icon::Stop => {
            painter.rect_filled(
                Rect::from_center_size(center, Vec2::splat(10.0)),
                CornerRadius::same(1),
                color,
            );
        }
        Icon::Play => {
            let points = vec![
                center + vec2(-4.5, -6.0),
                center + vec2(6.5, 0.0),
                center + vec2(-4.5, 6.0),
            ];
            painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
        }
    }
    painter.text(
        pos2(rect.min.x + 33.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        pal().text,
    );
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            CornerRadius::same(6),
            Stroke::new(1.5, pal().text),
            StrokeKind::Inside,
        );
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    response
}

fn power_icon(painter: &egui::Painter, center: Pos2, color: Color32) {
    use std::f32::consts::{FRAC_PI_2, PI};
    let stroke = Stroke::new(1.8, color);
    let gap = 0.28 * PI;
    let arc: Vec<Pos2> = (0..=24)
        .map(|i| {
            let a = -FRAC_PI_2 + gap + (2.0 * PI - 2.0 * gap) * i as f32 / 24.0;
            center + 7.0 * Vec2::angled(a)
        })
        .collect();
    painter.add(egui::Shape::line(arc, stroke));
    painter.line_segment([center + vec2(0.0, -8.5), center + vec2(0.0, -2.0)], stroke);
}

fn draw_meter(painter: &egui::Painter, rect: Rect, label: &str, db: f32) {
    painter.text(
        rect.center_top(),
        Align2::CENTER_TOP,
        label,
        FontId::proportional(13.0),
        pal().muted,
    );
    let readout = if db <= METER_FLOOR {
        "silent".to_string()
    } else {
        format!("{db:.0} dB")
    };
    painter.text(
        rect.center_bottom(),
        Align2::CENTER_BOTTOM,
        readout,
        FontId::proportional(12.5),
        pal().text,
    );
    let bar = Rect::from_center_size(rect.center(), vec2(16.0, rect.height() - 42.0));
    painter.rect_filled(bar, CornerRadius::same(3), pal().raised);
    let t = ((db - METER_FLOOR) / -METER_FLOOR).clamp(0.0, 1.0);
    let segments = 24;
    for i in 0..segments {
        let lo = i as f32 / segments as f32;
        if lo >= t {
            break;
        }
        let level = METER_FLOOR * (1.0 - lo);
        let color = match level {
            l if l > -3.0 => pal().meter_clip,
            l if l > -12.0 => pal().meter_hot,
            _ => pal().meter_ok,
        };
        let h = bar.height() / segments as f32;
        let y = bar.max.y - (i + 1) as f32 * h;
        let seg = Rect::from_min_size(
            pos2(bar.min.x + 2.0, y + 0.5),
            vec2(bar.width() - 4.0, h - 1.0),
        );
        painter.rect_filled(seg, CornerRadius::ZERO, color);
    }
}

fn freq_x(plot: Rect, f: f32) -> f32 {
    plot.min.x + plot.width() * (f / 20.0).log(1000.0)
}

fn x_freq(plot: Rect, x: f32) -> f32 {
    20.0 * 1000f32.powf((x - plot.min.x) / plot.width())
}

fn db_y(plot: Rect, range: f32, db: f32) -> f32 {
    plot.center().y - db / range * plot.height() / 2.0
}

fn y_db(plot: Rect, range: f32, y: f32) -> f32 {
    (plot.center().y - y) / (plot.height() / 2.0) * range
}

fn grid_label(painter: &egui::Painter, pos: Pos2, anchor: Align2, text: String) {
    painter.text(pos, anchor, text, FontId::proportional(12.0), pal().muted);
}

fn freq_grid(painter: &egui::Painter, plot: Rect, range: f32) {
    let line = Stroke::new(1.0, pal().raised);
    for f in [
        20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0, 20000.0,
    ] {
        let x = freq_x(plot, f);
        painter.line_segment([pos2(x, plot.min.y), pos2(x, plot.max.y)], line);
        let text = if f >= 1000.0 {
            format!("{}k", f / 1000.0)
        } else {
            format!("{f}")
        };
        grid_label(painter, pos2(x, plot.max.y + 6.0), Align2::CENTER_TOP, text);
    }
    let step = range / 3.0;
    for i in -3..=3 {
        let db = i as f32 * step;
        let y = db_y(plot, range, db);
        let stroke = if i == 0 {
            Stroke::new(1.0, pal().line)
        } else {
            line
        };
        painter.line_segment([pos2(plot.min.x, y), pos2(plot.max.x, y)], stroke);
        grid_label(
            painter,
            pos2(plot.min.x - 8.0, y),
            Align2::RIGHT_CENTER,
            format!("{db:+.0}"),
        );
    }
}

fn freq_curve(
    painter: &egui::Painter,
    plot: Rect,
    range: f32,
    cap: Color32,
    db: impl Fn(f32) -> f32,
) {
    let points: Vec<Pos2> = (0..=plot.width() as usize)
        .map(|i| {
            let x = plot.min.x + i as f32;
            pos2(
                x,
                db_y(plot, range, db(x_freq(plot, x)).clamp(-range, range)),
            )
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(2.5, cap)));
}

/// Input level against output level, -80 to 0 dB on both axes.
/// `level` marks where the mic is right now, before the other filters.
fn transfer(
    painter: &egui::Painter,
    plot: Rect,
    cap: Color32,
    level: Option<f32>,
    out: impl Fn(f32) -> f32,
) {
    let x_of = |db: f32| plot.min.x + plot.width() * (db + 80.0) / 80.0;
    let y_of = |db: f32| plot.max.y - plot.height() * (db + 80.0) / 80.0;
    let line = Stroke::new(1.0, pal().raised);
    for db in (-80..=0).step_by(20).map(|d| d as f32) {
        painter.line_segment(
            [pos2(x_of(db), plot.min.y), pos2(x_of(db), plot.max.y)],
            line,
        );
        painter.line_segment(
            [pos2(plot.min.x, y_of(db)), pos2(plot.max.x, y_of(db))],
            line,
        );
        grid_label(
            painter,
            pos2(x_of(db), plot.max.y + 6.0),
            Align2::CENTER_TOP,
            format!("{db:.0}"),
        );
        grid_label(
            painter,
            pos2(plot.min.x - 8.0, y_of(db)),
            Align2::RIGHT_CENTER,
            format!("{db:.0}"),
        );
    }
    painter.line_segment(
        [pos2(x_of(-80.0), y_of(-80.0)), pos2(x_of(0.0), y_of(0.0))],
        Stroke::new(1.0, pal().line),
    );
    let points: Vec<Pos2> = (0..=320)
        .map(|i| {
            let input = -80.0 + i as f32 / 4.0;
            pos2(x_of(input), y_of(out(input).clamp(-80.0, 0.0)))
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(2.5, cap)));
    if let Some(level) = level.filter(|l| *l > METER_FLOOR) {
        let level = level.min(0.0);
        let dot = pos2(x_of(level), y_of(out(level).clamp(-80.0, 0.0)));
        painter.line_segment(
            [pos2(dot.x, plot.max.y), dot],
            Stroke::new(1.0, pal().muted),
        );
        painter.circle(dot, 6.0, pal().text, Stroke::new(2.0, cap));
    }
}

fn history(painter: &egui::Painter, plot: Rect, cap: Color32, levels: &VecDeque<(f32, f32)>) {
    let y_of = |db: f32| plot.max.y - plot.height() * (db - METER_FLOOR) / -METER_FLOOR;
    for db in (-60..=0).step_by(20).map(|d| d as f32) {
        painter.line_segment(
            [pos2(plot.min.x, y_of(db)), pos2(plot.max.x, y_of(db))],
            Stroke::new(1.0, pal().raised),
        );
        grid_label(
            painter,
            pos2(plot.min.x - 8.0, y_of(db)),
            Align2::RIGHT_CENTER,
            format!("{db:.0}"),
        );
    }
    let bottom = plot.max.y + 6.0;
    grid_label(
        painter,
        pos2(plot.min.x, bottom),
        Align2::LEFT_TOP,
        format!("{HISTORY_SECONDS} s ago"),
    );
    grid_label(
        painter,
        pos2(plot.max.x, bottom),
        Align2::RIGHT_TOP,
        "Now".into(),
    );

    let trace = |pick: fn(&(f32, f32)) -> f32| -> Vec<Pos2> {
        let step = plot.width() / (HISTORY - 1) as f32;
        let offset = HISTORY - levels.len();
        levels
            .iter()
            .enumerate()
            .map(|(i, v)| pos2(plot.min.x + (i + offset) as f32 * step, y_of(pick(v))))
            .collect()
    };
    painter.add(egui::Shape::line(
        trace(|v| v.0),
        Stroke::new(1.5, pal().muted),
    ));
    painter.add(egui::Shape::line(trace(|v| v.1), Stroke::new(2.5, cap)));

    let y = bottom + 7.0;
    let mut x = plot.center().x - 105.0;
    for (label, color) in [("Your mic", pal().muted), ("What apps hear", cap)] {
        painter.line_segment([pos2(x, y), pos2(x + 18.0, y)], Stroke::new(2.5, color));
        let font = FontId::proportional(12.5);
        x = painter
            .text(
                pos2(x + 24.0, y),
                Align2::LEFT_CENTER,
                label,
                font,
                pal().text,
            )
            .max
            .x
            + 20.0;
    }
    if levels
        .iter()
        .all(|v| v.0 <= METER_FLOOR && v.1 <= METER_FLOOR)
    {
        painter.text(
            plot.center(),
            Align2::CENTER_CENTER,
            "Waiting for sound",
            FontId::proportional(14.0),
            pal().muted,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knob_scale_round_trips() {
        for spec in [
            Spec {
                unit: Unit::Hz,
                min: 20.0,
                max: 20000.0,
                preset: 1000.0,
            },
            Spec {
                unit: Unit::Db,
                min: -80.0,
                max: 0.0,
                preset: -50.0,
            },
            Spec {
                unit: Unit::Ms,
                min: 0.0,
                max: 1000.0,
                preset: 200.0,
            },
        ] {
            let back = spec.value_at(spec.position(spec.preset));
            assert!((back - spec.preset).abs() < spec.preset.abs() * 1e-4 + 1e-3);
        }
    }

    #[test]
    fn typed_values_are_understood() {
        for (unit, text, expected) in [
            (Unit::Hz, "4.80 kHz", 4800.0),
            (Unit::Hz, "4,8k", 4800.0),
            (Unit::Hz, "90", 90.0),
            (Unit::Db, "-50.0 dB", -50.0),
            (Unit::Ms, "1.5 s", 1500.0),
            (Unit::Ms, "200 ms", 200.0),
            (Unit::Ratio, "3.2:1", 3.2),
            (Unit::Percent, "65 %", 65.0),
        ] {
            assert_eq!(parse_value(unit, text), Some(expected), "{text}");
        }
        assert_eq!(parse_value(Unit::Db, "loud"), None);
    }

    #[test]
    fn history_follows_the_clock_and_not_the_frame_rate() {
        let start = Instant::now();
        let mut levels = Levels::new(start);
        for ms in 1..=1000 {
            levels.heard = (0.5, 0.5);
            levels.advance(start + Duration::from_millis(ms));
        }
        let fast = levels.history.len();

        let mut levels = Levels::new(start);
        for frame in 1..=10 {
            levels.heard = (0.5, 0.5);
            levels.advance(start + Duration::from_millis(frame * 100));
        }
        assert_eq!(fast, levels.history.len());
        assert_eq!(fast, 30);
    }

    #[test]
    fn meter_falls_at_the_same_speed_at_any_frame_rate() {
        let start = Instant::now();
        let fall = |frame_ms: u64| {
            let mut levels = Levels::new(start);
            levels.heard = (1.0, 1.0);
            levels.advance(start + LEVEL_STEP);
            for ms in (frame_ms..=330).step_by(frame_ms as usize) {
                levels.advance(start + LEVEL_STEP + Duration::from_millis(ms));
            }
            levels.input
        };
        assert!((fall(1) - fall(100)).abs() <= METER_DECAY_DB);
    }

    #[test]
    fn silence_warning_needs_two_seconds_of_exact_zero() {
        let start = Instant::now();
        let mut levels = Levels::new(start);
        levels.heard = (0.0, 0.0);
        levels.advance(start + Duration::from_millis(1000));
        assert!(!levels.mic_is_silent());
        levels.heard = (0.0, 0.0);
        levels.advance(start + Duration::from_millis(2100));
        assert!(levels.mic_is_silent());
        levels.heard = (0.0001, 0.0);
        levels.advance(start + Duration::from_millis(2200));
        assert!(!levels.mic_is_silent());
    }

    #[test]
    fn frequency_axis_round_trips() {
        let plot = Rect::from_min_size(Pos2::ZERO, vec2(500.0, 200.0));
        assert!((x_freq(plot, freq_x(plot, 3000.0)) - 3000.0).abs() < 0.5);
        assert!((y_db(plot, 18.0, db_y(plot, 18.0, 6.0)) - 6.0).abs() < 1e-3);
    }
}

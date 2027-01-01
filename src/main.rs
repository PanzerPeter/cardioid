//! Cardioid: a filtered virtual microphone for PipeWire. It reads one physical
//! mic and nothing else.
//!
//! See `HELP` for the commands.
//!
//! The service owns the tray icon and the `pipewire -c` child that runs the
//! filters. The window is a separate process, so closing it to the tray frees
//! all of its memory while the filters keep running.

mod autostart;
mod chain;
mod plugins;
mod pw;
mod setup;
mod spectrum;
mod theme;
mod ui;

use chain::Settings;
use std::fs::{self, File, TryLockError};
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use std::{env, thread};

const HELP: &str = "\
Usage: cardioid [option]

  (no option)      open the window, starting the filters if needed
  --background     start the filters only (used at login)
  --toggle-mute    mute or unmute the virtual microphone
  --mute           mute it
  --unmute         unmute it
  --toggle-bypass  turn all filters off or back on
  --preset NAME    switch to a preset
  --list-presets   print the preset names
  --quit           stop the filters and close Cardioid
  --version        print the version
  --help           print this help

Bind these commands to keys in your desktop's shortcut settings.";

enum Cmd {
    Show,
    Quit,
    /// `None` toggles.
    Mute(Option<bool>),
    ToggleBypass,
    Preset(String),
    /// Starts the filters again, for changes that need a new chain.
    Restart,
    /// The window wrote new settings.
    Saved,
    WindowClosed,
}

impl Cmd {
    fn parse(request: &str) -> Option<Self> {
        Some(match request {
            "show" => Cmd::Show,
            "quit" => Cmd::Quit,
            "mute" => Cmd::Mute(None),
            "mute on" => Cmd::Mute(Some(true)),
            "mute off" => Cmd::Mute(Some(false)),
            "restart" => Cmd::Restart,
            "bypass" => Cmd::ToggleBypass,
            "saved" => Cmd::Saved,
            _ => Cmd::Preset(request.strip_prefix("preset ")?.into()),
        })
    }
}

struct Tray {
    tx: Sender<Cmd>,
    muted: bool,
    bypass: bool,
    presets: Vec<String>,
    /// Index of the preset in use, or past the end when it's none of them.
    preset: usize,
}

impl Tray {
    fn update(&mut self, settings: &Settings) {
        let presets = chain::all_presets();
        let sound = settings.preset();
        self.muted = settings.muted;
        self.bypass = settings.bypass;
        self.preset = presets
            .iter()
            .position(|(_, preset)| *preset == sound)
            .unwrap_or(presets.len());
        self.presets = presets.into_iter().map(|(name, _)| name).collect();
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "cardioid".into()
    }
    fn title(&self) -> String {
        "Cardioid".into()
    }
    fn icon_name(&self) -> String {
        if self.muted {
            "cardioid-muted".into()
        } else {
            "cardioid".into()
        }
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Cardioid".into(),
            description: if self.muted {
                "Muted".into()
            } else if self.bypass {
                "Filters bypassed".into()
            } else {
                "Filtering your microphone".into()
            },
            ..Default::default()
        }
    }
    fn activate(&mut self, _x: i32, _y: i32, _token: Option<String>) {
        let _ = self.tx.send(Cmd::Show);
    }
    fn secondary_activate(&mut self, _x: i32, _y: i32, _token: Option<String>) {
        let _ = self.tx.send(Cmd::Mute(None));
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, Submenu};
        vec![
            StandardItem {
                label: "Open Cardioid".into(),
                activate: Box::new(|t: &mut Self, _| drop(t.tx.send(Cmd::Show))),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            CheckmarkItem {
                label: "Mute".into(),
                checked: self.muted,
                activate: Box::new(|t: &mut Self, _| drop(t.tx.send(Cmd::Mute(None)))),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Bypass all filters".into(),
                checked: self.bypass,
                activate: Box::new(|t: &mut Self, _| drop(t.tx.send(Cmd::ToggleBypass))),
                ..Default::default()
            }
            .into(),
            Submenu {
                label: "Preset".into(),
                submenu: vec![
                    RadioGroup {
                        selected: self.preset,
                        select: Box::new(|t: &mut Self, i, _| {
                            if let Some(name) = t.presets.get(i) {
                                let _ = t.tx.send(Cmd::Preset(name.clone()));
                            }
                        }),
                        options: self
                            .presets
                            .iter()
                            .map(|name| RadioItem {
                                // A single underscore marks a shortcut key.
                                label: name.replace('_', "__"),
                                ..Default::default()
                            })
                            .collect(),
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|t: &mut Self, _| drop(t.tx.send(Cmd::Quit))),
                ..Default::default()
            }
            .into(),
        ]
    }
}

fn start_filters(conf_path: &Path, can_pin: bool) -> std::io::Result<Child> {
    let conf = chain::conf(&Settings::load(), &plugins::detect(), can_pin);
    fs::write(conf_path, conf)?;
    let log = File::create(pw::chain_log())?;
    pw::spawn_tied(
        Command::new("pipewire")
            .arg("-c")
            .arg(conf_path)
            .env("LV2_PATH", plugins::lv2_path())
            .stdout(log.try_clone()?)
            .stderr(log),
    )
}

/// Keeps the filters running. A message on `restart` starts them again.
fn run_filters(conf_path: &Path, can_pin: bool, restart: &Receiver<()>) {
    'start: loop {
        match start_filters(conf_path, can_pin) {
            Ok(mut child) => {
                while matches!(child.try_wait(), Ok(None)) {
                    if restart.recv_timeout(Duration::from_millis(500)).is_ok() {
                        let _ = child.kill();
                        let _ = child.wait();
                        continue 'start;
                    }
                }
            }
            Err(e) => eprintln!("filters: {e}"),
        }
        // Reached when PipeWire restarts or the chain fails to load.
        let _ = restart.recv_timeout(Duration::from_secs(2));
    }
}

/// Opens the window and returns the pipe that carries requests to it. The
/// spawning thread waits for it, so a closed window leaves no zombie behind.
fn open_window(tx: Sender<Cmd>) -> Option<ChildStdin> {
    let (pipe_tx, pipe_rx) = mpsc::channel();
    thread::spawn(move || {
        let spawned = env::current_exe().and_then(|exe| {
            pw::spawn_tied(Command::new(exe).arg("--window").stdin(Stdio::piped()))
        });
        match spawned {
            Ok(mut child) => {
                // Taken first: wait() would close the pipe.
                let _ = pipe_tx.send(child.stdin.take());
                let _ = child.wait();
            }
            Err(e) => eprintln!("window: {e}"),
        }
        let _ = tx.send(Cmd::WindowClosed);
    });
    pipe_rx.recv().ok().flatten()
}

/// Applied here even when the window is open: a minimised window draws no
/// frames, so it only gets told and catches up when it's visible again.
fn change(window: &mut Option<ChildStdin>, edit: impl FnOnce(&mut Settings) -> String) {
    let mut settings = Settings::load();
    let old = settings.ports();
    let message = edit(&mut settings);
    pw::set_ports(&settings.changed_ports(&old));
    if let Err(e) = settings.save() {
        eprintln!("save settings: {e}");
    }
    if let Some(pipe) = window {
        let _ = writeln!(pipe, "{message}");
    }
}

fn find_preset(name: &str) -> Option<chain::Preset> {
    let mut presets = chain::all_presets().into_iter();
    presets
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, preset)| preset)
}

/// Lets an open window save its settings and delete its test recordings.
fn close_window(window: Option<ChildStdin>, rx: &Receiver<Cmd>) {
    let Some(mut pipe) = window else { return };
    if writeln!(pipe, "close").is_err() {
        return;
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    while let Ok(cmd) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        if matches!(cmd, Cmd::WindowClosed) {
            return;
        }
    }
}

fn service(show: bool) -> Result<(), Box<dyn std::error::Error>> {
    let dir = pw::runtime_dir();
    fs::create_dir_all(&dir)?;
    let socket = dir.join("socket");
    let lock = File::create(dir.join("lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            if show {
                pw::tell_service("show")?;
            }
            return Ok(());
        }
        Err(TryLockError::Error(e)) => return Err(e.into()),
    }
    // Bound before anything slow, so a second launch right after this one
    // finds the socket instead of failing to connect.
    let _ = fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;

    let mut settings = Settings::load();
    if settings.device.is_empty()
        && let Some(mic) = pw::default_mic()
    {
        settings.device = mic;
        settings.save()?;
    }

    let conf_path = dir.join("chain.conf");
    let can_pin = pw::can_pin();
    let (restart, restart_rx) = mpsc::channel();
    thread::spawn(move || run_filters(&conf_path, can_pin, &restart_rx));
    if !can_pin {
        // shortcut: polls twice a second, follow `pw-link -m` if that shows up
        // in power use. Only for WirePlumber 0.4.
        thread::spawn(|| {
            loop {
                pw::link_mic(&Settings::load().device);
                thread::sleep(Duration::from_millis(500));
            }
        });
    }

    let (tx, rx) = mpsc::channel();
    let socket_tx = tx.clone();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = String::new();
            if stream.read_to_string(&mut request).is_ok()
                && let Some(cmd) = Cmd::parse(&request)
            {
                let _ = socket_tx.send(cmd);
            }
        }
    });

    let mut tray = Tray {
        tx: tx.clone(),
        muted: false,
        bypass: false,
        presets: Vec::new(),
        preset: 0,
    };
    tray.update(&settings);
    // Without a tray the filters still run, and the window and `--quit` work.
    let tray = ksni::blocking::TrayMethods::assume_sni_available(tray, true)
        .spawn()
        .inspect_err(|e| eprintln!("tray: {e}"))
        .ok();

    if show {
        tx.send(Cmd::Show)?;
    }
    let mut window: Option<ChildStdin> = None;
    for cmd in &rx {
        match cmd {
            Cmd::Show => {
                let raised = window
                    .as_mut()
                    .is_some_and(|pipe| writeln!(pipe, "show").is_ok());
                if !raised {
                    window = open_window(tx.clone());
                }
                continue;
            }
            Cmd::Mute(to) => change(&mut window, |s| {
                s.muted = to.unwrap_or(!s.muted);
                format!("muted {}", s.muted)
            }),
            Cmd::ToggleBypass => change(&mut window, |s| {
                s.bypass = !s.bypass;
                format!("bypass {}", s.bypass)
            }),
            Cmd::Preset(name) => {
                let Some(preset) = find_preset(&name) else {
                    eprintln!("no preset called {name}");
                    continue;
                };
                change(&mut window, |s| {
                    s.apply(&preset);
                    format!("preset {name}")
                });
            }
            Cmd::Restart => {
                let _ = restart.send(());
                continue;
            }
            Cmd::Saved => {}
            Cmd::WindowClosed => window = None,
            Cmd::Quit => break,
        }
        if let Some(tray) = &tray {
            let settings = Settings::load();
            tray.update(|t| t.update(&settings));
        }
    }
    close_window(window, &rx);
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let request = |request: &str| {
        pw::tell_service(request).map_err(|_| "Cardioid isn't running. Start it first.".into())
    };
    match env::args().nth(1).as_deref() {
        None => service(true),
        Some("--background") => service(false),
        Some("--window") => Ok(ui::run()?),
        Some("--toggle-mute") => request("mute"),
        Some("--mute") => request("mute on"),
        Some("--unmute") => request("mute off"),
        Some("--toggle-bypass") => request("bypass"),
        Some("--preset") => {
            let name = env::args().nth(2).unwrap_or_default();
            if find_preset(&name).is_none() {
                return Err(
                    format!("no preset called \"{name}\", see cardioid --list-presets").into(),
                );
            }
            request(&format!("preset {name}"))
        }
        Some("--list-presets") => {
            for (name, _) in chain::all_presets() {
                println!("{name}");
            }
            Ok(())
        }
        Some("--quit") => request("quit"),
        Some("--version") => {
            println!("cardioid {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("--help" | "-h") => {
            println!("{HELP}");
            Ok(())
        }
        Some(other) => Err(format!("unknown option {other}, see cardioid --help").into()),
    }
}

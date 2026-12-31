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
  --toggle-bypass  turn all filters off or back on
  --quit           stop the filters and close Cardioid
  --version        print the version
  --help           print this help

Bind the toggle commands to keys in your desktop's shortcut settings.";

enum Cmd {
    Show,
    Quit,
    ToggleMute,
    ToggleBypass,
    /// The window wrote new settings.
    Saved,
    WindowClosed,
}

impl Cmd {
    fn parse(request: &str) -> Option<Self> {
        Some(match request {
            "show" => Cmd::Show,
            "quit" => Cmd::Quit,
            "mute" => Cmd::ToggleMute,
            "bypass" => Cmd::ToggleBypass,
            "saved" => Cmd::Saved,
            _ => return None,
        })
    }
}

struct Tray {
    tx: Sender<Cmd>,
    muted: bool,
    bypass: bool,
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
        let _ = self.tx.send(Cmd::ToggleMute);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{CheckmarkItem, StandardItem};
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
                activate: Box::new(|t: &mut Self, _| drop(t.tx.send(Cmd::ToggleMute))),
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

fn start_filters(conf_path: &Path) -> std::io::Result<Child> {
    let conf = chain::conf(&Settings::load(), &plugins::detect());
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

fn run_filters(conf_path: &Path) {
    loop {
        match start_filters(conf_path) {
            Ok(mut child) => drop(child.wait()),
            Err(e) => eprintln!("filters: {e}"),
        }
        // Reached when PipeWire restarts or the chain fails to load.
        thread::sleep(Duration::from_secs(2));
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
fn toggle(window: &mut Option<ChildStdin>, name: &str, flag: fn(&mut Settings) -> &mut bool) {
    let mut settings = Settings::load();
    let old = settings.ports();
    let value = flag(&mut settings);
    *value = !*value;
    let value = *value;
    pw::set_ports(&settings.changed_ports(&old));
    if let Err(e) = settings.save() {
        eprintln!("save settings: {e}");
    }
    if let Some(pipe) = window {
        let _ = writeln!(pipe, "{name} {value}");
    }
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
    thread::spawn(move || run_filters(&conf_path));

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

    let tray = Tray {
        tx: tx.clone(),
        muted: settings.muted,
        bypass: settings.bypass,
    };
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
            Cmd::ToggleMute => toggle(&mut window, "muted", |s| &mut s.muted),
            Cmd::ToggleBypass => toggle(&mut window, "bypass", |s| &mut s.bypass),
            Cmd::Saved => {}
            Cmd::WindowClosed => window = None,
            Cmd::Quit => break,
        }
        if let Some(tray) = &tray {
            let settings = Settings::load();
            tray.update(|t| {
                t.muted = settings.muted;
                t.bypass = settings.bypass;
            });
        }
    }
    close_window(window, &rx);
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let request = |request| {
        pw::tell_service(request).map_err(|_| "Cardioid isn't running. Start it first.".into())
    };
    match env::args().nth(1).as_deref() {
        None => service(true),
        Some("--background") => service(false),
        Some("--window") => Ok(ui::run()?),
        Some("--toggle-mute") => request("mute"),
        Some("--toggle-bypass") => request("bypass"),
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

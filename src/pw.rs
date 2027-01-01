//! Thin wrappers over the PipeWire command line tools.

use crate::chain::{CAPTURE, Channel, NODE};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

pub fn runtime_dir() -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("cardioid")
}

/// Sends one request to the running service.
pub fn tell_service(request: &str) -> io::Result<()> {
    UnixStream::connect(runtime_dir().join("socket"))?.write_all(request.as_bytes())
}

/// Output of the filter process, rewritten on every start.
pub fn chain_log() -> PathBuf {
    runtime_dir().join("chain.log")
}

/// The first error is the cause, later ones only report what it broke. Missing
/// realtime rights (`mod.rt`) are logged as an error but stop nothing.
fn first_error(log: &str) -> Option<String> {
    let mut lines = log.lines().filter(|l| l.starts_with("[E]"));
    let line = lines.find(|l| !l.contains("mod.rt "))?;
    let message = line.rsplit_once("()] ").map_or(line, |(_, m)| m);
    Some(message.trim().to_string())
}

/// Spawns a child that dies with the thread that spawned it.
pub fn spawn_tied(cmd: &mut Command) -> io::Result<Child> {
    // SAFETY: prctl is async-signal-safe and touches no shared state.
    unsafe {
        cmd.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        });
    }
    cmd.spawn()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mic {
    pub name: String,
    pub label: String,
    pub channels: u64,
}

#[derive(Clone, Default)]
pub struct Graph {
    /// Real capture devices.
    pub mics: Vec<Mic>,
    /// The input apps get when they don't ask for a certain one.
    pub default_source: String,
    pub capture_id: Option<u32>,
    /// Why the filters aren't running, when PipeWire said so.
    pub error: Option<String>,
}

/// Only hardware nodes qualify, so a virtual or monitor source can't be picked.
fn parse_graph(dump: &[u8]) -> Graph {
    let mut graph = Graph::default();
    let objects: Vec<Value> = serde_json::from_slice(dump).unwrap_or_default();
    for object in &objects {
        for entry in object["metadata"].as_array().into_iter().flatten() {
            if entry["key"] == "default.configured.audio.source" {
                graph.default_source = entry["value"]["name"].as_str().unwrap_or("").into();
            }
        }
        let props = &object["info"]["props"];
        let name = props["node.name"].as_str().unwrap_or_default();
        if name == CAPTURE {
            graph.capture_id = object["id"].as_u64().map(|id| id as u32);
        }
        if props["media.class"] == "Audio/Source" && props.get("device.id").is_some() {
            let description = props["node.description"].as_str().unwrap_or(name);
            graph.mics.push(Mic {
                name: name.into(),
                label: description.into(),
                channels: props["audio.channels"].as_u64().unwrap_or(1),
            });
        }
    }
    graph.mics.sort_by(|a, b| a.label.cmp(&b.label));
    graph
}

pub fn graph() -> Graph {
    Command::new("pw-dump")
        .output()
        .map(|out| parse_graph(&out.stdout))
        .unwrap_or_default()
}

pub fn graph_with_error() -> Graph {
    let mut graph = graph();
    if graph.capture_id.is_none() {
        graph.error = std::fs::read_to_string(chain_log())
            .ok()
            .and_then(|log| first_error(&log));
    }
    graph
}

/// The default source, but only if it is a real mic. A virtual source (another
/// filter app, a sink monitor, Cardioid itself) must never become the input.
/// When the default is virtual, a mic is still certain if there is only one.
pub fn default_mic() -> Option<String> {
    let default = Command::new("pactl")
        .arg("get-default-source")
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default();
    pick_mic(&graph().mics, &default)
}

fn pick_mic(mics: &[Mic], default: &str) -> Option<String> {
    match mics {
        [only] => Some(only.name.clone()),
        _ => mics
            .iter()
            .find(|mic| mic.name == default)
            .map(|mic| mic.name.clone()),
    }
}

pub fn set_ports(ports: &BTreeMap<String, f32>) {
    let params: String = ports.iter().map(|(k, v)| format!("\"{k}\" {v} ")).collect();
    let pod = format!("{{ params = [ {params}] }}");
    if let Err(e) = Command::new("pw-cli")
        .args(["s", CAPTURE, "Props", &pod])
        .stdout(Stdio::null())
        .status()
    {
        eprintln!("pw-cli: {e}");
    }
}

/// Moves the capture side live. The value must be the bare node name: anything
/// that doesn't resolve leaves the chain waiting with no input.
pub fn set_device(name: &str) {
    let Some(id) = graph().capture_id else { return };
    if let Err(e) = Command::new("pw-metadata")
        .args([&id.to_string(), "target.object", name])
        .stdout(Stdio::null())
        .status()
    {
        eprintln!("pw-metadata: {e}");
    }
}

/// Makes a source the one apps get by default. WirePlumber remembers it.
pub fn set_default_source(name: &str) -> io::Result<()> {
    let status = Command::new("pactl")
        .args(["set-default-source", name])
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("pactl refused it"))
    }
}

/// Whether the session manager can keep the capture side on one mic.
/// WirePlumber 0.4 can't: it would connect another mic when ours is gone.
pub fn can_pin() -> bool {
    let version = Command::new("wireplumber").arg("--version").output();
    !version.is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains("libwireplumber 0.4"))
}

fn pw_link(args: &[&str]) -> String {
    Command::new("pw-link")
        .args(args)
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default()
}

type Link = (String, String);

/// (links to remove, links to add) so the capture side hears `device` only.
/// `outputs` and `links` are what `pw-link -o` and `pw-link -l` print.
fn link_changes(device: &str, outputs: &str, links: &str) -> (Vec<Link>, Vec<Link>) {
    let prefix = format!("{device}:capture_");
    let ports: Vec<&str> = outputs.lines().filter(|l| l.starts_with(&prefix)).collect();
    // A mono mic goes to both inputs, like WirePlumber does it.
    let wanted: Vec<Link> = ["FL", "FR"]
        .iter()
        .enumerate()
        .filter_map(|(i, side)| {
            let port = ports.get(i).or(ports.first())?;
            Some((port.to_string(), format!("{CAPTURE}:input_{side}")))
        })
        .collect();
    let mut existing: Vec<Link> = Vec::new();
    let mut input = "";
    for line in links.lines() {
        match line.trim_start().strip_prefix("|<- ") {
            Some(output) if input.starts_with(&format!("{CAPTURE}:")) => {
                existing.push((output.into(), input.into()));
            }
            Some(_) => {}
            None if !line.starts_with(' ') => input = line,
            None => {}
        }
    }
    let missing = |from: &[Link], of: &[Link]| -> Vec<Link> {
        of.iter().filter(|l| !from.contains(l)).cloned().collect()
    };
    (missing(&wanted, &existing), missing(&existing, &wanted))
}

/// Does the connecting when `can_pin` is false.
pub fn link_mic(device: &str) {
    let (remove, add) = link_changes(device, &pw_link(&["-o"]), &pw_link(&["-l"]));
    for (output, input) in remove {
        pw_link(&["-d", &output, &input]);
    }
    for (output, input) in add {
        pw_link(&["-P", &output, &input]);
    }
}

/// Same pinning as the filters: a missing target waits instead of falling back.
const PINNED: &str = "{ node.dont-fallback = true node.linger = true }";

/// `pw-record` options for one mono channel of a mic.
fn mono(channel: Channel) -> &'static [&'static str] {
    match channel {
        Channel::Mix => &["--channels", "1"],
        Channel::First => &["--channels", "1", "--channel-map", "FL"],
        Channel::Second => &["--channels", "1", "--channel-map", "FR"],
    }
}

/// Records one node into a WAV file until `stop_recording`.
pub fn record(target: &str, channel: Channel, path: &Path) -> io::Result<Child> {
    spawn_tied(
        Command::new("pw-record")
            .args(["--rate", "48000", "--format", "s16"])
            .args(mono(channel))
            .args(["--target", target, "-P", PINNED])
            .arg(path)
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    )
}

/// Plays the filtered mic on the default output until the child is killed.
pub fn monitor() -> io::Result<Child> {
    spawn_tied(
        Command::new("pw-loopback")
            .args(["--name", "cardioid_monitor", "--channels", "1"])
            .args(["--channel-map", "[ MONO ]", "--capture", NODE])
            .args(["--capture-props", PINNED])
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    )
}

/// SIGTERM, not kill: pw-record has to close the file to finish the WAV header.
pub fn stop_recording(mut child: Child) {
    // SAFETY: plain syscall on a child we still own and have not reaped.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let _ = child.wait();
}

/// Plays a file on the default output. It never reaches the virtual mic.
pub fn play(path: &Path) -> io::Result<Child> {
    spawn_tied(
        Command::new("pw-play")
            .arg(path)
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    )
}

/// Level of about 11 ms of sound, linear.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Block {
    pub peak: f32,
    /// Loudness without the rumble the filter stage removes anyway.
    pub rms: f32,
}

const BLOCK: usize = 512;
/// Enough blocks for a window that isn't drawn for a while. Older ones go.
const MAX_BLOCKS: usize = 3000;
/// Samples kept for the spectrum.
pub const RECENT: usize = 4096;

/// Second order Butterworth high-pass at 90 Hz for 48 kHz.
#[derive(Default)]
struct RumbleFilter {
    x: [f32; 2],
    y: [f32; 2],
}

impl RumbleFilter {
    fn run(&mut self, x: f32) -> f32 {
        let y = 0.991_704_2 * (x - 2.0 * self.x[0] + self.x[1]) + 1.983_339_6 * self.y[0]
            - 0.983_477_2 * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

#[derive(Default)]
struct Heard {
    blocks: VecDeque<Block>,
    recent: VecDeque<f32>,
}

/// Records one node and measures it until dropped.
pub struct Meter {
    child: Child,
    heard: Arc<Mutex<Heard>>,
}

impl Meter {
    pub fn start(target: &str, channel: Channel) -> io::Result<Self> {
        let mut child = spawn_tied(
            Command::new("pw-record")
                .args(["--raw", "--format", "f32", "--rate", "48000"])
                .args(mono(channel))
                .args(["--latency", "20ms", "--target", target])
                .args(["-P", PINNED, "-"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null()),
        )?;
        let heard = Arc::new(Mutex::new(Heard::default()));
        let mut stdout = child.stdout.take().expect("stdout is piped");
        let shared = heard.clone();
        std::thread::spawn(move || {
            let mut rumble = RumbleFilter::default();
            // read_exact keeps every read on a sample boundary; a short read
            // would shift all later samples and show garbage peaks.
            let mut buf = [0u8; BLOCK * 4];
            while stdout.read_exact(&mut buf).is_ok() {
                let samples = buf
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_ne_bytes(*b));
                let (mut peak, mut power) = (0f32, 0f32);
                for sample in samples.clone() {
                    peak = peak.max(sample.abs());
                    power += rumble.run(sample).powi(2);
                }
                let rms = (power / BLOCK as f32).sqrt();
                let mut heard = shared.lock().expect("meter lock");
                if heard.blocks.len() == MAX_BLOCKS {
                    heard.blocks.pop_front();
                }
                heard.blocks.push_back(Block { peak, rms });
                heard.recent.extend(samples);
                let extra = heard.recent.len().saturating_sub(RECENT);
                heard.recent.drain(..extra);
            }
        });
        Ok(Self { child, heard })
    }

    /// What was heard since the last call.
    pub fn take(&self) -> Vec<Block> {
        self.heard
            .lock()
            .expect("meter lock")
            .blocks
            .drain(..)
            .collect()
    }

    /// The last `RECENT` samples, or fewer right after the start.
    pub fn recent(&self) -> Vec<f32> {
        let heard = self.heard.lock().expect("meter lock");
        heard.recent.iter().copied().collect()
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_hardware_sources_count_as_mics() {
        let dump = br#"[
          {"id":1,"info":{"props":{"node.name":"alsa_input.mic","node.description":"Mic","media.class":"Audio/Source","device.id":5,"audio.channels":2}}},
          {"id":2,"info":{"props":{"node.name":"rnnoise_source","media.class":"Audio/Source"}}},
          {"id":3,"info":{"props":{"node.name":"cardioid","media.class":"Audio/Source"}}},
          {"id":4,"info":{"props":{"node.name":"alsa_output.x","media.class":"Audio/Sink","device.id":6}}},
          {"id":7,"info":{"props":{"node.name":"cardioid_capture","media.class":"Stream/Input/Audio"}}},
          {"id":8,"type":"PipeWire:Interface:Link","info":{}},
          {"id":9,"type":"PipeWire:Interface:Metadata","metadata":[
            {"subject":0,"key":"default.configured.audio.source","value":{"name":"cardioid"}}]}
        ]"#;
        let g = parse_graph(dump);
        assert_eq!(
            g.mics,
            vec![Mic {
                name: "alsa_input.mic".into(),
                label: "Mic".into(),
                channels: 2
            }]
        );
        assert_eq!(g.default_source, NODE);
        assert_eq!(g.capture_id, Some(7));
    }

    /// Needs the service running: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn live_changes_reach_the_filters_and_meters_read_a_mic() {
        let id = graph().capture_id.expect("service is running").to_string();
        let props = || {
            let out = Command::new("pw-cli")
                .args(["e", &id, "Props"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).replace(',', ".")
        };
        let saved = crate::chain::Settings::load().ports()["comp:cr"];
        set_ports(&BTreeMap::from([("comp:cr".to_string(), 7.25)]));
        assert!(props().contains("7.25"));
        set_ports(&BTreeMap::from([("comp:cr".to_string(), saved)]));

        let meters: Vec<Meter> = graph()
            .mics
            .iter()
            .map(|mic| Meter::start(&mic.name, Channel::Mix).unwrap())
            .collect();
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert!(
            meters.iter().any(|m| m.take().iter().any(|b| b.peak > 0.0)),
            "no mic produced signal"
        );
    }

    /// A stopped recording must have a finished WAV header, or players read 0 samples.
    #[test]
    #[ignore]
    fn stopped_recording_is_a_playable_wav() {
        let mic = graph().mics.into_iter().next().expect("a mic is connected");
        let path = std::env::temp_dir().join("cardioid-test.wav");
        let child = record(&mic.name, Channel::Mix, &path).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1200));
        stop_recording(child);
        let wav = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let data = wav
            .windows(4)
            .position(|w| w == b"data")
            .expect("data chunk")
            + 4;
        let declared = u32::from_le_bytes(wav[data..data + 4].try_into().unwrap());
        assert!(declared > 48000, "only {declared} bytes declared");
    }

    #[test]
    fn a_virtual_default_is_never_picked() {
        let mic = |n: &str| Mic {
            name: n.into(),
            label: n.into(),
            channels: 1,
        };
        assert_eq!(pick_mic(&[mic("a"), mic("b")], "b"), Some("b".into()));
        assert_eq!(pick_mic(&[mic("a"), mic("b")], "rnnoise_source"), None);
        assert_eq!(pick_mic(&[mic("a")], "rnnoise_source"), Some("a".into()));
        assert_eq!(pick_mic(&[], "x.monitor"), None);
    }

    #[test]
    fn the_first_logged_error_is_the_reason() {
        let log = "[W][1] x | [a.c: 1 f()] careful\n\
            [E][1] mod.rt       | [ module-rt.c: 294 f()] Failed to connect to system bus\n\
            [E][19:06:05.24] spa.filter-graph | [  filter-graph.c: 1021 descriptor_load()] cannot create label nosuch\n\
            [E][19:06:05.25] default | [ pipewire.c: 124 main()] failed to create context\n";
        assert_eq!(first_error(log).unwrap(), "cannot create label nosuch");
        assert_eq!(first_error("all fine"), None);
    }

    #[test]
    fn manual_links_follow_the_chosen_mic_only() {
        let outputs = "a:b:capture_FL\na:b:capture_FR\nmono:capture_MONO\nsink:monitor_FL\n";
        let link = |o: &str, i: &str| (o.to_string(), format!("{CAPTURE}:input_{i}"));
        let stereo = vec![link("a:b:capture_FL", "FL"), link("a:b:capture_FR", "FR")];
        assert_eq!(link_changes("a:b", outputs, ""), (vec![], stereo.clone()));
        let mono = vec![
            link("mono:capture_MONO", "FL"),
            link("mono:capture_MONO", "FR"),
        ];
        let links = "a:b:capture_FL\n  |-> cardioid_capture:input_FL\n\
            cardioid_capture:input_FL\n  |<- a:b:capture_FL\n\
            cardioid_capture:input_FR\n  |<- a:b:capture_FR\n\
            obs:input_FL\n  |<- a:b:capture_FL\n";
        assert_eq!(link_changes("a:b", outputs, links), (vec![], vec![]));
        assert_eq!(link_changes("mono", outputs, links), (stereo.clone(), mono));
        assert_eq!(link_changes("gone", outputs, links), (stereo, vec![]));
    }

    #[test]
    fn rumble_is_left_out_of_the_loudness() {
        let rms = |freq: f32| {
            let mut filter = RumbleFilter::default();
            let power: f32 = (0..48000)
                .map(|i| (std::f32::consts::TAU * freq * i as f32 / 48000.0).sin())
                .map(|x| filter.run(x).powi(2))
                .sum();
            10.0 * (2.0 * power / 48000.0).log10()
        };
        assert!(rms(1000.0).abs() < 0.1, "{}", rms(1000.0));
        assert!((rms(90.0) + 3.0).abs() < 0.2, "{}", rms(90.0));
        assert!(rms(30.0) < -17.0, "{}", rms(30.0));
    }

    #[test]
    fn broken_dump_is_an_empty_graph() {
        assert!(parse_graph(b"not json").mics.is_empty());
    }
}

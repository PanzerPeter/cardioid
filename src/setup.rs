//! Guided setup: turns a few seconds of silence and speech into settings.
//!
//! The presets expect a voice at a certain loudness. Setup finds the input
//! gain that gets this mic there, then puts the gate between the room noise and
//! quiet speech.

use crate::chain::{self, Settings};
use crate::pw::Block;

pub const QUIET_SECONDS: f32 = 5.0;
pub const TALK_SECONDS: f32 = 10.0;
pub const BLOCKS_PER_SECOND: f32 = 48000.0 / 512.0;

/// Loudness of normal speech the presets' -18 dB compressor was tuned for.
const SPEECH_DB: f32 = -20.0;
/// Loud words must stay below this after the gain.
const PEAK_DB: f32 = -3.0;
/// Speech has to stand out from the room by this much to be told apart.
const SPEECH_OVER_NOISE: f32 = 10.0;
const MIN_SPEECH_SECONDS: f32 = 2.0;
/// Full scale minus a little, where a converter has run out of range.
const CLIPPED: f32 = 0.995;

#[derive(Debug, PartialEq)]
pub struct Outcome {
    pub settings: Settings,
    pub advice: Option<&'static str>,
}

fn db(linear: f32) -> f32 {
    20.0 * linear.max(1e-6).log10()
}

fn percentile(values: &mut [f32], p: f32) -> f32 {
    values.sort_by(f32::total_cmp);
    values[((values.len() - 1) as f32 * p) as usize]
}

pub fn analyse(now: &Settings, quiet: &[Block], talk: &[Block]) -> Result<Outcome, &'static str> {
    if quiet.is_empty() || talk.iter().all(|b| b.peak == 0.0) {
        return Err("The microphone sent no sound. Check its mute switch and cable.");
    }
    let mut noise: Vec<f32> = quiet.iter().map(|b| db(b.rms)).collect();
    let noise = percentile(&mut noise, 0.95);
    let speech: Vec<&Block> = talk
        .iter()
        .filter(|b| db(b.rms) > noise + SPEECH_OVER_NOISE)
        .collect();
    if (speech.len() as f32) < MIN_SPEECH_SECONDS * BLOCKS_PER_SECOND {
        return Err(
            "Your voice didn't stand out from the room. Move closer to the mic and try again.",
        );
    }
    let mut loudness: Vec<f32> = speech.iter().map(|b| db(b.rms)).collect();
    let soft = percentile(&mut loudness, 0.2);
    let normal = percentile(&mut loudness, 0.5);
    let mut peaks: Vec<f32> = speech.iter().map(|b| db(b.peak)).collect();
    let peak = percentile(&mut peaks, 0.99);

    let wanted = (SPEECH_DB - normal).min(PEAK_DB - peak);
    let gain = wanted.clamp(-chain::INPUT_GAIN, chain::INPUT_GAIN);
    // Halfway, and closing again before the level is back down at the noise.
    let half = (soft - noise) / 2.0;
    let mut settings = now.clone();
    settings.input_gain = round(gain);
    for (key, value) in [
        ("gate.threshold", noise + half + gain),
        ("gate.hyst_th", (-0.6 * half).clamp(-10.0, -3.0)),
        // Same place relative to the voice when the peaks limited the gain.
        ("comp.threshold", normal + gain + 2.0),
    ] {
        let p = chain::param(key);
        let value = round(value).clamp(p.min, p.max);
        settings.set(key, value);
    }
    let advice = if talk.iter().filter(|b| b.peak >= CLIPPED).count() > 1 {
        Some("The mic itself is distorting. Lower its own gain or volume, then run setup again.")
    } else if wanted > chain::INPUT_GAIN {
        Some("This mic is very quiet. Raise its own gain or volume, then run setup again.")
    } else {
        None
    };
    Ok(Outcome { settings, advice })
}

fn round(v: f32) -> f32 {
    (v * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks(seconds: f32, levels: &[f32]) -> Vec<Block> {
        let n = (seconds * BLOCKS_PER_SECOND) as usize;
        (0..n)
            .map(|i| {
                let rms = chain::db_to_gain(levels[i % levels.len()]);
                Block {
                    peak: (rms * 4.0).min(1.0),
                    rms,
                }
            })
            .collect()
    }

    /// Speech around `normal`, with pauses at the level of the room.
    fn run(noise: f32, normal: f32) -> Result<Outcome, &'static str> {
        let talk = [normal - 8.0, normal, normal + 2.0, normal, noise];
        analyse(
            &Settings::default(),
            &blocks(QUIET_SECONDS, &[noise, noise - 2.0]),
            &blocks(TALK_SECONDS, &talk),
        )
    }

    #[test]
    fn quiet_and_loud_mics_end_up_at_the_same_level() {
        for (noise, normal) in [(-75.0, -38.0), (-60.0, -25.0), (-50.0, -18.0)] {
            let s = run(noise, normal).unwrap().settings;
            assert!((normal + s.input_gain - SPEECH_DB).abs() < 0.2);
            let gate = s.get("gate.threshold");
            assert!(gate + s.get("gate.hyst_th") > noise + s.input_gain);
            assert!(gate < normal - 8.0 + s.input_gain);
            assert!((s.get("comp.threshold") + 18.0).abs() < 0.2);
        }
    }

    #[test]
    fn loud_peaks_limit_the_gain() {
        let mut talk = blocks(TALK_SECONDS, &[-35.0]);
        for block in &mut talk {
            block.peak = 0.5;
        }
        let quiet = blocks(QUIET_SECONDS, &[-80.0]);
        let s = analyse(&Settings::default(), &quiet, &talk)
            .unwrap()
            .settings;
        assert!((s.input_gain - 3.0).abs() < 0.1, "{}", s.input_gain);
    }

    #[test]
    fn problems_are_reported_instead_of_guessed_around() {
        assert!(run(-40.0, -38.0).is_err());
        assert!(analyse(&Settings::default(), &[], &[]).is_err());
        assert!(run(-90.0, -60.0).unwrap().advice.unwrap().contains("quiet"));
        assert!(
            run(-50.0, -10.0)
                .unwrap()
                .advice
                .unwrap()
                .contains("distorting")
        );
        assert_eq!(run(-70.0, -30.0).unwrap().advice, None);
    }
}

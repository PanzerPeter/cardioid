//! The live spectrum behind the equalizer and filter curves.

use std::f32::consts::{PI, TAU};

pub const BINS: usize = 96;
pub const FLOOR_DB: f32 = -90.0;
const LOWEST: f32 = 20.0;
const HIGHEST: f32 = 20000.0;

/// In-place radix-2 FFT. The length must be a power of two.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let shift = usize::BITS - n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> shift;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut half = 1;
    while half < n {
        for k in 0..half {
            let (sin, cos) = (-PI * k as f32 / half as f32).sin_cos();
            for a in (k..n).step_by(half * 2) {
                let b = a + half;
                let (x, y) = (re[b] * cos - im[b] * sin, re[b] * sin + im[b] * cos);
                (re[b], im[b]) = (re[a] - x, im[a] - y);
                re[a] += x;
                im[a] += y;
            }
        }
        half *= 2;
    }
}

/// Peak level per log-spaced band from 20 Hz to 20 kHz. A full-scale sine
/// reads 0 dB. `samples` must be a power of two long, at `rate`.
pub fn levels(samples: &[f32], rate: f32) -> [f32; BINS] {
    let n = samples.len();
    let mut re: Vec<f32> = samples
        .iter()
        .enumerate()
        .map(|(i, x)| x * (0.5 - 0.5 * (TAU * i as f32 / n as f32).cos()))
        .collect();
    let mut im = vec![0.0; n];
    fft(&mut re, &mut im);
    let edge = |i: usize| {
        let freq = LOWEST * (HIGHEST / LOWEST).powf(i as f32 / BINS as f32);
        (freq * n as f32 / rate) as usize
    };
    std::array::from_fn(|i| {
        let peak = (edge(i)..=edge(i + 1).min(n / 2 - 1))
            .map(|k| re[k].hypot(im[k]))
            .fold(0.0, f32::max);
        // The window halves the level, and half of it is at -frequency.
        (20.0 * (peak * 4.0 / n as f32).max(1e-6).log10()).max(FLOOR_DB)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sine_shows_up_at_its_frequency_and_level() {
        let sine: Vec<f32> = (0..4096)
            .map(|i| 0.1 * (TAU * 1000.0 * i as f32 / 48000.0).sin())
            .collect();
        let levels = levels(&sine, 48000.0);
        let at = |freq: f32| ((freq / LOWEST).log(HIGHEST / LOWEST) * BINS as f32) as usize;
        assert!((levels[at(1000.0)] + 20.0).abs() < 1.5);
        assert!(levels[at(200.0)] < -70.0 && levels[at(5000.0)] < -70.0);
    }
}

/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! How loud sound is in each band of pitch, for the visualizer: a Fourier transform of the last
//! samples heard, gathered into bands that are as wide to the ear as each other.

/// How many of the last samples are looked at: about a twentieth of a second.
pub const WINDOW: usize = 2048;
/// The quietest and loudest sound shown, in decibels below full scale.
const QUIETEST: f64 = -75.0;
const LOUDEST: f64 = -6.0;
/// The lowest and highest pitches shown, in hertz.
const LOWEST: f64 = 50.0;
const HIGHEST: f64 = 16_000.0;

/// How loud the last [`WINDOW`] `samples`, heard at `rate` samples a second, are in each of
/// `bands` bands of pitch, from 0 for silence to 1 for very loud.
pub fn levels(samples: &[f32], rate: f64, bands: usize) -> Vec<f64> {
    let start = samples.len().saturating_sub(WINDOW);
    let recent = &samples[start..];
    // A window that fades in and out, so that the edges do not sound like noise.
    let mut real: Vec<f64> = (0..WINDOW)
        .map(|index| {
            let sample = recent.get(index).copied().unwrap_or(0.0) as f64;
            let hann = 0.5
                - 0.5 * (2.0 * std::f64::consts::PI * index as f64 / (WINDOW - 1) as f64).cos();
            sample * hann
        })
        .collect();
    let mut imaginary = vec![0.0; WINDOW];
    fourier(&mut real, &mut imaginary);
    let bin_width = rate / WINDOW as f64;
    let highest = HIGHEST.min(rate / 2.0);
    (0..bands)
        .map(|band| {
            // Bands grow with pitch, as the ear hears it.
            let from = LOWEST * (highest / LOWEST).powf(band as f64 / bands as f64);
            let to = LOWEST * (highest / LOWEST).powf((band + 1) as f64 / bands as f64);
            let first = ((from / bin_width).floor() as usize).max(1);
            let last = ((to / bin_width).ceil() as usize).clamp(first + 1, WINDOW / 2);
            let peak = (first..last)
                .map(|bin| (real[bin].powi(2) + imaginary[bin].powi(2)).sqrt())
                .fold(0.0, f64::max);
            // A full-scale sine wave, windowed, peaks at a quarter of the window.
            let amplitude = peak / (WINDOW as f64 / 4.0);
            if amplitude <= 0.0 {
                return 0.0;
            }
            let decibels = 20.0 * amplitude.log10();
            ((decibels - QUIETEST) / (LOUDEST - QUIETEST)).clamp(0.0, 1.0)
        })
        .collect()
}

/// The fast Fourier transform, in place, of a length that is a power of two.
fn fourier(real: &mut [f64], imaginary: &mut [f64]) {
    let count = real.len();
    let mut j = 0;
    for i in 1..count {
        let mut bit = count >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            real.swap(i, j);
            imaginary.swap(i, j);
        }
    }
    let mut length = 2;
    while length <= count {
        let angle = -2.0 * std::f64::consts::PI / length as f64;
        for start in (0..count).step_by(length) {
            for k in 0..length / 2 {
                let (sin, cos) = (angle * k as f64).sin_cos();
                let (a, b) = (start + k, start + k + length / 2);
                let (re, im) = (
                    real[b] * cos - imaginary[b] * sin,
                    real[b] * sin + imaginary[b] * cos,
                );
                real[b] = real[a] - re;
                imaginary[b] = imaginary[a] - im;
                real[a] += re;
                imaginary[a] += im;
            }
        }
        length <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frequency: f64, rate: f64, count: usize) -> Vec<f32> {
        (0..count)
            .map(|index| {
                (2.0 * std::f64::consts::PI * frequency * index as f64 / rate).sin() as f32 * 0.5
            })
            .collect()
    }

    #[test]
    fn silence_is_quiet_everywhere() {
        let levels = levels(&vec![0.0; WINDOW], 48_000.0, 16);
        assert_eq!(levels.len(), 16);
        assert!(levels.iter().all(|level| *level == 0.0), "{levels:?}");
        assert!(levels_of_nothing());
    }

    fn levels_of_nothing() -> bool {
        levels(&[], 48_000.0, 16).iter().all(|level| *level == 0.0)
    }

    #[test]
    fn a_low_tone_is_loud_in_the_low_bands_and_a_high_one_in_the_high() {
        let mean = |levels: &[f64]| levels.iter().sum::<f64>() / levels.len() as f64;
        let low = levels(&tone(100.0, 48_000.0, WINDOW), 48_000.0, 16);
        assert!(mean(&low[..4]) > 0.5, "{low:?}");
        assert!(mean(&low[8..]) < 0.05, "{low:?}");
        let high = levels(&tone(8_000.0, 48_000.0, WINDOW), 48_000.0, 16);
        assert!(high[12..].iter().copied().fold(0.0, f64::max) > 0.6, "{high:?}");
        assert!(mean(&high[..8]) < 0.05, "{high:?}");
    }

    #[test]
    fn levels_stay_between_nothing_and_full() {
        let loud: Vec<f32> = tone(1_000.0, 44_100.0, WINDOW * 2)
            .into_iter()
            .map(|sample| sample * 4.0)
            .collect();
        for level in levels(&loud, 44_100.0, 16) {
            assert!((0.0..=1.0).contains(&level));
        }
    }
}

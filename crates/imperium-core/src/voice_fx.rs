//! The voice effects chain (docs/25-voice.md#voice-effects): a pure function over mono PCM16.
//!
//! The stages are a closed set; nothing is loaded or looked up by name. The same input gives the
//! same bytes on every system: arithmetic is IEEE `f64`, `sin` and `exp` come from `libm` (never
//! the platform's), there is no random source, and effect tails have a fixed length.

use serde::Deserialize;

/// The most stages one chain may have.
pub(crate) const MAX_STAGES: usize = 4;

fn full() -> f64 {
    1.0
}

/// One effect. `wet` is the share of the processed signal, 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(tag = "stage", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Stage {
    Lowpass {
        cutoff_hz: f64,
        #[serde(default = "full")]
        wet: f64,
    },
    Highpass {
        cutoff_hz: f64,
        #[serde(default = "full")]
        wet: f64,
    },
    RingMod {
        freq_hz: f64,
        #[serde(default = "full")]
        wet: f64,
    },
    Chorus {
        delay_ms: f64,
        depth_ms: f64,
        rate_hz: f64,
        #[serde(default = "full")]
        wet: f64,
    },
    Bitcrush {
        bits: u8,
        downsample: u8,
        #[serde(default = "full")]
        wet: f64,
    },
    VocoderLight {
        carrier_hz: f64,
        #[serde(default = "full")]
        wet: f64,
    },
    ReverbSmall {
        decay: f64,
        #[serde(default = "full")]
        wet: f64,
    },
}

fn within(name: &str, value: f64, low: f64, high: f64) -> Result<(), String> {
    // A NaN is in no range.
    if (low..=high).contains(&value) {
        Ok(())
    } else {
        Err(format!("{name} must be from {low} to {high}"))
    }
}

impl Stage {
    fn wet(&self) -> f64 {
        match *self {
            Stage::Lowpass { wet, .. }
            | Stage::Highpass { wet, .. }
            | Stage::RingMod { wet, .. }
            | Stage::Chorus { wet, .. }
            | Stage::Bitcrush { wet, .. }
            | Stage::VocoderLight { wet, .. }
            | Stage::ReverbSmall { wet, .. } => wet,
        }
    }

    fn check(&self) -> Result<(), String> {
        within("wet", self.wet(), 0.0, 1.0)?;
        match *self {
            Stage::Lowpass { cutoff_hz, .. } => within("cutoff_hz", cutoff_hz, 200.0, 12_000.0),
            Stage::Highpass { cutoff_hz, .. } => within("cutoff_hz", cutoff_hz, 20.0, 4_000.0),
            Stage::RingMod { freq_hz, .. } => within("freq_hz", freq_hz, 10.0, 2_000.0),
            Stage::Chorus {
                delay_ms,
                depth_ms,
                rate_hz,
                ..
            } => {
                within("delay_ms", delay_ms, 5.0, 40.0)?;
                within("depth_ms", depth_ms, 0.0, 4.0)?;
                within("rate_hz", rate_hz, 0.1, 5.0)
            }
            Stage::Bitcrush {
                bits, downsample, ..
            } => {
                within("bits", f64::from(bits), 4.0, 16.0)?;
                within("downsample", f64::from(downsample), 1.0, 8.0)
            }
            Stage::VocoderLight { carrier_hz, .. } => within("carrier_hz", carrier_hz, 50.0, 400.0),
            Stage::ReverbSmall { decay, .. } => within("decay", decay, 0.1, 0.8),
        }
    }

    /// How much longer than its input the effect rings, in milliseconds.
    fn tail_ms(&self) -> usize {
        match self {
            Stage::Chorus { .. } => 50,
            Stage::ReverbSmall { .. } => 300,
            _ => 0,
        }
    }

    fn process(&self, x: &[f64], rate: f64) -> Vec<f64> {
        use std::f64::consts::TAU;
        let sine = |hz: f64, n: usize| libm::sin(TAU * hz * (n as f64) / rate);
        match *self {
            Stage::Lowpass { cutoff_hz, .. } => lowpass(x, cutoff_hz, rate),
            Stage::Highpass { cutoff_hz, .. } => x
                .iter()
                .zip(lowpass(x, cutoff_hz, rate))
                .map(|(input, low)| input - low)
                .collect(),
            Stage::RingMod { freq_hz, .. } => x
                .iter()
                .enumerate()
                .map(|(n, value)| value * sine(freq_hz, n))
                .collect(),
            Stage::Chorus {
                delay_ms,
                depth_ms,
                rate_hz,
                ..
            } => (0..x.len())
                .map(|n| {
                    let delay = (delay_ms + depth_ms * sine(rate_hz, n)) * rate / 1000.0;
                    let position = (n as f64) - delay;
                    if position < 0.0 {
                        return 0.0;
                    }
                    // The delay is at least a millisecond, so `at + 1` is not past `n`.
                    let at = position as usize;
                    let part = position - (at as f64);
                    x[at] * (1.0 - part) + x[(at + 1).min(n)] * part
                })
                .collect(),
            Stage::Bitcrush {
                bits, downsample, ..
            } => {
                let hold = usize::from(downsample).max(1);
                let step = f64::from(1_u32 << (16 - u32::from(bits.min(16))));
                (0..x.len())
                    .map(|n| (x[n - n % hold] / step).round() * step)
                    .collect()
            }
            Stage::VocoderLight { carrier_hz, .. } => {
                let a = libm::exp(-1.0 / (0.01 * rate));
                let mut envelope = 0.0;
                x.iter()
                    .enumerate()
                    .map(|(n, value)| {
                        envelope = a * envelope + (1.0 - a) * value.abs();
                        let carrier = if sine(carrier_hz, n) >= 0.0 {
                            1.0
                        } else {
                            -1.0
                        };
                        envelope * carrier * 1.5
                    })
                    .collect()
            }
            Stage::ReverbSmall { decay, .. } => {
                let mut sum = vec![0.0; x.len()];
                for delay_ms in [29, 37, 43] {
                    let delay = (rate as usize) * delay_ms / 1000;
                    let mut comb = vec![0.0; x.len()];
                    for n in delay.max(1)..x.len() {
                        comb[n] = x[n - delay.max(1)] + decay * comb[n - delay.max(1)];
                        sum[n] += comb[n];
                    }
                }
                sum.into_iter().map(|value| value / 3.0).collect()
            }
        }
    }
}

fn lowpass(x: &[f64], cutoff_hz: f64, rate: f64) -> Vec<f64> {
    let a = libm::exp(-std::f64::consts::TAU * cutoff_hz / rate);
    let mut last = 0.0;
    x.iter()
        .map(|value| {
            last = (1.0 - a) * value + a * last;
            last
        })
        .collect()
}

/// Refuses a chain that is too long or has a parameter out of range.
pub(crate) fn check(chain: &[Stage]) -> Result<(), String> {
    if chain.len() > MAX_STAGES {
        return Err(format!("a chain has at most {MAX_STAGES} effects"));
    }
    chain.iter().try_for_each(Stage::check)
}

/// `input` through `chain`, clamped to 16 bits. An empty chain gives the input unchanged; a
/// chain that fails [`check`] is not applied.
pub(crate) fn apply(chain: &[Stage], input: &[i16], sample_rate: u32) -> Vec<i16> {
    if chain.is_empty() || check(chain).is_err() || sample_rate == 0 {
        return input.to_vec();
    }
    let rate = f64::from(sample_rate);
    let mut signal: Vec<f64> = input.iter().map(|&value| f64::from(value)).collect();
    for stage in chain {
        let tail = (sample_rate as usize) * stage.tail_ms() / 1000;
        signal.resize(signal.len() + tail, 0.0);
        let wet = stage.wet();
        let processed = stage.process(&signal.clone(), rate);
        for (value, made) in signal.iter_mut().zip(processed) {
            let mixed = *value * (1.0 - wet) + made * wet;
            *value = if mixed.is_finite() { mixed } else { 0.0 };
        }
    }
    signal
        .into_iter()
        .map(|value| value.round().clamp(-32768.0, 32767.0) as i16)
        .collect()
}

/// The sample rate and samples of a mono 16-bit PCM WAV file, the only kind effects apply to.
fn read_wav(bytes: &[u8]) -> Option<(u32, Vec<i16>)> {
    if bytes.get(0..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let number = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let short = |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    let mut at = 12;
    let mut rate = None;
    loop {
        let id = bytes.get(at..at + 4)?;
        let length = number(at + 4)? as usize;
        let body = at + 8;
        if id == b"fmt " {
            // PCM (or its extensible form), one channel, 16 bits.
            let pcm = matches!(short(body)?, 1 | 0xFFFE);
            if !pcm || short(body + 2)? != 1 || short(body + 14)? != 16 {
                return None;
            }
            rate = number(body + 4).filter(|rate| (8_000..=192_000).contains(rate));
        } else if id == b"data" {
            // A streaming service may not know the length when it writes the header.
            let end = body.saturating_add(length).min(bytes.len());
            let samples = bytes
                .get(body..end)?
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            return Some((rate?, samples));
        }
        at = body.checked_add(length)?.checked_add(length % 2)?;
    }
}

fn write_wav(rate: u32, samples: &[i16]) -> Vec<u8> {
    let data = u32::try_from(samples.len() * 2).unwrap_or(u32::MAX - 36);
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&rate.saturating_mul(2).to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// A spoken clip with `chain` applied; a clip that is not mono 16-bit WAV stays as it is.
pub(crate) fn apply_wav(chain: &[Stage], bytes: Vec<u8>) -> Vec<u8> {
    if chain.is_empty() {
        return bytes;
    }
    match read_wav(&bytes) {
        Some((rate, samples)) => write_wav(rate, &apply(chain, &samples, rate)),
        None => bytes,
    }
}

#[cfg(test)]
#[path = "voice_fx_tests.rs"]
mod tests;

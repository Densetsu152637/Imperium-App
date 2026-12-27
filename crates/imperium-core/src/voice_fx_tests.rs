use super::*;
use sha2::{Digest, Sha256};

fn signal() -> Vec<i16> {
    (0..2400_i64)
        .map(|i| (((i * i * 31 + i * 7) % 65536) - 32768) as i16)
        .collect()
}

#[derive(serde::Deserialize)]
struct Chain {
    fx: Vec<Stage>,
}

fn chain(text: &str) -> Result<Vec<Stage>, String> {
    let chain: Chain = toml::from_str(text).map_err(|error| error.to_string())?;
    check(&chain.fx)?;
    Ok(chain.fx)
}

fn hash(samples: &[i16]) -> String {
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The golden samples: the same bytes on every system the tests run on.
#[test]
fn every_stage_gives_the_golden_bytes() {
    let first = chain(
        "fx = [{ stage = \"highpass\", cutoff_hz = 150.0 },\
         { stage = \"ring_mod\", freq_hz = 90.0, wet = 0.3 },\
         { stage = \"chorus\", delay_ms = 12.0, depth_ms = 2.0, rate_hz = 0.8, wet = 0.5 },\
         { stage = \"reverb_small\", decay = 0.4, wet = 0.25 }]",
    )
    .unwrap();
    let second = chain(
        "fx = [{ stage = \"lowpass\", cutoff_hz = 3400.0, wet = 0.8 },\
         { stage = \"bitcrush\", bits = 9, downsample = 3, wet = 0.5 },\
         { stage = \"vocoder_light\", carrier_hz = 110.0, wet = 0.6 }]",
    )
    .unwrap();
    let made = apply(&first, &signal(), 24_000);
    // The tails of the chorus (50 ms) and the reverb (300 ms).
    assert_eq!(made.len(), 10_800);
    assert_eq!(
        hash(&made),
        "846718b3a82a7821063cfaa8142f80764ec0360d0d511ebd2c7b3d606a9c5000"
    );
    let made = apply(&second, &signal(), 24_000);
    assert_eq!(made.len(), 2400);
    assert_eq!(
        hash(&made),
        "e560c9561ddcf41a39f10f0785924a8a0724988bca7c83d2fbd9c1bddb909e1d"
    );
}

#[test]
fn an_empty_chain_passes_through_and_loud_input_stays_clamped() {
    assert_eq!(apply(&[], &signal(), 24_000), signal());
    let loud = vec![i16::MIN; 4800];
    let made = apply(
        &chain("fx = [{ stage = \"highpass\", cutoff_hz = 4000.0 }, { stage = \"reverb_small\", decay = 0.8 }]")
            .unwrap(),
        &loud,
        24_000,
    );
    assert_eq!(made.len(), 4800 + 7200);
    let wav = write_wav(24_000, &[1, -2, 3]);
    assert_eq!(apply_wav(&[], wav.clone()), wav);
    assert_eq!(read_wav(&wav), Some((24_000, vec![1, -2, 3])));
    assert_eq!(apply_wav(&[], b"ID3 mp3".to_vec()), b"ID3 mp3");
}

#[test]
fn anything_outside_the_closed_set_or_its_ranges_is_rejected() {
    for bad in [
        "fx = [{ stage = \"echo\" }]",
        "fx = [{ stage = \"plugin:/tmp/x.so\" }]",
        "fx = [{ stage = \"lowpass\", cutoff_hz = 1000.0, path = \"x\" }]",
        "fx = [{ stage = \"lowpass\", cutoff_hz = 10.0 }]",
        "fx = [{ stage = \"lowpass\", cutoff_hz = nan }]",
        "fx = [{ stage = \"lowpass\", cutoff_hz = 1000.0, wet = 1.5 }]",
        "fx = [{ stage = \"bitcrush\", bits = 2, downsample = 1 }]",
        "fx = [{ stage = \"ring_mod\", freq_hz = 90.0 }, { stage = \"ring_mod\", freq_hz = 90.0 },\
         { stage = \"ring_mod\", freq_hz = 90.0 }, { stage = \"ring_mod\", freq_hz = 90.0 },\
         { stage = \"ring_mod\", freq_hz = 90.0 }]",
    ] {
        assert!(chain(bad).is_err(), "{bad}");
    }
}

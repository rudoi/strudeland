//! Recordings decoded and converted to 44.1 kHz are what Chromium's `decodeAudioData` gives, bit
//! for bit. `tests/data/decoded.json` is written by `scripts/render/probes/decode.probe.ts`; a
//! case is a corpus recording, read with another sample rate in its header when it names one.

use std::path::Path;

use serde_json::Value;
use strudeland_engine::SampleBuffer;

/// FNV-1a (32-bit) over the samples' little-endian bytes.
fn fnv1a(samples: &[f32]) -> u32 {
    samples
        .iter()
        .flat_map(|x| x.to_le_bytes())
        .fold(2_166_136_261, |h, b| {
            (h ^ u32::from(b)).wrapping_mul(16_777_619)
        })
}

#[test]
fn recordings_decode_as_in_chromium() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(root.join("tests/data/decoded.json")).unwrap();
    let data: Value = serde_json::from_str(&text).unwrap();
    let cases = data["cases"].as_array().unwrap();
    assert!(cases.len() >= 10);
    for case in cases {
        let (stem, rate) = (case["stem"].as_str().unwrap(), case["rate"].as_u64());
        let path = root.join(format!("../../tests/render/corpus/recordings/{stem}.wav"));
        let mut bytes = std::fs::read(path).unwrap();
        if let Some(rate) = rate {
            bytes[24..28].copy_from_slice(&(rate as u32).to_le_bytes());
        }
        let buffer = SampleBuffer::from_wav(&bytes).unwrap();
        let want = case["channels"].as_array().unwrap();
        assert_eq!(buffer.channels().len(), want.len(), "{stem} {rate:?}");
        assert_eq!(buffer.frames() as u64, case["frames"].as_u64().unwrap());
        for (samples, want) in buffer.channels().iter().zip(want) {
            // The first samples say more than the hash when they differ.
            for (i, bits) in want["head"].as_array().unwrap().iter().enumerate() {
                let bits = bits.as_u64().unwrap() as u32;
                let (got, want) = (samples[i], f32::from_bits(bits));
                assert_eq!(got.to_bits(), bits, "{stem} {rate:?} {i}: {got} {want}");
            }
            let hash = u64::from(fnv1a(samples));
            assert_eq!(hash, want["fnv1a"].as_u64().unwrap(), "{stem} {rate:?}");
        }
    }
}

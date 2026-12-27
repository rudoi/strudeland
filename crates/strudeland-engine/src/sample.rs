// Port of Blink (Chromium 156.0.8078.4) media/base/audio_sample_types.h, platform/audio/audio_bus.cc.
// Copyright 2012 The Chromium Authors. BSD-3-Clause; see LICENSE-chromium.

//! The recordings a song plays, decoded as `decodeAudioData` does in a 44.1 kHz context: the
//! samples scaled to `f32` as Chromium scales them, both channels kept, another rate converted
//! by [`crate::resample`].
//!
//! The files a project offers are 16 or 24-bit integer or 32-bit float WAVs with one or two
//! channels. `strudeland-project`'s `playable_header` refuses the others before a song is
//! planned, and [`SampleBuffer::from_wav`] refuses them with the same words.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use crate::SAMPLE_RATE_F64;
use crate::chain::SourceKind;
use crate::coerce::js_to_number_full;
use crate::job::{JobError, SampleNames, SampleStems, Value};
use crate::jsmath;
use crate::params::{ControlError, SampleParams, VoiceParams, note_to_midi};
use crate::resample::{resample, resampled_frames};
use crate::reverb::js_round;
use crate::voice::sound_name;

const TAG_PCM: u16 = 1;
const TAG_FLOAT: u16 = 3;
/// An extensible header, whose sub-format GUID starts with the real tag.
const TAG_EXTENSIBLE: u16 = 0xfffe;
/// The sub-format GUID after the tag, for every plain wave format.
const SUBFORMAT_TAIL: [u8; 14] = [0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71];
/// The chunks looked at before `data`.
const MAX_CHUNKS: usize = 32;
/// The sample rates an `AudioBuffer` can have (`IsValidAudioBufferSampleRate`).
const SAMPLE_RATES: std::ops::RangeInclusive<u32> = 3000..=768_000;

/// Why a file cannot be decoded, in words that follow "cannot be read: ".
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SampleError(String);

/// An `AudioBuffer` at the engine's rate: one or two channels of `frames` samples.
#[derive(Debug, Clone)]
pub struct SampleBuffer {
    channels: Vec<Arc<[f32]>>,
    /// The channels back to front, made when a hap first plays the buffer with a negative speed.
    reversed: OnceLock<Vec<Arc<[f32]>>>,
}

impl SampleBuffer {
    /// A buffer of `channels`, which must be one or two of the same length.
    pub fn new(channels: Vec<Vec<f32>>) -> Result<SampleBuffer, SampleError> {
        let frames = channels.first().map_or(0, Vec::len);
        if !(1..=2).contains(&channels.len()) || channels.iter().any(|c| c.len() != frames) {
            return Err(SampleError("one or two channels of one length".into()));
        }
        Ok(SampleBuffer::of(
            channels.into_iter().map(Arc::from).collect(),
        ))
    }

    fn of(channels: Vec<Arc<[f32]>>) -> SampleBuffer {
        SampleBuffer {
            channels,
            reversed: OnceLock::new(),
        }
    }

    /// Decodes a WAV. A torn last frame is dropped. A file that holds fewer frames than its
    /// header promises is refused, unless the size is the placeholder of a recorder that never
    /// learned it, and so are float samples that are not finite: one would silence the mix.
    pub fn from_wav(bytes: &[u8]) -> Result<SampleBuffer, SampleError> {
        let wav = parse_wav(bytes).map_err(SampleError)?;
        let float = matches!(wav.format, Format::F32);
        if float && (0..wav.channels).any(|c| wav.channel(c).any(|s| !s.is_finite())) {
            return Err(SampleError(
                "the file has samples that are not finite numbers".into(),
            ));
        }
        let rate = f64::from(wav.sample_rate);
        let decoded = |c| -> Arc<[f32]> {
            if rate == SAMPLE_RATE_F64 {
                return wav.channel(c).collect();
            }
            let source: Vec<f32> = wav.channel(c).collect();
            resample(&source, rate, SAMPLE_RATE_F64).into()
        };
        Ok(SampleBuffer::of((0..wav.channels).map(decoded).collect()))
    }

    /// The bytes that decoding a file of `frames` frames at `sample_rate` keeps in memory.
    pub fn decoded_bytes(frames: u64, sample_rate: u32, channels: u16) -> u64 {
        let frames = usize::try_from(frames).unwrap_or(usize::MAX);
        let frames = resampled_frames(frames, f64::from(sample_rate), SAMPLE_RATE_F64);
        (frames as u64)
            .saturating_mul(u64::from(channels))
            .saturating_mul(4)
    }

    pub fn channels(&self) -> &[Arc<[f32]>] {
        &self.channels
    }

    /// The channels reversed, as superdough's `reverseBuffer` copies them (sampler.mjs:131): it
    /// passes the channel number as the start frame too, so the right channel begins a frame late
    /// and loses its last sample.
    pub fn reversed_channels(&self) -> &[Arc<[f32]>] {
        self.reversed.get_or_init(|| {
            self.channels
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let late = std::iter::repeat_n(0.0, i);
                    let reversed = late.chain(c.iter().rev().copied());
                    reversed.take(self.frames()).collect()
                })
                .collect()
        })
    }

    /// `AudioBuffer.length`.
    pub fn frames(&self) -> usize {
        self.channels[0].len()
    }

    /// `AudioBuffer.duration`, in seconds.
    pub fn duration(&self) -> f64 {
        self.frames() as f64 / SAMPLE_RATE_F64
    }
}

/// The decoded recordings of a render, by stem (the file name without `.wav`).
#[derive(Debug, Clone, Default)]
pub struct SampleBank(BTreeMap<String, Arc<SampleBuffer>>);

impl SampleBank {
    pub fn new() -> SampleBank {
        SampleBank::default()
    }

    pub fn insert(&mut self, stem: impl Into<String>, buffer: SampleBuffer) {
        self.0.insert(stem.into(), Arc::new(buffer));
    }

    pub fn get(&self, stem: &str) -> Option<&Arc<SampleBuffer>> {
        self.0.get(stem)
    }
}

/// The sounds a render plays from recordings, with the buffers of their stems.
#[derive(Debug, Clone, Default)]
pub struct Samples {
    names: SampleNames,
    bank: SampleBank,
}

impl Samples {
    /// The sounds `names` over `bank`, which must hold every stem they list.
    pub fn new(names: &SampleNames, bank: &SampleBank) -> Result<Samples, JobError> {
        for (name, stems) in names {
            if let Some(stem) = stems.lists().flatten().find(|s| bank.get(s).is_none()) {
                return Err(JobError::new(format!(
                    "samples.{name}: the recording '{stem}' is not loaded"
                )));
            }
        }
        Ok(Samples {
            names: names.clone(),
            bank: bank.clone(),
        })
    }

    pub fn names(&self) -> &SampleNames {
        &self.names
    }

    /// Whether the hap is a recording at `speed` 0, for which superdough builds no source.
    pub fn plays_nothing(&self, params: &VoiceParams) -> bool {
        params.sample.stopped
            && SourceKind::of(&sound_name(params.s.as_ref()), &self.names)
                == Some(SourceKind::Sample)
    }

    /// The buffer a hap of the sound `s` plays and the semitones it is moved by.
    pub fn pick(
        &self,
        s: &str,
        params: &VoiceParams,
    ) -> Result<Option<(&Arc<SampleBuffer>, f64)>, ControlError> {
        let Some(stems) = self.names.get(&s.to_lowercase()) else {
            return Ok(None);
        };
        let (stem, transpose) = pick_stem(stems, params)?;
        Ok(stem
            .and_then(|stem| self.bank.get(stem))
            .map(|b| (b, transpose)))
    }
}

/// superdough's `getCommonSampleInfo` (util.mjs:87): the stem a hap plays and how many semitones
/// it is moved. In a map by note the closest note plays, the first in the song's order when two
/// are equally close. `None` where `n` names no entry (it is infinite).
fn pick_stem<'a>(
    stems: &'a SampleStems,
    params: &VoiceParams,
) -> Result<(Option<&'a str>, f64), ControlError> {
    let midi = midi_of(params)?;
    let (list, transpose) = match stems {
        SampleStems::List(list) => (list, midi - 36.0),
        SampleStems::ByNote(notes) => {
            let mut closest: Option<(&Vec<String>, f64)> = None;
            for (note, list) in notes {
                let distance = note_to_midi(note)? - midi;
                if closest.is_none_or(|(_, best)| distance.abs() < best.abs()) {
                    closest = Some((list, distance));
                }
            }
            let Some((list, distance)) = closest else {
                return Ok((None, 0.0));
            };
            (list, -distance)
        }
    };
    let stem = sound_index(params.sample.n.as_ref(), list.len()).map(|i| list[i].as_str());
    Ok((stem, transpose))
}

/// `valueToMidi(value, 36)` (util.mjs:41): a numeric `freq`, else `note`, else C2.
fn midi_of(params: &VoiceParams) -> Result<f64, ControlError> {
    Ok(match (&params.freq, &params.note) {
        (Some(Value::Num(freq)), _) => {
            12.0 * libm::log(freq / 440.0) / std::f64::consts::LN_2 + 69.0
        }
        (_, Some(Value::Str(note))) => note_to_midi(note)?,
        (_, Some(Value::Num(note))) => *note,
        _ => 36.0,
    })
}

/// `getSoundIndex(n, count)` (util.mjs:72): rounded (halves up) and wrapped around both ends; 0
/// for what is not a number.
fn sound_index(n: Option<&Value>, count: usize) -> Option<usize> {
    let n = n.map_or(0.0, js_to_number_full);
    let n = if n.is_nan() { 0.0 } else { n };
    let count = count as f64;
    let index = ((js_round(n) % count) + count) % count;
    index.is_finite().then_some(index as usize)
}

/// How a hap plays its recording: superdough's `getSampleBufferSource`, on numbers.
pub struct Playback {
    /// `playbackRate.value`.
    pub rate: f64,
    pub reversed: bool,
}

impl SampleParams {
    /// The playback rate of `buffer` moved by `transpose` semitones.
    pub fn playback(&self, buffer: &SampleBuffer, transpose: f64) -> Playback {
        let rate = self.speed.abs() * jsmath::pow(2.0, transpose / 12.0);
        Playback {
            rate: if self.unit_is_cycles {
                rate * buffer.duration()
            } else {
                rate
            },
            reversed: self.speed < 0.0,
        }
    }
}

/// The audio of a WAV and how to read it.
struct Wav<'a> {
    format: Format,
    channels: usize,
    sample_rate: u32,
    /// Whole frames only.
    data: &'a [u8],
}

#[derive(Clone, Copy)]
enum Format {
    I16,
    I24,
    F32,
}

impl Format {
    fn bytes(self) -> usize {
        match self {
            Format::I16 => 2,
            Format::I24 => 3,
            Format::F32 => 4,
        }
    }

    /// One sample as Chromium's `f32`: integers are divided by the largest value of their sign
    /// (24 bits as the top of an `i32`), floats are copied and not clamped.
    fn decode(self, b: &[u8]) -> f32 {
        let scaled = |s: f32, min: f32, max: f32| s * (1.0 / if s < 0.0 { min } else { max });
        match self {
            Format::I16 => scaled(
                f32::from(i16::from_le_bytes([b[0], b[1]])),
                -f32::from(i16::MIN),
                f32::from(i16::MAX),
            ),
            Format::I24 => scaled(
                i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32,
                -(i32::MIN as f32),
                i32::MAX as f32,
            ),
            Format::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        }
    }
}

impl Wav<'_> {
    fn channel(&self, channel: usize) -> impl Iterator<Item = f32> {
        let bytes = self.format.bytes();
        self.data
            .chunks_exact(bytes * self.channels)
            .map(move |frame| self.format.decode(&frame[channel * bytes..]))
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn parse_wav(bytes: &[u8]) -> Result<Wav<'_>, String> {
    if bytes.get(0..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        return Err("not a RIFF/WAVE file".into());
    }
    let mut rest = &bytes[12..];
    let mut fmt: Option<&[u8]> = None;
    for _ in 0..MAX_CHUNKS {
        let Some((head, body)) = rest.split_at_checked(8) else {
            return Err("no data chunk".into());
        };
        let size = u32_at(head, 4) as usize;
        let chunk = &body[..size.min(body.len())];
        match &head[..4] {
            b"fmt " if size >= 16 => {
                if chunk.len() < 16 {
                    return Err("truncated fmt chunk".into());
                }
                fmt = Some(chunk);
            }
            b"data" => {
                // All ones: a size nobody filled in, so it promises nothing.
                let promised = if size == u32::MAX as usize { 0 } else { size };
                return playable(fmt.ok_or("no fmt chunk before data")?, chunk, promised);
            }
            _ => {}
        }
        rest = body.get(size + size % 2..).unwrap_or(&[]);
    }
    Err("too many chunks before data".into())
}

/// Checks the format, and that the `promised` bytes are there, as `playable_header` does.
fn playable<'a>(fmt: &[u8], data: &'a [u8], promised: usize) -> Result<Wav<'a>, String> {
    let mut tag = u16_at(fmt, 0);
    if tag == TAG_EXTENSIBLE
        && let Some(guid) = fmt.get(24..40)
        && guid[2..] == SUBFORMAT_TAIL
    {
        tag = u16_at(guid, 0);
    }
    let channels = u16_at(fmt, 2);
    let sample_rate = u32_at(fmt, 4);
    let bits = u16_at(fmt, 14);
    const USE: &str = "(use 16 or 24-bit integer or 32-bit float)";
    let format = match (tag, bits) {
        (TAG_PCM, 16) => Format::I16,
        (TAG_PCM, 24) => Format::I24,
        (TAG_FLOAT, 32) => Format::F32,
        (TAG_PCM, _) => return Err(format!("{bits}-bit integer samples {USE}")),
        (TAG_FLOAT, _) => return Err(format!("{bits}-bit float samples {USE}")),
        _ => return Err(format!("WAV format {tag} {USE}")),
    };
    if !(1..=2).contains(&channels) {
        return Err(format!("{channels} channels (use one or two)"));
    }
    if !SAMPLE_RATES.contains(&sample_rate) {
        return Err(format!(
            "a sample rate of {sample_rate} Hz (use 3000 to 768000 Hz)"
        ));
    }
    let channels = usize::from(channels);
    let block = channels * format.bytes();
    if usize::from(u16_at(fmt, 12)) != block {
        return Err("a frame size that does not match its format".into());
    }
    let frames = data.len() / block;
    if frames == 0 {
        return Err("no audio in the file".into());
    }
    if promised / block > frames {
        return Err(format!(
            "the file is cut off: {frames} of {} frames are there",
            promised / block
        ));
    }
    Ok(Wav {
        format,
        channels,
        sample_rate,
        data: &data[..frames * block],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::value_map;
    use crate::params::parse_voice_params;
    use serde_json::json;

    /// A WAV with one `fmt ` body and one `data` body, and `extra` chunks between them.
    fn wav(fmt: &[u8], extra: &[(&[u8; 4], &[u8])], data: &[u8]) -> Vec<u8> {
        let mut out = b"RIFF\0\0\0\0WAVE".to_vec();
        let chunks = [(b"fmt ", fmt)].into_iter().chain(extra.iter().copied());
        for (id, body) in chunks.chain([(b"data", data)]) {
            out.extend_from_slice(id);
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(body);
            if body.len() % 2 == 1 {
                out.push(0);
            }
        }
        out
    }

    fn fmt(tag: u16, channels: u16, rate: u32, bits: u16) -> Vec<u8> {
        let block = channels * (bits / 8);
        let mut out = Vec::new();
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate.wrapping_mul(u32::from(block))).to_le_bytes());
        out.extend_from_slice(&block.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out
    }

    fn bytes<const N: usize>(samples: &[[u8; N]]) -> Vec<u8> {
        samples.concat()
    }

    fn decoded(file: &[u8]) -> Vec<Vec<f32>> {
        let buffer = SampleBuffer::from_wav(file).unwrap();
        buffer.channels().iter().map(|c| c.to_vec()).collect()
    }

    fn refusal(file: &[u8]) -> String {
        SampleBuffer::from_wav(file).unwrap_err().to_string()
    }

    #[test]
    fn integers_are_scaled_by_the_largest_value_of_their_sign() {
        let data = bytes(&[i16::MIN, -1, 0, 1, i16::MAX].map(i16::to_le_bytes));
        assert_eq!(
            decoded(&wav(&fmt(1, 1, 44100, 16), &[], &data)),
            [[-1.0, -1.0 / 32768.0, 0.0, 1.0 / 32767.0, 1.0]]
        );
        let i24 = |s: i32| -> [u8; 3] { s.to_le_bytes()[..3].try_into().unwrap() };
        let data = bytes(&[-8_388_608, -1, 0, 1, 8_388_607].map(i24));
        let step = 1.0 / 8_388_608.0;
        assert_eq!(
            decoded(&wav(&fmt(1, 1, 44100, 24), &[], &data)),
            [[-1.0, -step, 0.0, step, 1.0 - step]]
        );
    }

    #[test]
    fn floats_are_copied_and_channels_kept_apart() {
        let data = bytes(&[0.5f32, -2.0, 3.5, 1e-40].map(f32::to_le_bytes));
        let file = wav(&fmt(3, 2, 44100, 32), &[], &data);
        assert_eq!(decoded(&file), [[0.5, 3.5], [-2.0, 1e-40]]);
        let buffer = SampleBuffer::from_wav(&file).unwrap();
        assert_eq!(buffer.frames(), 2);
        assert_eq!(buffer.duration(), 2.0 / 44100.0);
        assert_eq!(&*buffer.reversed_channels()[0], [3.5, 0.5]);
        assert_eq!(&*buffer.reversed_channels()[1], [0.0, 1e-40]);
    }

    #[test]
    fn an_extensible_header_is_read_through_its_sub_format() {
        let mut head = fmt(TAG_EXTENSIBLE, 1, 44100, 16);
        head.extend_from_slice(&[22, 0, 16, 0, 0, 0, 0, 0, 1, 0]);
        head.extend_from_slice(&SUBFORMAT_TAIL);
        assert_eq!(head.len(), 40);
        assert_eq!(decoded(&wav(&head, &[], &[0, 0x80])), [[-1.0]]);
        // A sub-format of its own is no wave format.
        head[39] = 0;
        assert!(refusal(&wav(&head, &[], &[0, 0x80])).starts_with("WAV format 65534 "));
    }

    #[test]
    fn other_chunks_a_size_nobody_wrote_and_a_torn_frame_are_fine() {
        let data = [0, 0x80, 0xff, 0x7f, 0x55];
        let mut file = wav(&fmt(1, 1, 44100, 16), &[(b"LIST", &[1, 2, 3])], &data);
        file.pop();
        assert_eq!(decoded(&file), [[-1.0, 1.0]]);
        // A recorder that never wrote the size.
        let size_at = file.len() - data.len() - 4;
        file[size_at..size_at + 4].fill(0xff);
        assert_eq!(decoded(&file), [[-1.0, 1.0]]);
    }

    #[test]
    fn decoded_bytes_are_known_before_decoding() {
        for (rate, channels) in [(3000, 1), (44100, 2), (48000, 2), (96000, 1)] {
            let file = wav(
                &fmt(1, channels, rate, 16),
                &[],
                &vec![0; usize::from(channels) * 2 * 1001],
            );
            let held: usize = decoded(&file).iter().map(|c| c.len() * 4).sum();
            assert_eq!(
                SampleBuffer::decoded_bytes(1001, rate, channels),
                held as u64,
                "{rate}"
            );
        }
    }

    #[test]
    fn a_file_that_is_cut_off_is_refused() {
        let file = wav(&fmt(1, 2, 44100, 16), &[], &[0; 40]);
        for (cut, frames) in [(1, 9), (4, 9), (14, 6), (39, 0)] {
            let reason = refusal(&file[..file.len() - cut]);
            let want = match frames {
                0 => "no audio in the file".to_string(),
                n => format!("the file is cut off: {n} of 10 frames are there"),
            };
            assert_eq!(reason, want, "{cut} bytes");
        }
    }

    #[test]
    fn samples_that_are_not_finite_are_refused() {
        for rate in [44100, 48000] {
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                let data = bytes(&[0.5, 0.5, 0.5, bad].map(f32::to_le_bytes));
                assert_eq!(
                    refusal(&wav(&fmt(3, 2, rate, 32), &[], &data)),
                    "the file has samples that are not finite numbers"
                );
            }
        }
    }

    #[test]
    fn what_a_project_refuses_is_refused_in_the_same_words() {
        const USE: &str = "(use 16 or 24-bit integer or 32-bit float)";
        let data = [0u8; 24];
        for (head, reason) in [
            (fmt(1, 1, 44100, 8), format!("8-bit integer samples {USE}")),
            (
                fmt(1, 1, 44100, 32),
                format!("32-bit integer samples {USE}"),
            ),
            (fmt(3, 1, 44100, 64), format!("64-bit float samples {USE}")),
            (fmt(7, 1, 44100, 16), format!("WAV format 7 {USE}")),
            (fmt(1, 3, 44100, 16), "3 channels (use one or two)".into()),
            (fmt(1, 0, 44100, 16), "0 channels (use one or two)".into()),
            (
                fmt(1, 1, 0, 16),
                "a sample rate of 0 Hz (use 3000 to 768000 Hz)".into(),
            ),
            (
                fmt(1, 1, 2999, 16),
                "a sample rate of 2999 Hz (use 3000 to 768000 Hz)".into(),
            ),
        ] {
            assert_eq!(refusal(&wav(&head, &[], &data)), reason);
        }
        let mut head = fmt(1, 2, 44100, 16);
        head[12] = 2;
        assert_eq!(
            refusal(&wav(&head, &[], &data)),
            "a frame size that does not match its format"
        );
        let good = fmt(1, 1, 44100, 16);
        assert_eq!(refusal(&wav(&good, &[], &[])), "no audio in the file");
        assert_eq!(refusal(b"not a wave"), "not a RIFF/WAVE file");
        let file = wav(&good, &[], &data);
        assert_eq!(refusal(&file[..20]), "truncated fmt chunk");
        assert_eq!(refusal(&file[..40]), "no data chunk");
        let many = [(b"LIST", &[][..]); MAX_CHUNKS];
        assert_eq!(
            refusal(&wav(&good, &many, &data)),
            "too many chunks before data"
        );
        let mut no_fmt = b"RIFF\0\0\0\0WAVE".to_vec();
        no_fmt.extend_from_slice(&file[36..]);
        assert_eq!(refusal(&no_fmt), "no fmt chunk before data");
    }

    #[test]
    fn a_buffer_has_one_or_two_channels_of_one_length() {
        assert!(SampleBuffer::new(vec![]).is_err());
        assert!(SampleBuffer::new(vec![vec![0.0], vec![]]).is_err());
        assert!(SampleBuffer::new(vec![vec![0.0]; 3]).is_err());
        assert_eq!(SampleBuffer::new(vec![vec![]]).unwrap().frames(), 0);
    }

    /// Two sounds: `take` is a list of three stems, `keys` a map with a tie at midi 38.
    fn samples() -> Samples {
        let list = |stems: &[&str]| stems.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let notes = vec![
            ("e2".to_string(), list(&["high"])),
            ("c2".to_string(), list(&["low", "low 2"])),
        ];
        let names = SampleNames::from([
            ("take".into(), SampleStems::List(list(&["a", "b", "c"]))),
            ("keys".into(), SampleStems::ByNote(notes)),
        ]);
        let mut bank = SampleBank::new();
        for (i, stem) in ["a", "b", "c", "high", "low", "low 2"].iter().enumerate() {
            let buffer = SampleBuffer::new(vec![vec![0.0; i + 1]]).unwrap();
            bank.insert(*stem, buffer);
        }
        Samples::new(&names, &bank).unwrap()
    }

    /// The length of the buffer that `v` plays, which tells the stems apart, and its transpose.
    fn picked(v: serde_json::Value) -> Option<(usize, f64)> {
        let params = parse_voice_params(&value_map(v), 1.0, 1.0).unwrap();
        let s = sound_name(params.s.as_ref());
        let samples = samples();
        let (buffer, transpose) = samples.pick(&s, &params).unwrap()?;
        Some((buffer.frames(), transpose))
    }

    #[test]
    fn n_rounds_and_wraps_around_the_stems() {
        for (n, frames) in [
            (json!(0), 1),
            (json!(2), 3),
            (json!(3), 1),
            (json!(-1), 3),
            (json!(-4), 3),
            (json!(0.5), 2),
            (json!(1.4999), 2),
            (json!(-0.5), 1),
            (json!(-0.6), 3),
            (json!("1"), 2),
            (json!("x"), 1),
            (json!(null), 1),
        ] {
            assert_eq!(
                picked(json!({ "s": "take", "n": n })),
                Some((frames, 0.0)),
                "{n}"
            );
        }
        assert_eq!(picked(json!({ "s": "TAKE" })), Some((1, 0.0)));
        let endless = json!({ "s": "take", "n": { "$num": "Infinity" } });
        assert_eq!(picked(endless), None);
    }

    #[test]
    fn a_note_transposes_a_list_from_c2() {
        let transpose = |v: serde_json::Value| picked(v).unwrap().1;
        assert_eq!(transpose(json!({ "s": "take", "note": 48 })), 12.0);
        assert_eq!(transpose(json!({ "s": "take", "note": "c3" })), 12.0);
        assert_eq!(transpose(json!({ "s": "take", "note": "c" })), 12.0);
        assert_eq!(transpose(json!({ "s": "take", "freq": 440 })), 33.0);
        // A frequency wins over a note, and one that is no number is not read.
        let both = json!({ "s": "take", "freq": 440, "note": 36 });
        assert_eq!(transpose(both), 33.0);
        let text = json!({ "s": "take", "freq": "440", "note": 37 });
        assert_eq!(transpose(text), 1.0);
        let params = parse_voice_params(&value_map(json!({ "note": "h2" })), 1.0, 1.0).unwrap();
        assert!(samples().pick("take", &params).is_err());
    }

    #[test]
    fn a_map_by_note_plays_the_closest_and_the_first_of_a_tie() {
        // c2 is 36 and e2 is 40; e2 comes first in the song.
        assert_eq!(picked(json!({ "s": "keys", "note": 38 })), Some((4, -2.0)));
        assert_eq!(picked(json!({ "s": "keys", "note": 37 })), Some((5, 1.0)));
        assert_eq!(picked(json!({ "s": "keys", "note": 52 })), Some((4, 12.0)));
        assert_eq!(
            picked(json!({ "s": "keys", "note": 36, "n": 3 })),
            Some((6, 0.0))
        );
        assert_eq!(picked(json!({ "s": "keys" })), Some((5, 0.0)));
    }

    #[test]
    fn every_stem_must_be_loaded() {
        let names = SampleNames::from([("take".into(), SampleStems::List(vec!["gone".into()]))]);
        let e = Samples::new(&names, &SampleBank::new()).unwrap_err();
        assert_eq!(
            e.to_string(),
            "samples.take: the recording 'gone' is not loaded"
        );
    }

    #[test]
    fn the_bank_finds_a_buffer_by_its_exact_stem() {
        let mut bank = SampleBank::new();
        bank.insert("My take", SampleBuffer::new(vec![vec![0.5]]).unwrap());
        assert_eq!(bank.get("My take").unwrap().frames(), 1);
        assert!(bank.get("my take").is_none());
    }
}

// Port of Blink (Chromium 156.0.8078.4) modules/webaudio/audio_buffer_source_handler.cc.
// Copyright 2012 The Chromium Authors. BSD-3-Clause; see LICENSE-chromium.

//! `AudioBufferSourceNode`: a buffer of one or two channels played at a rate, once or in a loop.
//! The recordings of a song and superdough's noise buffers both play through it.
//!
//! - The source starts on `TimeToSampleFrame(when, RoundUp)`. When the true start time lies before
//!   that frame (a negative `start_frame_offset`) the read index skips the fraction times the rate,
//!   which leaves it fractional.
//! - A quantum at rate exactly 1 with whole read index and loop points copies samples. Every
//!   other quantum interpolates linearly in double. In a loop the sample after the last one is
//!   the loop's first; at the end of a buffer without a loop the last two samples are extrapolated.
//! - Without a loop the source finishes in the quantum its read index passes the buffer's end.
//! - `playbackRate` and `detune` are k-rate and evaluated only in the quanta the source plays.
//!
//! Superdough plays a negative speed as a reversed copy, so the rate is never below 0 and the
//! handler's backwards branches are not ported. Neither is `start`'s duration argument.

use std::sync::Arc;

use crate::osc::{Input, Playing, Schedule, ScheduleError};
use crate::param::{Param, Rate};
use crate::{QUANTUM, SAMPLE_RATE_F64 as SR};

/// `kMaxRate`: the largest computed playback rate.
const MAX_RATE: f64 = 1024.0;

/// `TimeToSampleFrame(time, sr, kRoundToNearest)`, kept in `f64` as the read index is.
fn nearest_frame(time: f64) -> f64 {
    ((time * SR * 1024.0).round() / 1024.0).round()
}

/// `TimeToFloatingSampleFrame`: a time in frames, moved to a whole frame when it is within
/// rounding of one.
fn floating_frame(time: f64) -> f64 {
    let frame = time * SR;
    let round_frame = frame.round();
    let tolerance = round_frame.max(1.0) * (10.0 * f64::EPSILON);
    if (frame - round_frame).abs() <= tolerance {
        round_frame
    } else {
        frame
    }
}

/// `AudioBufferSourceHandler` over a buffer at the context's sample rate.
#[derive(Debug, Clone)]
pub struct BufferSource {
    channels: Vec<Arc<[f32]>>,
    pub playback_rate: Param,
    pub detune: Param,
    schedule: Schedule,
    looping: bool,
    /// `loopStart` and `loopEnd`, in seconds.
    loop_start: f64,
    loop_end: f64,
    /// The effective loop, in frames: the whole buffer without a loop.
    virtual_start_frame: f64,
    virtual_end_frame: f64,
    /// `virtual_read_index_`: the read position in the buffer.
    virtual_read_index: f64,
    detune_bufs: Vec<[f32; QUANTUM]>,
}

impl BufferSource {
    /// A source over `channels`, which have one length.
    pub fn new(channels: Vec<Arc<[f32]>>) -> BufferSource {
        debug_assert!(channels.iter().all(|c| c.len() == channels[0].len()));
        let param = |default| Param::new(default, -f32::MAX, f32::MAX, Rate::K);
        let mut source = BufferSource {
            channels,
            playback_rate: param(1.0),
            detune: param(0.0),
            schedule: Schedule::new(),
            looping: false,
            loop_start: 0.0,
            loop_end: 0.0,
            virtual_start_frame: 0.0,
            virtual_end_frame: 0.0,
            virtual_read_index: 0.0,
            detune_bufs: Vec::new(),
        };
        source.update_effective_loop_points();
        source
    }

    /// `loop = true` with `loopStart` and `loopEnd` in seconds (an end of 0 is the buffer's end).
    pub fn set_loop(&mut self, start: f64, end: f64) {
        self.looping = true;
        self.loop_start = start;
        self.loop_end = end;
        self.update_effective_loop_points();
    }

    /// `AudioBuffer.length`.
    fn length(&self) -> usize {
        self.channels.first().map_or(0, |c| c.len())
    }

    /// `AudioBuffer.duration`.
    fn duration(&self) -> f64 {
        self.length() as f64 / SR
    }

    /// The channel count of the output.
    #[cfg(test)]
    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }

    /// `start(when, offset)` at context frame `now`, `offset` in seconds of the buffer. The rate
    /// and the detune must be set before it: at exactly 1 and 0 the offset is rounded to a frame.
    pub fn start(&mut self, when: f64, offset: f64, now: u64) -> Result<(), ScheduleError> {
        if when.is_finite() && !offset.is_finite() {
            return Err(ScheduleError::NonFinite("start"));
        }
        let mut schedule = self.schedule.clone();
        schedule.start(when, now)?;
        if offset < 0.0 {
            return Err(ScheduleError::NegativeOffset(crate::js::number_to_string(
                offset,
            )));
        }
        self.schedule = schedule;
        let offset = offset.clamp(0.0, self.duration());
        self.virtual_read_index = if self.playback_rate.value() == 1.0 && self.detune.value() == 0.0
        {
            nearest_frame(offset)
        } else {
            offset * SR
        };
        Ok(())
    }

    /// `stop(when)`.
    pub fn stop(&mut self, when: f64) -> Result<(), ScheduleError> {
        self.schedule.stop(when)
    }

    #[cfg(test)]
    pub fn schedule(&self) -> &Schedule {
        &self.schedule
    }

    /// The channels it plays.
    #[cfg(test)]
    pub fn channels(&self) -> &[Arc<[f32]>] {
        &self.channels
    }

    /// The read position after the last processed quantum.
    #[cfg(test)]
    pub fn read_index(&self) -> f64 {
        self.virtual_read_index
    }

    /// `Process` for the quantum at `quantum_start` into `out`, which has a buffer per channel
    /// (overwritten; zero where the source is silent). `detune_input` is the connections of
    /// `detune`, pulled only when the source plays. Returns whether the output bus carries signal.
    pub fn process(
        &mut self,
        quantum_start: u64,
        out: &mut [[f32; QUANTUM]],
        detune_input: Option<Input>,
    ) -> bool {
        crate::voice::zero(out);
        let Some(playing) = self.schedule.update(quantum_start) else {
            return false;
        };
        let rate = self.compute_playback_rate(quantum_start, detune_input);
        self.render_from_buffer(out, playing, rate)
    }

    /// `ComputePlaybackRate`: the buffer has the context's rate, so its factor is 1.
    fn compute_playback_rate(&mut self, quantum_start: u64, detune_input: Option<Input>) -> f64 {
        let rate = f64::from(self.playback_rate.final_value(quantum_start, &[]));
        self.detune_bufs.clear();
        let connected = detune_input.is_some();
        if let Some(pull) = detune_input {
            pull(quantum_start, &mut self.detune_bufs);
        }
        let detune = self
            .detune
            .final_value_of_bufs(quantum_start, &self.detune_bufs, connected);
        let rate = rate * libm::pow(2.0, f64::from(detune / 1200.0));
        rate.clamp(-MAX_RATE, MAX_RATE)
    }

    /// `UpdateEffectiveLoopPoints`.
    fn update_effective_loop_points(&mut self) {
        let length = self.length() as f64;
        self.virtual_start_frame = 0.0;
        self.virtual_end_frame = length;
        if !self.looping {
            return;
        }
        let duration = self.duration();
        let start = self.loop_start.clamp(0.0, duration);
        let end = if self.loop_end == 0.0 {
            duration
        } else {
            self.loop_end.clamp(0.0, duration)
        };
        if start < end {
            if start > 0.0 {
                self.virtual_start_frame = floating_frame(start);
            }
            if end < duration {
                self.virtual_end_frame = floating_frame(end);
            }
        }
        if self.virtual_start_frame >= self.virtual_end_frame {
            self.virtual_start_frame = 0.0;
            self.virtual_end_frame = length;
        }
    }

    /// `RenderFromBuffer` into the zeroed `out`; returns whether the bus carries signal.
    fn render_from_buffer(
        &mut self,
        out: &mut [[f32; QUANTUM]],
        playing: Playing,
        rate: f64,
    ) -> bool {
        let length = self.length();
        let delta = self.virtual_end_frame - self.virtual_start_frame;
        // An empty buffer and a rate that is no number (0 times an infinite detune) have no
        // samples to read; Blink asserts they do not happen.
        if length == 0 || rate.is_nan() || rate.abs() > delta {
            return false;
        }
        debug_assert!(rate >= 0.0);
        let mut vri = self.virtual_read_index;
        if self.looping && vri >= self.virtual_end_frame {
            vri = self.virtual_start_frame.min((length - 1) as f64);
        }
        if playing.start_frame_offset < 0.0 && rate != 0.0 {
            vri += (playing.start_frame_offset * rate).abs();
        }
        if !self.looping && vri >= length as f64 {
            self.virtual_read_index = length as f64;
            self.schedule.finish();
            return true;
        }
        let frames = playing.offset..playing.offset + playing.frames;
        let whole = |x: f64| x == x.floor();
        self.virtual_read_index =
            if rate == 1.0 && whole(vri) && whole(delta) && whole(self.virtual_end_frame) {
                self.fast_path(out, frames, delta, vri)
            } else {
                self.interpolated_path(out, frames, delta, rate, vri)
            };
        true
    }

    /// `ProcessFastPath`: copies samples.
    fn fast_path(
        &mut self,
        out: &mut [[f32; QUANTUM]],
        frames: std::ops::Range<usize>,
        delta: f64,
        vri: f64,
    ) -> f64 {
        let (delta, end) = (delta as usize, self.virtual_end_frame as usize);
        let mut read = vri as usize;
        let mut write = frames.start;
        while write < frames.end {
            let n = end.saturating_sub(read).min(frames.end - write);
            for (out, channel) in out.iter_mut().zip(&self.channels) {
                out[write..write + n].copy_from_slice(&channel[read..read + n]);
            }
            write += n;
            read += n;
            if read >= end {
                if !self.looping {
                    self.schedule.finish();
                    return read.min(self.length()) as f64;
                }
                read = end - delta + (read - end) % delta;
            }
        }
        read as f64
    }

    /// `ProcessInterpolatedPath`: linear interpolation in double.
    fn interpolated_path(
        &mut self,
        out: &mut [[f32; QUANTUM]],
        frames: std::ops::Range<usize>,
        delta: f64,
        rate: f64,
        mut vri: f64,
    ) -> f64 {
        let (start, end) = (self.virtual_start_frame, self.virtual_end_frame);
        let length = self.length();
        for write in frames {
            let read = vri as usize;
            let factor = vri - read as f64;
            let mut read2 = read + 1;
            if self.looping && (read as f64) < end && read2 as f64 >= end {
                let wrapped = if delta >= 1.0 {
                    vri + 1.0 - delta
                } else if delta > 0.0 {
                    start + (vri + 1.0 - start) % delta
                } else {
                    start
                };
                read2 = if wrapped >= 0.0 { wrapped as usize } else { 0 };
            } else if read2 >= length {
                read2 = read;
            }
            let read = read.min(length - 1);
            let read2 = read2.min(length - 1);
            for (out, channel) in out.iter_mut().zip(&self.channels) {
                let sample = if read == read2 && read >= 1 {
                    let s1 = f64::from(channel[read - 1]);
                    let s2 = f64::from(channel[read]);
                    s2 + (s2 - s1) * factor
                } else {
                    let s1 = f64::from(channel[read]);
                    let s2 = f64::from(channel[read2]);
                    (1.0 - factor) * s1 + factor * s2
                };
                // `ClampTo<float>`: the extrapolation can pass the float range.
                out[write] = sample.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32;
            }
            vri += rate;
            if vri >= end {
                if !self.looping {
                    self.schedule.finish();
                    return vri.min(length as f64);
                }
                vri = end - delta + (vri - end) % delta;
            }
        }
        vri
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(n: usize) -> Arc<[f32]> {
        (0..n).map(|i| i as f32).collect()
    }

    fn source(n: usize, rate: f32) -> BufferSource {
        let mut s = BufferSource::new(vec![ramp(n)]);
        s.playback_rate.set_value(rate, 0).unwrap();
        s
    }

    fn run(s: &mut BufferSource, quanta: u64) -> Vec<f32> {
        let mut out = Vec::new();
        for q in 0..quanta {
            let mut buf = [[7.0; QUANTUM]];
            s.process(q * QUANTUM as u64, &mut buf, None);
            out.extend_from_slice(&buf[0]);
        }
        out
    }

    #[test]
    fn a_buffer_plays_once_and_finishes() {
        let mut s = source(200, 1.0);
        s.start(0.0, 0.0, 0).unwrap();
        let mut buf = [[7.0; QUANTUM]];
        assert!(s.process(0, &mut buf, None));
        assert!(!s.schedule().finished());
        assert!(s.process(128, &mut buf, None), "its last quantum");
        assert_eq!(buf[0][71], 199.0);
        assert!(buf[0][72..].iter().all(|x| *x == 0.0));
        assert!(s.schedule().finished());
        assert!(!s.process(256, &mut buf, None));
        // A buffer that ends with a quantum finishes in it.
        let mut s = source(128, 1.0);
        s.start(0.0, 0.0, 0).unwrap();
        s.process(0, &mut buf, None);
        assert!(s.schedule().finished());
    }

    #[test]
    fn a_rate_steps_through_the_buffer_and_extrapolates_its_end() {
        let mut s = source(100, 0.75);
        s.start(0.0, 0.0, 0).unwrap();
        let out = run(&mut s, 2);
        for (i, x) in out[..134].iter().enumerate() {
            // The last sample is 99; past it the line of the last two goes on.
            assert!((f64::from(*x) - i as f64 * 0.75).abs() < 1e-4, "{i}: {x}");
        }
        assert_eq!(out[134], 0.0);
        assert!(s.schedule().finished());
    }

    #[test]
    fn detune_bends_the_rate_and_is_pulled_only_while_playing() {
        let mut s = source(4000, 1.0);
        s.start(128.0 / SR, 0.0, 0).unwrap();
        let mut pulls = Vec::new();
        let mut buf = [[0.0; QUANTUM]];
        for q in 0..3 {
            let mut pull = |at: u64, bufs: &mut Vec<[f32; QUANTUM]>| {
                pulls.push(at);
                // Only the first frame counts.
                let mut cents = [0.0; QUANTUM];
                cents[0] = 1200.0;
                bufs.push(cents);
            };
            s.process(q * 128, &mut buf, Some(&mut pull));
        }
        assert_eq!(pulls, [128, 256]);
        assert_eq!(buf[0][0], 256.0);
        assert_eq!(buf[0][1], 258.0);
    }

    #[test]
    fn the_offset_is_rounded_to_a_frame_at_rate_one_only() {
        let offset = 10.4 / SR;
        let mut s = source(1000, 1.0);
        s.start(0.0, offset, 0).unwrap();
        assert_eq!(s.read_index(), 10.0);
        let mut s = source(1000, 1.5);
        s.start(0.0, offset, 0).unwrap();
        assert!((s.read_index() - 10.4).abs() < 1e-9);
        // A start past the end plays one silent quantum.
        let mut s = source(100, 1.0);
        s.start(0.0, 5.0, 0).unwrap();
        assert_eq!(s.read_index(), 100.0);
        assert!(run(&mut s, 1).iter().all(|x| *x == 0.0));
        assert!(s.schedule().finished());
    }

    #[test]
    fn a_start_between_frames_skips_by_the_rate() {
        let mut s = source(1000, 2.0);
        s.start(10.25 / SR, 0.0, 0).unwrap();
        let out = run(&mut s, 1);
        assert_eq!(out[10], 0.0);
        assert!((out[11] - 1.5).abs() < 1e-4, "{}", out[11]);
        assert!((out[12] - 3.5).abs() < 1e-4, "{}", out[12]);
    }

    #[test]
    fn a_loop_plays_up_to_it_and_then_stays_in_it() {
        let mut s = source(100, 1.0);
        s.set_loop(20.0 / SR, 30.0 / SR);
        s.start(0.0, 0.0, 0).unwrap();
        let out = run(&mut s, 1);
        for (i, x) in out.iter().enumerate() {
            let want = if i < 30 { i } else { 20 + (i - 30) % 10 };
            assert_eq!(*x, want as f32, "{i}");
        }
        // A start after the loop's end starts at its beginning.
        let mut s = source(100, 1.0);
        s.set_loop(20.0 / SR, 30.0 / SR);
        s.start(0.0, 50.0 / SR, 0).unwrap();
        assert_eq!(run(&mut s, 1)[0], 20.0);
    }

    #[test]
    fn a_loop_of_a_fraction_of_a_frame_interpolates_across_its_ends() {
        let mut s = source(100, 1.0);
        s.set_loop(20.25 / SR, 30.75 / SR);
        s.start(0.0, 20.0 / SR, 0).unwrap();
        let out = run(&mut s, 1);
        assert_eq!(
            out[..10],
            [20.0, 21.0, 22.0, 23.0, 24.0, 25.0, 26.0, 27.0, 28.0, 29.0]
        );
        assert_eq!(out[10], 30.0);
        // 31 is past the end by 0.25, so it is 20.5.
        assert!((out[11] - 20.5).abs() < 1e-4, "{}", out[11]);
    }

    #[test]
    fn loop_points_are_clamped_and_an_empty_loop_is_the_whole_buffer() {
        let frames = |start: f64, end: f64| {
            let mut s = source(100, 1.0);
            s.set_loop(start / SR, end / SR);
            (s.virtual_start_frame, s.virtual_end_frame)
        };
        assert_eq!(frames(0.0, 0.0), (0.0, 100.0));
        assert_eq!(frames(-5.0, 400.0), (0.0, 100.0));
        assert_eq!(frames(10.0, 0.0), (10.0, 100.0));
        assert_eq!(frames(30.0, 20.0), (0.0, 100.0));
        assert_eq!(frames(30.0, 30.0), (0.0, 100.0));
        assert_eq!(frames(10.0, 20.0), (10.0, 20.0));
    }

    #[test]
    fn a_rate_above_the_loop_is_silence_that_does_not_finish() {
        let mut s = source(100, 11.0);
        s.set_loop(20.0 / SR, 30.0 / SR);
        s.start(0.0, 0.0, 0).unwrap();
        let mut buf = [[7.0; QUANTUM]];
        assert!(!s.process(0, &mut buf, None));
        assert!(buf[0].iter().all(|x| *x == 0.0));
        assert!(!s.schedule().finished());
    }

    #[test]
    fn a_rate_of_zero_holds_a_sample_and_an_empty_buffer_is_silent() {
        let mut s = source(100, 0.0);
        s.start(0.0, 7.0 / SR, 0).unwrap();
        assert!(run(&mut s, 2).iter().all(|x| (*x - 7.0).abs() < 1e-6));
        assert!(!s.schedule().finished());
        let mut s = source(0, 1.0);
        s.set_loop(0.0, 1.0);
        s.start(0.0, 0.0, 0).unwrap();
        assert!(run(&mut s, 2).iter().all(|x| *x == 0.0));
    }

    #[test]
    fn two_channels_move_together() {
        let (left, right) = (ramp(500), ramp(500).iter().map(|x| -x).collect());
        let mut s = BufferSource::new(vec![left, right]);
        s.playback_rate.set_value(1.3, 0).unwrap();
        assert_eq!(s.channel_count(), 2);
        s.start(0.0, 0.0, 0).unwrap();
        let mut buf = [[0.0; QUANTUM]; 2];
        assert!(s.process(0, &mut buf, None));
        assert!(buf[0][100] > 100.0);
        for (l, r) in buf[0].iter().zip(&buf[1]) {
            assert_eq!(*l, -*r);
        }
    }

    #[test]
    fn start_refuses_what_the_node_refuses() {
        let mut s = source(10, 1.0);
        assert_eq!(
            s.start(0.0, f64::NAN, 0),
            Err(ScheduleError::NonFinite("start"))
        );
        assert!(matches!(
            s.start(-1.0, -1.0, 0),
            Err(ScheduleError::Negative("start", _))
        ));
        let e = s.start(0.0, -0.5, 0).unwrap_err().to_string();
        assert!(e.ends_with("The offset provided (-0.5) is less than the minimum bound (0)."));
        // A refused start leaves the node unscheduled.
        s.start(0.0, 0.0, 0).unwrap();
        assert!(matches!(
            s.start(0.0, 0.0, 0),
            Err(ScheduleError::State("start", _))
        ));
    }
}

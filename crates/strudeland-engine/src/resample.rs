// Port of Blink (Chromium 156.0.8078.4) media/base/sinc_resampler.cc, platform/audio/audio_bus.cc.
// Copyright 2012 The Chromium Authors. BSD-3-Clause; see LICENSE-chromium.

//! `media::SincResampler` as `AudioBus::TryCreateBySampleRateConverting` runs it when
//! `decodeAudioData` reads a file at another rate: one resampler per channel, fed 64 frames at a
//! time, which selects the 32-tap kernel.
//!
//! The output depends on the block structure, so it is kept: the read position is an `f64` that
//! grows by the ratio and has the block's length subtracted at every wrap (48 frames for the first
//! block, 64 after it). The kernels mix `f32` and `f64` where the C++ does, and the convolution
//! sums four `f32` lanes in the order of `Convolve_NEON`, which is what Chromium runs on Apple
//! Silicon; its `vmlaq_f32` rounds the product, so nothing here is a fused multiply-add. Chromium
//! flushes subnormal numbers to zero inside the loop; the port keeps them (they are below 1e-37).
//! `tests/decoded.rs` holds the result to Chromium's, bit for bit.

use std::f64::consts::PI;

/// `kMinKernelSize`, the kernel for fewer than 96 requested frames.
const KERNEL_SIZE: usize = 32;
/// `kKernelOffsetCount`.
const KERNEL_OFFSET_COUNT: usize = 32;
/// The frames per read `AudioBus::TryCreateBySampleRateConverting` asks for.
const REQUEST_FRAMES: usize = 64;
const INPUT_BUFFER_SIZE: usize = REQUEST_FRAMES + KERNEL_SIZE;
/// `r2_`, the middle of the first kernel.
const R2: usize = KERNEL_SIZE / 2;

/// The frames `frames` at `source_rate` become at `dest_rate`: truncated, as the C++ cast does.
pub fn resampled_frames(frames: usize, source_rate: f64, dest_rate: f64) -> usize {
    (frames as f64 / (source_rate / dest_rate)) as usize
}

/// One channel at `source_rate` converted to `dest_rate`. Equal rates copy the samples.
pub fn resample(source: &[f32], source_rate: f64, dest_rate: f64) -> Vec<f32> {
    if source_rate == dest_rate {
        return source.to_vec();
    }
    let ratio = source_rate / dest_rate;
    let mut out = vec![0.0; resampled_frames(source.len(), source_rate, dest_rate)];
    SincResampler::new(source, ratio).resample(&mut out);
    out
}

/// `SincScaleFactor` for the 32-tap kernel: the cutoff, a little below the lower Nyquist.
fn sinc_scale_factor(ratio: f64) -> f64 {
    (if ratio > 1.0 { 1.0 / ratio } else { 1.0 }) * 0.90
}

/// `InitializeKernel`: one windowed sinc per sub-frame offset from 0 to 1.
fn kernels(ratio: f64) -> Vec<[f32; KERNEL_SIZE]> {
    const ALPHA: f64 = 0.16;
    const A0: f64 = 0.5 * (1.0 - ALPHA);
    const A1: f64 = 0.5;
    const A2: f64 = 0.5 * ALPHA;
    let scale = sinc_scale_factor(ratio);
    (0..=KERNEL_OFFSET_COUNT)
        .map(|offset| {
            let subsample_offset = offset as f32 / KERNEL_OFFSET_COUNT as f32;
            std::array::from_fn(|i| {
                let from_middle = (i as i32 - R2 as i32) as f32 - subsample_offset;
                let pre_sinc = f64::from(std::f32::consts::PI * from_middle);
                let x = f64::from((i as f32 - subsample_offset) / KERNEL_SIZE as f32);
                let window =
                    (A0 - A1 * libm::cos(2.0 * PI * x) + A2 * libm::cos(4.0 * PI * x)) as f32;
                let sinc = if pre_sinc != 0.0 {
                    libm::sin(scale * pre_sinc) / pre_sinc
                } else {
                    scale
                };
                (f64::from(window) * sinc) as f32
            })
        })
        .collect()
}

/// `Convolve_NEON`: `input` with both kernels in four lanes, blended by `factor`, and the lanes
/// added in pairs.
fn convolve(
    input: &[f32; KERNEL_SIZE],
    k1: &[f32; KERNEL_SIZE],
    k2: &[f32; KERNEL_SIZE],
    factor: f64,
) -> f32 {
    let mut sums1 = [0.0f32; 4];
    let mut sums2 = [0.0f32; 4];
    for ((input, k1), k2) in input
        .chunks_exact(4)
        .zip(k1.chunks_exact(4))
        .zip(k2.chunks_exact(4))
    {
        for lane in 0..4 {
            sums1[lane] += input[lane] * k1[lane];
            sums2[lane] += input[lane] * k2[lane];
        }
    }
    let (left, right) = ((1.0 - factor) as f32, factor as f32);
    let sums: [f32; 4] = std::array::from_fn(|l| sums1[l] * left + sums2[l] * right);
    (sums[2] + sums[0]) + (sums[3] + sums[1])
}

/// `SincResampler` over a whole channel.
struct SincResampler<'a> {
    source: &'a [f32],
    /// Frames of `source` read so far.
    read: usize,
    ratio: f64,
    kernels: Vec<[f32; KERNEL_SIZE]>,
    input: [f32; INPUT_BUFFER_SIZE],
    /// `r0_`: where the next read goes. `r1_` is the start of the buffer.
    r0: usize,
    virtual_source_idx: f64,
}

impl<'a> SincResampler<'a> {
    fn new(source: &'a [f32], ratio: f64) -> SincResampler<'a> {
        SincResampler {
            source,
            read: 0,
            ratio,
            kernels: kernels(ratio),
            input: [0.0; INPUT_BUFFER_SIZE],
            r0: R2,
            virtual_source_idx: 0.0,
        }
    }

    /// The read callback into `r0_`: the next frames of the source, zeros past its end.
    fn read_block(&mut self) {
        let rest = &self.source[self.read..];
        let n = rest.len().min(REQUEST_FRAMES);
        let block = &mut self.input[self.r0..self.r0 + REQUEST_FRAMES];
        block[..n].copy_from_slice(&rest[..n]);
        block[n..].fill(0.0);
        self.read += n;
    }

    /// `Resample`, called once for the whole destination.
    fn resample(&mut self, out: &mut [f32]) {
        self.read_block();
        let mut out = out.iter_mut();
        loop {
            // `r4_ - r2_`: the frames before the buffer wraps.
            let block_size = (self.r0 + REQUEST_FRAMES - KERNEL_SIZE / 2 - R2) as f64;
            while self.virtual_source_idx < block_size {
                let Some(out) = out.next() else {
                    return;
                };
                let source_idx = self.virtual_source_idx as usize;
                let virtual_offset_idx =
                    (self.virtual_source_idx - source_idx as f64) * KERNEL_OFFSET_COUNT as f64;
                let offset_idx = virtual_offset_idx as usize;
                let input = self.input[source_idx..source_idx + KERNEL_SIZE]
                    .try_into()
                    .expect("the block ends a kernel before the buffer does");
                *out = convolve(
                    input,
                    &self.kernels[offset_idx],
                    &self.kernels[offset_idx + 1],
                    virtual_offset_idx - offset_idx as f64,
                );
                self.virtual_source_idx += self.ratio;
            }
            self.virtual_source_idx -= block_size;
            // `r3_` and `r4_` move to `r1_` and `r2_`.
            let r3 = self.r0 + REQUEST_FRAMES - KERNEL_SIZE;
            self.input.copy_within(r3..r3 + KERNEL_SIZE, 0);
            self.r0 = KERNEL_SIZE;
            self.read_block();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_rates_copy() {
        let source = [0.5, -0.25, 1.0e-40, 1.5];
        assert_eq!(resample(&source, 44100.0, 44100.0), source);
    }

    #[test]
    fn the_length_is_truncated() {
        assert_eq!(resampled_frames(48000, 48000.0, 44100.0), 44099);
        assert_eq!(resampled_frames(48001, 48000.0, 44100.0), 44100);
        assert_eq!(resampled_frames(1, 48000.0, 44100.0), 0);
        assert_eq!(resampled_frames(1, 8000.0, 44100.0), 5);
        for frames in [0, 1, 2, 47, 48, 49, 63, 64, 65, 500] {
            let source = vec![0.5; frames];
            for rate in [3000.0, 48000.0, 768_000.0] {
                let out = resample(&source, rate, 44100.0);
                assert_eq!(out.len(), resampled_frames(frames, rate, 44100.0));
            }
        }
    }

    #[test]
    fn a_constant_stays_constant_away_from_the_ends() {
        let out = resample(&[0.5; 2000], 48000.0, 44100.0);
        for (i, x) in out.iter().enumerate().skip(40).take(out.len() - 80) {
            assert!((x - 0.5).abs() < 1e-3, "{i}: {x}");
        }
        // The input before the start is silence.
        assert!(out[0] < 0.49);
    }
}

# How Chromium 156.0.8078.4 decodes and plays a WAV

Read from the source at the tag the engine already ports (`noise.rs`). Paths are Chromium paths.
Lines marked "inferred" were not confirmed in the source; the micro cases decide them.

## Decoding (`decodeAudioData`)

- 16-bit: `s * (1/32768)` for negative samples, `s * (1/32767)` otherwise, in `f32`
  (`media/base/audio_sample_types.h`, `To`).
- 24-bit: shifted left by 8 into `i32`, then the same rule for `i32`. Both scales round to 2^31 in
  `f32`, so it is `s / 2^23` (`media/filters/symphonia_decoder_bridge.rs`).
- 32-bit float: copied, not clamped. Inferred: the Symphonia crate does not clamp either.
- Channels are kept; there is no mono mix. Equal rates copy the samples.

## Resampling to 44.1 kHz

`AudioBus::TryCreateBySampleRateConverting` (`platform/audio/audio_bus.cc:629-735`) with
`media::SincResampler` (`media/base/sinc_resampler.cc`), a fresh one per channel.

- Destination frames: `(int)(frames / (source_rate / 44100.0))`, in `f64`, truncated. The planner
  uses the same `f64` expression in one TypeScript helper, and a test holds it to the decoder.
- `request_frames` 64 gives a 32-tap kernel with 32 sub-offsets (33 kernels), Blackman alpha 0.16.
  The kernel mixes `f32` and `f64`; keep the types as written.
- The first block is 48 frames, later ones 64. The read position is an `f64` that accumulates and
  has the block size subtracted, so the block structure must be ported to get the same values.
- Input past the end of the file reads as zero.
- Each output is a linear blend of two neighbouring kernels. On Apple Silicon Chromium runs
  `Convolve_NEON`: four `f32` lanes, summed at the end in a different order than `Convolve_C`.
  Port the lane order. Inferred: `vmlaq_f32` may be compiled to a fused multiply-add. The 48 kHz
  micro case tells.

## Playing (`AudioBufferSourceHandler`)

- The start frame is `ceil(when * rate)`. When the true start lies before it, the read index skips
  `|offset * playback rate|` source frames, so it becomes fractional.
- `start(when, offset)`: the offset is clamped to the buffer. With `playbackRate` 1 and `detune` 0
  at that moment the read index is rounded to a frame, otherwise it stays fractional.
- Rate per quantum: `buffer rate / context rate * playbackRate * fdlibm::pow(2, detune / 1200)`,
  clamped to +/-1024. Both params are k-rate.
- If the rate is larger than the loop span (the whole buffer without a loop) the quantum is silent
  and the source does not finish.
- Loop bounds may be fractional and are clamped to the buffer; `loopEnd` 0 means the end; an empty
  range falls back to the whole buffer. A read index before the loop plays up to it first.
- The copying path needs rate exactly 1 and an integer read index, loop length and loop end. All
  other cases interpolate linearly. In a loop the sample after the last is the loop start. At the
  last sample without a loop the value is extrapolated from the last two.
- Without a loop the source zeroes the rest of the quantum and finishes when the read index passes
  the end. It has no tail. Output has the buffer's channel count.

Consequence for chunk seams: two chunks that start the same take at different fractions of a frame
also interpolate differently, which changes the high frequencies a little as well as the timing.

## Not read

FFmpeg's WAV demuxer and the Symphonia PCM crate. They matter only for damaged or unusual headers.

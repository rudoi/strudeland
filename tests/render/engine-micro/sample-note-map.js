// Micro case: recordings by note. d3 is equally far from c3 and e3, so the first of the map plays,
// up two semitones; b2 is closest to c3; g3 takes e3 with an `n` that wraps around. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ keys: { c3: 'recording:long-take', e3: ['recording:mono-48k', 'recording:stereo-float'] } });

$: note("d3 b2 g3").s("keys").n("0 1 -1").clip(1)

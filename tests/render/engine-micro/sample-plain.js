// Micro case: a recording as it is, from an onset inside a quantum. Rate 1 and no detune copy
// samples; the sampler's own envelope (1 ms attack, sustain 1) opens it. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:long-take' });

$: s("[~ take]")

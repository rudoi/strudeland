// Micro case: slices with nothing in them. `speed(0)` plays nothing, the envelope of an `end` at the
// `begin` never opens, and an `end` before the `begin` stops the source before it starts. A short
// slice follows them. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:long-take' });

$: s("take take take take").begin(0.2).end("0.21 0.2 0.18 0.205").speed("0 1 1 1")

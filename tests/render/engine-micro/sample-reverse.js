// Micro case: a stereo recording backwards, at its own speed and at another one. `begin` counts
// from the end of the recording. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:stereo-float' });

$: s("take take").clip(1).speed("-1 -1.3").begin(0.1)

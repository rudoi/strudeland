// Micro case: a stereo recording of floats. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:stereo-float' });

$: s("take").clip(1)

// Micro case: a stereo recording through the panner, left and right of the centre. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:stereo-24' });

$: s("take take").clip(1).pan("0.2 0.9")

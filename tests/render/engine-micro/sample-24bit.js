// Micro case: a stereo 24-bit recording that ends inside its hap: the last sample is held in line
// with the one before it. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:stereo-24' });

$: s("take").begin(0.5).speed(1.3).clip(1)

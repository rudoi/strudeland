// Micro case: a mono 16-bit recording, from the middle and at another speed. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:long-take' });

$: s("take").begin(0.5).speed(1.01).clip(1)

// Micro case: a recording at 48 kHz, resampled to 44.1 kHz when it is decoded. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:mono-48k' });

$: s("take").clip(1)

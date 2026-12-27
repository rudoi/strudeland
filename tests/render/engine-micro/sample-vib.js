// Micro case: vibrato on a recording's detune, read once per quantum. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:long-take' });

$: s("take").clip(1).vib(8).vibmod(2)

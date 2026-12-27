// Micro case: a recording that loops between two points, at its own speed (whole frames, then
// points inside a frame) and at another one. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:long-take' });

$: s("take take take").loop(1).loopBegin("0.01 0.010001 0.01").loopEnd("0.02 0.0200013 0.02").begin("0.01 0.01 0.015").speed("1 1 1.3")

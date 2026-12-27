// Micro case: a filter envelope over a slice that is shorter than its hap: the source stops with
// the slice and the filter keeps the hap's length. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:long-take' });

$: s("take").begin(0.1).end(0.13).lpf(400).lpenv(4).lpattack(0.1).lpdecay(0.2).lpsustain(0.2).lpq(8)

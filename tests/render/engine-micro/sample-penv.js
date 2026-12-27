// Micro case: the pitch envelope on a recording's detune. It lasts as long as the slice, not the
// hap. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:long-take' });

$: s("take ~").begin(0.1).end(0.13).penv(12).pattack(0.05).pdecay(0.05).psustain(0.3)

// Micro case: a recording on orbit 2, ducked by a silent voice on orbit 1 at 0.25 s. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:long-take' });

$: s("take").clip(1).orbit(2)
$: s("~ one").gain(0).orbit(1).duckorbit(2).duckdepth(0.8).duckattack(0.15)

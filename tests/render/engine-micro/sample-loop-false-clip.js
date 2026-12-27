// Micro case: what decides how long a recording lasts. `loop(0)` does not loop, but it makes the
// recording last as long as its hap, and so do `clip` and `release`. The haps last 0.05 s; in each
// pair the first slice is shorter (0.02 s) and the second longer (0.15 s), so an end taken from the
// slice is heard in both. The last part has `loop(0)` and `clip` together. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:long-take' });

$: s("[take take] ~ ~ ~ ~").begin(0.2).end("[0.20333 0.225]!5").loop(0)
$: s("~ [take take] ~ ~ ~").begin(0.2).end("[0.20333 0.225]!5").clip(0.5)
$: s("~ ~ [take take] ~ ~").begin(0.2).end("[0.20333 0.225]!5").release(0.03)
$: s("~ ~ ~ [take take] ~").begin(0.2).end("[0.20333 0.225]!5").loop(0).clip(1.05)

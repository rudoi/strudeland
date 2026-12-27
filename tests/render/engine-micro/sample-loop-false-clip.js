// Micro case: what decides how long a recording lasts. `loop(0)` does not loop, but it makes the
// recording last as long as its hap, and so do `clip` and `release`. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:long-take' });

$: s("take take take").begin(0.2).end(0.21).loop("0 ~ ~").clip("~ 0.5 ~").release("~ ~ 0.05")

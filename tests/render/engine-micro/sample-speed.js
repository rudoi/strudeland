// Micro case: a recording faster and slower than it was made, so every sample is interpolated.
// `clip` ends each at its hap. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:long-take' });

$: s("take take").clip(1).speed("1.5 0.7")

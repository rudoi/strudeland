// Micro case: `nudge` moves the start of the recording and nothing else: its envelope stays at the
// onset. Before the envelope begins the gain is 1, so a negative nudge is heard. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:long-take' });

$: s("~ take ~ take").nudge("0 0.0213 0 -0.0117").clip(1)

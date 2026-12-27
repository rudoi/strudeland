// Micro case: `unit("c")` multiplies the speed by the length of the recording in seconds. One 0.5 s
// bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:long-take' });

$: s("take take").unit("c").speed("0.5 -0.3").clip(1)

// Micro case: two slices of a recording. Without `clip`, `loop` or `release` each lasts as long as
// its slice (0.03 and 0.0072 of 6 s), whatever the hap's length; an offset at rate 1 is rounded to
// a frame. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:long-take' });

$: s("take take").begin("0.1 0.50001").end("0.13 0.50721")

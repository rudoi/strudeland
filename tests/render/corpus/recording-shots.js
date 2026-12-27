// Corpus fixture: project recordings as one-shots, one orbit each: stereo, speed, backwards, 48 kHz,
// 24-bit, and short slices into a delay and a room.
const meta = {
  title: 'recording-shots',
  bpm: 120,
  meter: '4/4',
};
samples({
  chord: 'recording:stereo-float',
  sweep: 'recording:mono-48k',
  soft: 'recording:stereo-24',
  take: 'recording:long-take',
});

$: s("chord ~").gain(0.4).orbit(2)
$: s("~ chord").speed("<1.5 0.75>").clip(1).gain(0.4).orbit(3)
$: s("~ chord ~ ~").speed("<-1 -1.3>").gain(0.4).orbit(4)
$: s("~ ~ sweep ~").clip(1).gain(0.3).orbit(5)
$: s("soft*2").gain(1).pan("0.3 0.7").orbit(6)
$: s("~ take ~ take").begin("0.3 0.5").end("0.33 0.53").gain(0.4)
  .delay(0.3).delaytime(0.2).delayfeedback(0.3).room(0.3).roomsize(1).orbit(7)

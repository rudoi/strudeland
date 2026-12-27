// Corpus fixture: a recording whose pitch moves (an envelope and a vibrato) across every seam, and
// one with a phaser that `nudge` starts just after the first seam and just before the second. At
// 7/8 and 148 bpm a bar is not a whole number of frames. Only recordings play, so both sides of a
// seam are equal.
const meta = {
  title: 'recording-moved',
  bpm: 148,
  meter: '7/8',
};
samples({ take: 'recording:long-take' });

$: s("take").slow(4).late(3.37).penv(5).pattack(0.6).pdecay(1.5).vib(6).vibmod(0.3).gain(0.4)
$: s("take").slow(4).nudge("<0 0.03!11 -0.05!8>").phaser(2).gain(0.3)

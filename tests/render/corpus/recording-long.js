// Corpus fixture: a recording longer than a bar, off the bar grid, that sounds across every seam.
// At 7/8 and 148 bpm a bar is not a whole number of frames, so each chunk starts at another
// fraction of a frame. Nothing else plays: another sound may differ a little between the chunks.
const meta = {
  title: 'recording-long',
  bpm: 148,
  meter: '7/8',
};
samples({ take: 'recording:long-take' });

$: s("take").slow(5).late(0.37)

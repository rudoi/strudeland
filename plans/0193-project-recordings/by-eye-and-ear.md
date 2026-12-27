# Checks for eye and ear

Tests use fakes for the audio, so these points need a person, a window and sound. Use a debug build
of this branch and a copy of a project with a take of 20 seconds or more. Never use the installed or
running app for this.

1. Write `samples({ guitar: 'recording:<stem>' })` and `s('guitar').slow(16).clip(1.05)` in a song
   and press play. After a short silence the take starts complete, on the first beat, at the right
   pitch. Note how long the silence is: nothing on screen says that a take is loading.
2. Start the app again, press play and at once stop. The song does not start.
   Then play it and stop in the middle of a long recording: it falls silent at once, without a click,
   and the next play does not lay a second one over it. A song that reaches its end rings out.
3. While the song plays, replace the WAV with an edited one and evaluate. The old take sounds until
   the new one takes over, without a gap or a click.
4. Play a memo from the list, then record a short take with the song as backing. Both sound as
   before, and the guitar is in the backing.
5. Set `meta.engine: 'rust'` in the song. The guitar is silent and the status bar names the skipped
   sound.
6. Export the real song of the measurement (112 bars, 7/8) and compare it with an export from before
   the review fixes. From bar 37, where the second chunk begins, the drums and the pad sound slightly
   different: their notes now start at another place in a render block. Listen to bars 35 to 44. Levels
   and times are the same, the change from bar 36 to 37 must not be audible as a cut, and the largest
   difference measured there is in bar 42. The guitar sounds as before.
7. After the installation, in the installed app: export that song once under a new file name. The export
   finishes without a refusal, and the guitar comes in at its bars.

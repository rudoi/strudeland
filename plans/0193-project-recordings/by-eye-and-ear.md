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

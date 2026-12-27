import * as codemirror from '@strudel/codemirror';
import * as core from '@strudel/core';
import * as draw from '@strudel/draw';
import * as mini from '@strudel/mini';
import * as tonal from '@strudel/tonal';
import * as webaudio from '@strudel/webaudio';
import { registerSynthSounds, registerZZFXSounds } from 'superdough';
import { registerInstrumentOperation } from './instruments';
import { recordingScope, type RecordingSource } from './recordings';
import { song } from './song';

/** Offline subset of @strudel/repl's prebake. Runs once, before the first evaluate. With
 *  `recordings`, songs can load recordings of their project through `samples`. */
export async function prebake(recordings?: RecordingSource): Promise<void> {
  await core.evalScope(
    core,
    mini,
    tonal,
    webaudio, // also re-exports all of superdough
    draw,
    codemirror, // provides sliderWithID and registers the widget methods
    { song },
    // After webaudio, whose `samples` and `getDuration` it wraps.
    ...(recordings ? [recordingScope(recordings, webaudio)] : []),
  );
  registerInstrumentOperation();
  registerSynthSounds();
  registerZZFXSounds();
}

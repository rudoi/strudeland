// Micro case: a recording with a gain into the delay and the reverb of its own orbit. The room is as
// short as in `reverb-room-send`: with one of 1 s every sound, a sawtooth too, is about -135 dB from
// Chromium, because the engine sums the impulse response in another order. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:long-take' });

$: s("take ~").begin(0.1).end(0.12).gain(0.7).delay(0.5).delaytime(0.11).delayfeedback(0.4).room(0.4).roomsize(0.1).orbit(3)

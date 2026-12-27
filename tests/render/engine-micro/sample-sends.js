// Micro case: a recording with a gain into the delay and the reverb of its own orbit. The room is as
// short as in `reverb-room-send`, because a longer one differs more from Chromium whatever plays: with
// `roomsize(1)` this case measured -135.7 dB and a sawtooth -134.6 dB. `dry(0)` leaves two inputs in
// the orbit's sum, so Chromium renders it the same way every time. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:long-take' });

$: s("take ~").begin(0.1).end(0.12).gain(0.7).delay(0.5).delaytime(0.11).delayfeedback(0.4).room(0.4).roomsize(0.1).dry(0).orbit(3)

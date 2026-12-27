// Micro case: a stereo recording sent to a bus, which the `bus` sound plays. Its own path is
// silent. One 0.5 s bar.
const meta = { bpm: 240, meter: '2/4', sections: [{ name: 'a', bars: 1 }] };
samples({ take: 'recording:stereo-float' });

$: s("take ~").clip(1).bus(1).busgain(0.7).dry(0)
$: s("bus ~").n(1)

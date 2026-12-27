//! Voices that play recordings, on synthetic buffers: how long they last, what plays nothing, and
//! the errors. The audio itself is held to Chromium by the `sample-*` micro cases.

use serde_json::{Value, json};
use strudeland_engine::{EngineJob, Rendered, SampleBank, SampleBuffer, render};

const SR: f64 = 44100.0;

/// A second of 1.0 in `dc` and a second whose first half is 0.5 and second half 1.0 in `step`.
fn bank() -> SampleBank {
    let mut bank = SampleBank::new();
    let buffer = |f: fn(usize) -> f32| {
        SampleBuffer::new(vec![(0..44100).map(f).collect()]).expect("one channel")
    };
    bank.insert("dc", buffer(|_| 1.0));
    bank.insert("step", buffer(|i| if i < 22050 { 0.5 } else { 1.0 }));
    bank
}

/// The job of one hap of `value` at 0.1 s that lasts 0.2 s, in a render of 1.5 s.
fn job(mut value: Value) -> EngineJob {
    value
        .as_object_mut()
        .unwrap()
        .entry("s")
        .or_insert(json!("dc"));
    let v = json!({
        "schema": 2, "sampleRate": 44100, "frames": 66150, "seed": 0, "cps": 0.5,
        "channels": { "count": 2, "multiChannelOrbits": false },
        "orbits": [{ "orbit": 1, "channels": [0, 1] }],
        "samples": { "dc": ["dc"], "step": ["step"] },
        "pauses": [{
            "suspendSec": 0,
            "haps": [{ "t": 0.1, "duration": 0.2, "cycle": 0, "v": 0, "event": 0 }]
        }],
        "values": [value]
    });
    EngineJob::from_json(&v.to_string()).unwrap()
}

fn play(value: Value) -> Rendered {
    let r = render(&job(value), &bank()).unwrap();
    assert!(r.unsupported.is_empty(), "{:?}", r.unsupported);
    r
}

/// When `value` is first and last heard, in seconds; `None` when it is silent.
fn span(value: Value) -> Option<(f64, f64)> {
    let r = play(value);
    assert_eq!(r.errors, []);
    let left = &r.channels[0];
    let first = left.iter().position(|x| *x != 0.0)?;
    let last = left.iter().rposition(|x| *x != 0.0)?;
    Some((first as f64 / SR, last as f64 / SR))
}

fn assert_ends(value: Value, want: f64) {
    let (start, end) = span(value.clone()).expect("it sounds");
    assert!((start - 0.1).abs() < 0.001, "{value}: starts at {start}");
    assert!(
        (end - want).abs() < 0.001,
        "{value}: ends at {end}, not {want}"
    );
}

#[test]
fn a_recording_lasts_as_long_as_its_slice_or_its_hap() {
    // The whole second from 0.1 s: the buffer ends before the release does.
    assert_ends(json!({}), 1.1);
    // A slice of 0.3 s, then the default release of 0.01 s.
    assert_ends(json!({ "begin": 0.2, "end": 0.5 }), 0.41);
    assert_ends(json!({ "begin": 0.2, "end": 0.5, "speed": 2 }), 0.26);
    assert_ends(json!({ "begin": 0.2, "end": 0.5, "speed": -2 }), 0.26);
    assert_ends(json!({ "begin": 0.2, "end": 0.5, "note": 48 }), 0.26);
    // Any of these three, unless it is null, makes it last as long as the hap.
    assert_ends(json!({ "clip": 1 }), 0.31);
    assert_ends(json!({ "loop": 0 }), 0.31);
    assert_ends(json!({ "release": 0.1 }), 0.4);
    let nulls = json!({ "clip": null, "loop": null, "release": null });
    assert_ends(nulls, 1.1);
    // The buffer can end first; only a loop goes on.
    assert_ends(json!({ "clip": 1, "begin": 0.9 }), 0.2);
    assert_ends(json!({ "clip": 1, "begin": 0.9, "loop": 0 }), 0.2);
    assert_ends(json!({ "clip": 1, "begin": 0.9, "loop": 1 }), 0.31);
}

#[test]
fn the_chain_keeps_the_length_of_the_hap() {
    // The slice lasts until 1.1 s, but the fade of `FXrelease` starts with the end of the hap.
    assert_ends(json!({ "FXrelease": 0.1 }), 0.4);
}

#[test]
fn a_silent_hap_is_no_error() {
    assert_eq!(span(json!({ "speed": 0 })), None);
    assert_eq!(span(json!({ "speed": 0, "loop": 1 })), None);
    assert_eq!(span(json!({ "begin": 0.5, "end": 0.4 })), None);
    // The envelope of an empty slice never leaves 0.
    assert_eq!(span(json!({ "begin": 0.5, "end": 0.5 })), None);
}

#[test]
fn a_negative_speed_reads_the_recording_from_its_end() {
    let at = |v: Value, sec: f64| play(v).channels[0][(sec * SR) as usize];
    let first = at(json!({ "s": "step" }), 0.2);
    let last = at(json!({ "s": "step" }), 0.9);
    assert!((last / first - 2.0).abs() < 1e-6);
    assert_eq!(at(json!({ "s": "step", "speed": -1 }), 0.2), last);
    assert_eq!(at(json!({ "s": "step", "speed": -1 }), 0.9), first);
    assert_eq!(
        at(json!({ "s": "step", "speed": -1, "begin": 0.5 }), 0.2),
        first
    );
}

#[test]
fn nudge_moves_the_source_and_not_its_envelope() {
    let (start, end) = span(json!({ "clip": 1, "nudge": 0.05 })).unwrap();
    assert!((start - 0.15).abs() < 0.001 && (end - 0.31).abs() < 0.001);
    let (start, end) = span(json!({ "clip": 1, "nudge": -0.05 })).unwrap();
    assert!((start - 0.05).abs() < 0.001 && (end - 0.31).abs() < 0.001);
}

#[test]
fn numbers_the_sampler_cannot_use_are_errors_of_the_hap() {
    for (value, want) in [
        (json!({ "speed": { "$num": "Infinity" } }), "TypeError"),
        (json!({ "speed": "fast" }), "TypeError"),
        (
            json!({ "loop": 1, "loopEnd": { "$num": "NaN" } }),
            "TypeError",
        ),
        (json!({ "begin": -0.1 }), "RangeError"),
        (json!({ "nudge": -1 }), "RangeError"),
        (json!({ "note": "h2" }), "not a note"),
    ] {
        let r = play(value.clone());
        assert_eq!(r.errors.len(), 1, "{value}");
        assert!(
            r.errors[0].message.contains(want),
            "{value}: {:?}",
            r.errors
        );
        assert!(r.channels[0].iter().all(|x| *x == 0.0), "{value}");
    }
}

#[test]
fn a_recording_that_is_not_loaded_is_a_job_error() {
    let e = render(&job(json!({})), &SampleBank::new()).unwrap_err();
    assert_eq!(
        e.to_string(),
        "samples.dc: the recording 'dc' is not loaded"
    );
}

#[test]
fn cut_is_refused_for_a_recording_only() {
    let r = render(&job(json!({ "cut": 1 })), &bank()).unwrap();
    assert_eq!(r.unsupported.len(), 1);
    assert_eq!(r.unsupported[0].keys, ["cut"]);
    let r = render(&job(json!({ "s": "sine", "cut": 1 })), &bank()).unwrap();
    assert!(r.unsupported.is_empty());
}

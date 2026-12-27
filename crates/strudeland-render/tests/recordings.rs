//! Songs that play their project's recordings, through the whole export: the audio of mixes, stems
//! and loop presets, a moved project, and what a missing or changed file leaves behind.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::float_wav;
use serde_json::Value;
use strudeland_engine::SampleBuffer;
use strudeland_engine::wav::{read_f32, write_f32};
use strudeland_host::{Layout, LengthRequest};
use strudeland_project::{Project, ProjectSnapshot, RecordingSnapshot};
use strudeland_render::export::{
    Destination, Event, Finished, Kind, RealPipeline, ReplacePolicy, Request, prepare,
};
use strudeland_render::testing::lcg_noise;
use strudeland_render::{ExportPreset, Progress, RenderError, StemGrouping};

/// A bar at 120 bpm in 4/4.
const BAR: usize = 88_200;
/// The level a mono recording plays at in both channels: superdough's default gain, with no pan.
const LEVEL: f64 = 0.8;

const LENGTH_1: LengthRequest = LengthRequest::Length { bars: 1 };
const CLIP: LengthRequest = LengthRequest::Clip { loops: None };

/// A one-bar song that plays the recording `take` once.
const ONE_TAKE: &str = "const meta = { bpm: 120, meter: '4/4' };
samples({ take: 'recording:take' });
$: s('take')";

/// An intro bar and two looped bars. The take starts in the middle of the last bar.
const LOOPED: &str = r#"const meta = { bpm: 120, meter: '4/4', sections: [
  { name: 'intro', bars: 1 },
  { name: 'body', bars: 2, loop: true },
] };
samples({ take: 'recording:take' });
$: song(meta, { intro: s('~'), body: s("<~ [~ take]>") });"#;

/// Noise of its own for every `seed`, so no two takes are alike.
fn take(seed: u32, frames: usize) -> Vec<f32> {
    lcg_noise(seed, frames, 0.5).remove(0)
}

struct Fixture {
    tmp: tempfile::TempDir,
    project: Project,
}

impl Fixture {
    fn new() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let project = Project::create(&tmp.path().join("project"), "test").unwrap();
        // So that a test sees whether an export created it.
        fs::remove_dir(project.root().join("renders")).unwrap();
        Fixture { tmp, project }
    }

    /// Writes `recordings/<stem>.wav`, mono at 44.1 kHz.
    fn record(&self, stem: &str, samples: &[f32]) {
        let mut bytes = Vec::new();
        write_f32(&mut bytes, &[samples.to_vec()], 44_100).unwrap();
        fs::write(self.project.recording_wav_path(stem), bytes).unwrap();
    }

    fn renders(&self) -> PathBuf {
        self.project.root().join("renders")
    }

    fn export(
        &self,
        code: &str,
        length: LengthRequest,
        what: What,
    ) -> Result<Finished, RenderError> {
        export(
            &self.project,
            self.project.snapshot().unwrap(),
            code,
            length,
            what,
            &|_| {},
        )
    }

    /// The channels of each file of a mix, in publish order.
    fn mix(
        &self,
        code: &str,
        length: LengthRequest,
        preset: Option<ExportPreset>,
    ) -> Vec<Vec<Vec<f32>>> {
        let finished = self.export(code, length, What::Mix(preset)).unwrap();
        let Finished::Mix { files, .. } = finished else {
            panic!("not a mix");
        };
        files.iter().map(|file| channels(&file.path)).collect()
    }
}

#[derive(Clone, Copy, Debug)]
enum What {
    Mix(Option<ExportPreset>),
    Stems(StemGrouping),
}

/// Exports `code` as `songs/main.js` of `project` into its `renders/`.
fn export(
    project: &Project,
    snapshot: ProjectSnapshot,
    code: &str,
    length: LengthRequest,
    what: What,
    progress: &dyn Fn(Progress),
) -> Result<Finished, RenderError> {
    let request = Request {
        song: project.root().join("songs/main.js"),
        length,
        kind: match what {
            What::Mix(preset) => Kind::Mix {
                preset,
                output: float_wav(),
            },
            What::Stems(grouping) => Kind::Stems { grouping },
        },
        jobs: Some(2),
        plan_timeout: None,
    };
    prepare(request, Destination::project(project.clone()))
        .unwrap()
        .run(
            &mut RealPipeline,
            code,
            ReplacePolicy::Always,
            None,
            snapshot,
            &|event| {
                if let Event::Pipeline(p) = event {
                    progress(p);
                }
            },
        )
        .map_err(|e| (*e.source).into())
}

fn channels(path: &Path) -> Vec<Vec<f32>> {
    let wav = read_f32(&fs::read(path).unwrap()).unwrap();
    assert_eq!((wav.sample_rate, wav.channels.len()), (44_100, 2));
    wav.channels
}

/// The largest difference between `channel` from `at` on and `take` at [`LEVEL`]. The sampler's
/// fades at both ends of the take are left out.
fn difference(channel: &[f32], at: usize, take: &[f32]) -> f64 {
    const FADE: usize = 600;
    let span = FADE..take.len() - FADE;
    channel[at..][span.clone()]
        .iter()
        .zip(&take[span])
        .map(|(&out, &x)| (f64::from(out) - f64::from(x) * LEVEL).abs())
        .fold(0.0, f64::max)
}

/// Where `a` and `b` differ the most, and by how much.
fn largest_difference(a: &[f32], b: &[f32]) -> (usize, f32) {
    let differences = a.iter().zip(b).map(|(x, y)| (x - y).abs()).enumerate();
    differences.max_by(|x, y| x.1.total_cmp(&y.1)).unwrap()
}

#[track_caller]
fn assert_plays(channels: &[Vec<f32>], at: usize, take: &[f32]) {
    for channel in channels {
        let d = difference(channel, at, take);
        assert!(d < 1e-5, "the take is not at frame {at}: off by {d}");
    }
}

#[track_caller]
fn assert_silent(channels: &[Vec<f32>], range: std::ops::Range<usize>) {
    for channel in channels {
        assert!(
            channel[range.clone()].iter().all(|&x| x == 0.0),
            "{range:?}"
        );
    }
}

/// The message of a refused export.
fn refusal(result: Result<Finished, RenderError>) -> String {
    match result {
        Err(e) => e.to_string(),
        Ok(done) => panic!("exported {done:?}"),
    }
}

#[test]
fn a_mix_holds_the_whole_take_across_the_chunks() {
    let f = Fixture::new();
    // Longer than two bars, so it sounds across chunk seams.
    let long = take(1, 200_000);
    f.record("take", &long);
    let code = ONE_TAKE.replace("s('take')", "s('take').slow(3)");
    let chunks = std::cell::Cell::new(0);
    let snapshot = f.project.snapshot().unwrap();
    let length = LengthRequest::Length { bars: 24 };
    let mix = What::Mix(None);
    let Finished::Mix { files, .. } = export(&f.project, snapshot, &code, length, mix, &|p| {
        if let Progress::Planned { chunks: n } = p {
            chunks.set(n);
        }
    })
    .unwrap() else {
        panic!("not a mix");
    };
    assert!(chunks.get() >= 2, "{} chunks", chunks.get());
    let out = channels(&files[0].path);
    for bar in (0..24).step_by(3) {
        assert_plays(&out, bar * BAR, &long);
        assert_silent(&out, bar * BAR + long.len() + 1_000..(bar + 3) * BAR);
    }
}

/// A take on every bar line that a chunk can begin at, moved by `nudge` in both directions. Its
/// first frames come before the seam when it is negative. Every bar is compared with the second
/// one, which is far from any seam: the envelope starts at the note, so an early take dips there.
#[test]
fn a_nudged_take_on_a_seam_keeps_its_attack() {
    let f = Fixture::new();
    let sound = take(12, 60_000);
    f.record("take", &sound);
    for (nudge, frames) in [(-0.02, -882), (-0.5, -22_050), (0.02, 882)] {
        // A bar of silence first, so that the first take is whole too.
        let code = ONE_TAKE.replace("s('take')", &format!("s(\"<~ take!100>\").nudge({nudge})"));
        let out = f
            .mix(&code, LengthRequest::Length { bars: 24 }, None)
            .remove(0);
        // A note on the first frame of a render quantum plays one frame later, as bar 16 does here.
        let start = |bar: usize| {
            let note = bar * BAR;
            (note + usize::from(note.is_multiple_of(128)))
                .checked_add_signed(frames)
                .unwrap()
        };
        for channel in &out {
            let of = |bar: usize| &channel[start(bar)..start(bar) + sound.len()];
            // Before the note the take plays at its level from its first frame.
            for (i, (&x, &y)) in of(2).iter().zip(&sound).take(800).enumerate() {
                let off = (f64::from(x) - f64::from(y) * LEVEL).abs();
                assert!(
                    nudge > 0.0 || off < 1e-5,
                    "{nudge}: frame {i} is off by {off}"
                );
            }
            for bar in 1..23 {
                let off = largest_difference(of(2), of(bar)).1;
                assert!(off < 1e-5, "{nudge}: bar {bar} is off by {off}");
            }
        }
    }
}

/// Bars `from` to 21 of `code`, in more than one chunk and with every modulator connected.
fn from_bar(f: &Fixture, code: &str, from: usize) -> Vec<Vec<f32>> {
    let length = LengthRequest::Window {
        from_bar: from as u32,
        to_bar: 21,
        layout: Layout::Linear,
    };
    let seams = std::cell::RefCell::new(0);
    let snapshot = f.project.snapshot().unwrap();
    let mix = What::Mix(None);
    let Finished::Mix {
        files, warnings, ..
    } = export(&f.project, snapshot, code, length, mix, &|p| {
        if let Progress::Planned { chunks } = p {
            *seams.borrow_mut() = chunks - 1;
        }
    })
    .unwrap()
    else {
        panic!("not a mix");
    };
    // A modulator the engine cannot connect is one, and then the case tests nothing.
    let other = warnings.iter().find(|w| !w.starts_with("loudness off"));
    assert_eq!(other, None, "{code}");
    assert!(*seams.borrow() >= 1, "no seam from bar {from}");
    channels(&files[0].path)
}

/// Every value the engine reads once per block, on a take that sounds across the seams. The same
/// bars are rendered in two windows whose chunks begin at other bars, so a value that depended on
/// where its chunk begins would show.
#[test]
fn a_take_whose_pitch_or_tone_moves_is_the_same_in_every_chunk() {
    const FROM: usize = 5;
    // Every control, and a moved start for the ones that change where the take is read.
    let mut cases: Vec<(&str, &str)> = [
        ".lpf(500).lpenv(4).lpattack(1).lpdecay(1)",
        ".lpf(900).lprate(3).lpdepth(2).ftype('ladder')",
        ".hpf(200).hpenv(3).hpattack(1)",
        ".tremolo(3).tremolodepth(0.8)",
        ".phaser(2)",
        ".phaser(2).FX(phaser(3))",
        ".compressor(-20)",
        ".coarse(5)",
        // A recording's own pitch has no target, but its vibrato has.
        ".vib(5).lfo({ c: 'vib', r: 3, da: 2 })",
        ".vib(5).env({ c: 'vibmod', a: 0.5, d: 1, s: 0.3, da: 0.5 })",
        ".lfo({ c: 'gain', r: 3, da: 0.2 })",
        // No delay here: a chunk renders its echoes from -60 dB on, whatever the sound.
        ".room(0.5).size(2).phaser(2)",
    ]
    .map(|controls| (controls, ""))
    .to_vec();
    for controls in [
        "",
        ".penv(12).pattack(0.4).pdecay(1.5)",
        ".vib(5).vibmod(1)",
        ".speed(1.37).detune(0.3)",
    ] {
        cases.extend(["", ".nudge(-0.03)", ".nudge(0.03)"].map(|nudge| (controls, nudge)));
    }
    let next = AtomicUsize::new(0);
    let jumps = Mutex::new(Vec::new());
    let work = || {
        // Its own, as every export of a project goes to the same file.
        let f = Fixture::new();
        f.record("take", &take(13, 200_000));
        while let Some((controls, nudge)) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
            // 7/8 at 148 bpm: a bar is no whole number of frames.
            let code = format!(
                "const meta = {{ bpm: 148, meter: '7/8' }};
samples({{ take: 'recording:take' }});
$: s('take').slow(3).late(1){controls}{nudge}"
            );
            let whole = from_bar(&f, &code, 0);
            let part = from_bar(&f, &code, FROM);
            let start = (FROM as f64 * 3.5 * 60.0 / 148.0 * 44_100.0).round() as usize;
            for (a, b) in whole.iter().zip(&part) {
                let (at, worst) = largest_difference(&a[start..], b);
                assert!(b.iter().any(|x| x.abs() > 0.05), "{controls}: silent");
                if worst >= 1e-5 {
                    let jump = format!("{controls}{nudge}: {worst} at frame {at}");
                    jumps.lock().unwrap().push(jump);
                }
            }
        }
    };
    std::thread::scope(|scope| {
        scope.spawn(work);
        work();
    });
    let jumps = jumps.into_inner().unwrap();
    assert!(jumps.is_empty(), "{jumps:#?}");
}

/// At this tempo the note at bar 7 is exactly on a render quantum of the song, where the LFOs once
/// began a quantum later in the chunk that starts at bar 9.
#[test]
fn the_lfos_of_a_take_on_a_render_quantum_begin_together_in_every_chunk() {
    let f = Fixture::new();
    f.record("take", &take(13, 200_000));
    let code = "const meta = { bpm: 163, meter: '4/4' };
samples({ take: 'recording:take' });
$: s('take').slow(16).late(7).tremolo(3).phaser(2).tremolodepth(0.8)";
    let (whole, part) = (from_bar(&f, code, 0), from_bar(&f, code, 1));
    let start = (4.0_f64 * 60.0 / 163.0 * 44_100.0).round() as usize;
    for (a, b) in whole.iter().zip(&part) {
        let (at, worst) = largest_difference(&a[start..], b);
        assert!(worst < 1e-5, "off by {worst} at frame {at}");
        assert!(b.iter().any(|x| x.abs() > 0.05), "silent");
    }
}

/// Rounding once put these starts a hair before the song: the engine refused the note, and the
/// export was done without the take.
#[test]
fn a_take_nudged_back_to_the_start_of_the_song_plays() {
    let f = Fixture::new();
    let sound = take(14, 60_000);
    f.record("take", &sound);
    // Up to the note, where the envelope starts, the take plays at its level.
    for (pattern, note) in [
        ("slow(4).late(0.035).nudge(-0.07)", 3_087),
        ("slow(4).late(0.5).nudge(-1)", 44_100),
        ("slow(4).late(0.5).nudge(-1).vib(5)", 44_100),
    ] {
        let code = ONE_TAKE.replace("s('take')", &format!("s('take').{pattern}"));
        let out = f.mix(&code, LENGTH_1, None).remove(0);
        assert!(out[0][..note].iter().any(|x| x.abs() > 0.1), "{code}");
        if !pattern.contains("vib") {
            let pairs = out[0].iter().zip(&sound).take(note - 10);
            let off = pairs.map(|(&x, &y)| (f64::from(x) - f64::from(y) * LEVEL).abs());
            assert!(off.fold(0.0, f64::max) < 1e-5, "{code}");
        }
    }
}

#[test]
fn a_moved_project_renders_the_same_audio() {
    let mut f = Fixture::new();
    let sound = take(2, 30_000);
    f.record("take", &sound);
    let before = f.mix(ONE_TAKE, LENGTH_1, None);
    let moved = f.tmp.path().join("elsewhere");
    fs::rename(f.project.root(), &moved).unwrap();
    f.project = Project::open(&moved).unwrap();
    fs::remove_dir_all(f.renders()).unwrap();
    let after = f.mix(ONE_TAKE, LENGTH_1, None);
    assert_plays(&after[0], 0, &sound);
    assert!(before == after, "the move changed the audio");
}

#[test]
fn projects_with_the_same_stem_play_their_own_take() {
    let (a, b) = (Fixture::new(), Fixture::new());
    let (sound_a, sound_b) = (take(3, 30_000), take(4, 30_000));
    a.record("take", &sound_a);
    b.record("take", &sound_b);
    let out_a = a.mix(ONE_TAKE, LENGTH_1, None).remove(0);
    let out_b = b.mix(ONE_TAKE, LENGTH_1, None).remove(0);
    assert_plays(&out_a, 0, &sound_a);
    assert_plays(&out_b, 0, &sound_b);
    // The two are far enough apart for the check to tell them.
    assert!(difference(&out_a[0], 0, &sound_b) > 0.1);
}

const EVERY_EXPORT: [What; 7] = [
    What::Mix(None),
    What::Mix(Some(ExportPreset::OneShot)),
    What::Mix(Some(ExportPreset::TaggedLoop)),
    What::Mix(Some(ExportPreset::IntroLoop)),
    What::Mix(Some(ExportPreset::FoldedLoop)),
    What::Stems(StemGrouping::Orbit),
    What::Stems(StemGrouping::Instrument),
];

#[test]
fn a_missing_recording_is_named_and_leaves_no_file() {
    let f = Fixture::new();
    f.record("another", &take(5, 1_000));
    for what in EVERY_EXPORT {
        assert_eq!(
            refusal(f.export(LOOPED, CLIP, what)),
            "eval: recording 'take' not found: this project has no recordings/take.wav",
            "{what:?}"
        );
        assert!(!f.renders().exists(), "{what:?}");
    }
}

#[test]
fn an_unreadable_recording_gives_its_reason() {
    let f = Fixture::new();
    fs::write(f.project.recording_wav_path("take"), b"not a wave").unwrap();
    assert_eq!(
        refusal(f.export(ONE_TAKE, LENGTH_1, What::Mix(None))),
        "eval: recording 'take' cannot be read: not a RIFF/WAVE file"
    );
    assert!(!f.renders().exists());
}

#[test]
fn a_refused_recording_is_named_as_its_bank_names_it() {
    let f = Fixture::new();
    f.record("take", &take(6, 1_000));
    // The engine refuses the duck before it joins the bank and the sound to one name.
    for (name, sound) in [("take", "s('take')"), ("vox_take", "s('take').bank('vox')")] {
        let code = format!(
            "const meta = {{ bpm: 120, meter: '4/4' }};
samples({{ {name}: 'recording:take' }});
$: {sound}.orbit(1).duckorbit(1).duckdepth(-0.5)"
        );
        let message = refusal(f.export(&code, LENGTH_1, What::Mix(None)));
        let start = format!("the recording '{name}' cannot be played in bar 1: ");
        assert!(message.contains(&start), "{message}");
        assert!(!f.renders().exists(), "{name}");
    }
}

#[test]
fn a_take_that_is_cut_off_or_holds_no_numbers_is_refused_by_name() {
    let f = Fixture::new();
    f.record("take", &take(14, 10_000));
    let path = f.project.recording_wav_path("take");
    let whole = fs::read(&path).unwrap();
    fs::write(&path, &whole[..whole.len() - 4 * 4_000]).unwrap();
    let mut silencing = take(14, 10_000);
    silencing[5_000] = f32::NAN;
    f.record("nan", &silencing);
    for what in EVERY_EXPORT {
        assert_eq!(
            refusal(f.export(LOOPED, CLIP, what)),
            "eval: recording 'take' cannot be read: the file is cut off: 6000 of 10000 frames \
             are there",
            "{what:?}"
        );
        assert_eq!(
            refusal(f.export(
                &LOOPED.replace("recording:take", "recording:nan"),
                CLIP,
                what
            )),
            "recording 'nan' cannot be read: the file has samples that are not finite numbers",
            "{what:?}"
        );
        assert!(!f.renders().exists(), "{what:?}");
    }
}

#[cfg(unix)]
#[test]
fn an_unreadable_folder_stops_only_songs_that_name_a_recording() {
    let f = Fixture::new();
    let folder = f.project.root().join("recordings");
    let elsewhere = f.tmp.path().join("elsewhere");
    f.record("take", &take(11, 2_000));
    fs::rename(&folder, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &folder).unwrap();
    for what in EVERY_EXPORT {
        assert_eq!(
            refusal(f.export(LOOPED, CLIP, what)),
            "eval: recordings: the project's recordings folder cannot be read: \
             path \"recordings/\" is outside the project's songs folder",
            "{what:?}"
        );
        assert!(!f.renders().exists(), "{what:?}");
    }
    let plain = LOOPED
        .replace("samples({ take: 'recording:take' });\n", "")
        .replace("take", "sine");
    for what in EVERY_EXPORT {
        match f.export(&plain, CLIP, what).unwrap() {
            Finished::Mix { files, .. } => {
                let out = channels(&files[0].path);
                assert!(out[0].iter().any(|x| x.abs() > 0.01), "{what:?}");
            }
            Finished::Stems { export, .. } => {
                assert!(export.files.len() > 2, "{what:?}");
                fs::remove_dir_all(export.directory).unwrap();
            }
        }
    }
}

#[test]
fn a_recording_that_changes_after_planning_leaves_no_file() {
    for gone in [false, true] {
        for what in EVERY_EXPORT {
            let f = Fixture::new();
            f.record("take", &take(6, 2_000));
            let steps = std::cell::Cell::new(0);
            let snapshot = f.project.snapshot().unwrap();
            let result = export(&f.project, snapshot, LOOPED, CLIP, what, &|p| {
                steps.set(steps.get() + 1);
                assert!(matches!(p, Progress::Planned { .. }), "{p:?}");
                if gone {
                    fs::remove_file(f.project.recording_wav_path("take")).unwrap();
                } else {
                    f.record("take", &take(7, 3_000));
                }
            });
            assert_eq!(
                refusal(result),
                "recording 'take' changed while rendering, render again",
                "{what:?}"
            );
            assert_eq!(steps.get(), 1);
            assert!(!f.renders().exists(), "{what:?}");
        }
    }
}

#[test]
fn a_song_outside_a_project_gets_its_own_message() {
    let f = Fixture::new();
    let outside = ProjectSnapshot::default();
    let mix = What::Mix(None);
    assert_eq!(
        refusal(export(
            &f.project,
            outside,
            ONE_TAKE,
            LENGTH_1,
            mix,
            &|_| {}
        )),
        "eval: recording 'take': this song is not in a project, so it has no recordings folder"
    );
    // A project without recordings is another case.
    fs::remove_dir_all(f.project.root().join("recordings")).unwrap();
    assert_eq!(
        refusal(f.export(ONE_TAKE, LENGTH_1, mix)),
        "eval: recording 'take' not found: this project has no recordings/take.wav"
    );
}

#[test]
fn the_takes_of_one_sound_share_an_instrument_stem() {
    let f = Fixture::new();
    let (first, second) = (take(8, 30_000), take(9, 30_000));
    f.record("first", &first);
    f.record("second", &second);
    let code = r#"const meta = { bpm: 120, meter: '4/4' };
samples({ take: ['recording:first', 'recording:second'] });
$: s("take:0 take:1");
$: s('sine').freq(200).gain(0.1).orbit(2)"#;
    let instrument = What::Stems(StemGrouping::Instrument);
    let Finished::Stems { export, .. } = f.export(code, LENGTH_1, instrument).unwrap() else {
        panic!("not a stem set");
    };
    let manifest = fs::read(export.directory.join("stems.json")).unwrap();
    let manifest: Value = serde_json::from_slice(&manifest).unwrap();
    let instruments: Vec<(&str, &str)> = manifest["stems"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|stem| stem["kind"] == "instrument")
        .map(|stem| (stem["id"].as_str().unwrap(), stem["file"].as_str().unwrap()))
        .collect();
    let [("sine", _), ("take", file)] = instruments[..] else {
        panic!("{instruments:?}");
    };
    let stem = channels(&export.directory.join(file));
    assert_plays(&stem, 0, &first);
    assert_plays(&stem, BAR / 2, &second);
    // The stem holds the takes alone.
    assert_silent(&stem, 31_000..BAR / 2);
}

#[test]
fn an_intro_loop_carries_a_take_over_both_seams() {
    let f = Fixture::new();
    // It starts half a bar before the loop ends and rings on for more than half a bar.
    let long = take(10, 100_000);
    f.record("take", &long);
    let files = f.mix(LOOPED, CLIP, Some(ExportPreset::IntroLoop));
    let [opening, repeat] = &files[..] else {
        panic!("{} files", files.len());
    };
    assert_eq!(opening[0].len(), 3 * BAR);
    assert_eq!(repeat[0].len(), 2 * BAR);
    let playback: Vec<Vec<f32>> = opening
        .iter()
        .zip(repeat)
        .map(|(first, again)| [&first[..], again, again].concat())
        .collect();
    let onset = 2 * BAR + BAR / 2;
    // Nothing before the first take.
    assert_silent(&playback, 0..onset);
    // The first one sounds from the opening into the loop, the second from the loop into itself.
    assert_plays(&playback, onset, &long);
    assert_plays(&playback, onset + 2 * BAR, &long);
    assert_silent(&playback, onset + long.len() + 1_000..onset + 2 * BAR);

    // The one-file preset has the same opening and repeat.
    let tagged = f
        .mix(LOOPED, CLIP, Some(ExportPreset::TaggedLoop))
        .remove(0);
    assert_plays(&tagged, onset, &long);
    let end = tagged[0].len();
    assert_eq!(end, 5 * BAR);
    let looped: Vec<Vec<f32>> = tagged
        .iter()
        .map(|channel| [&channel[..], &channel[end - 2 * BAR..]].concat())
        .collect();
    assert_plays(&looped, onset + 2 * BAR, &long);

    // The folded one starts with the loop.
    let folded = f
        .mix(LOOPED, CLIP, Some(ExportPreset::FoldedLoop))
        .remove(0);
    assert_eq!(folded[0].len(), 4 * BAR);
    assert_plays(&folded, BAR + BAR / 2, &long);
}

/// A WAV with one `fmt ` chunk and `data` bytes of audio.
fn wav_of(tag: u16, channels: u16, rate: u32, bits: u16, block_align: u16, data: usize) -> Vec<u8> {
    let mut bytes = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0".to_vec();
    bytes.extend(tag.to_le_bytes());
    bytes.extend(channels.to_le_bytes());
    bytes.extend(rate.to_le_bytes());
    bytes.extend([0; 4]);
    bytes.extend(block_align.to_le_bytes());
    bytes.extend(bits.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(u32::try_from(data).unwrap().to_le_bytes());
    bytes.resize(bytes.len() + data, 0);
    bytes
}

/// The project reads the header before a song is planned and the engine decodes the file after it:
/// two readers, which must take the same files and refuse the others in the same words.
#[test]
fn the_project_and_the_engine_take_the_same_files() {
    let good = wav_of(1, 1, 44_100, 16, 2, 24);
    let mut no_fmt = good[..12].to_vec();
    no_fmt.extend_from_slice(&good[36..]);
    let mut many_chunks = good[..36].to_vec();
    for _ in 0..40 {
        many_chunks.extend(b"LIST\0\0\0\0");
    }
    many_chunks.extend_from_slice(&good[36..]);
    let torn = wav_of(1, 2, 44_100, 16, 4, 21);
    let mut cut = wav_of(1, 2, 44_100, 16, 4, 24);
    cut.truncate(cut.len() - 3);
    let mut unknown_size = cut.clone();
    unknown_size[40..44].fill(0xff);
    let files = [
        ("16-bit", good.clone(), true),
        ("24-bit", wav_of(1, 2, 44_100, 24, 6, 24), true),
        ("float", wav_of(3, 1, 44_100, 32, 4, 24), true),
        ("torn", torn, true),
        ("unknown size", unknown_size, true),
        ("cut off", cut, false),
        ("8-bit", wav_of(1, 1, 44_100, 8, 1, 24), false),
        ("32-bit", wav_of(1, 1, 44_100, 32, 4, 24), false),
        ("double", wav_of(3, 1, 44_100, 64, 8, 24), false),
        ("mu-law", wav_of(7, 1, 44_100, 16, 2, 24), false),
        ("three channels", wav_of(1, 3, 44_100, 16, 6, 24), false),
        ("no channels", wav_of(1, 0, 44_100, 16, 0, 24), false),
        ("slow", wav_of(1, 1, 2_999, 16, 2, 24), false),
        ("fast", wav_of(1, 1, 768_001, 16, 2, 24), false),
        ("frame size", wav_of(1, 2, 44_100, 16, 2, 24), false),
        ("empty", wav_of(1, 1, 44_100, 16, 2, 0), false),
        ("text", b"not a wave".to_vec(), false),
        ("cut in fmt", good[..20].to_vec(), false),
        ("cut before data", good[..40].to_vec(), false),
        ("no fmt", no_fmt, false),
        ("many chunks", many_chunks, false),
    ];
    let dir = tempfile::tempdir().unwrap();
    for (stem, bytes, _) in &files {
        fs::write(dir.path().join(format!("{stem}.wav")), bytes).unwrap();
    }
    let snapshot = RecordingSnapshot::of_folder(dir.path()).unwrap();
    for (stem, bytes, playable) in &files {
        let project = snapshot.entries[*stem]
            .clone()
            .and_then(|h| h.cut_off().map_or(Ok(h.frames), Err));
        let engine = SampleBuffer::from_wav(bytes)
            .map(|b| b.frames() as u64)
            .map_err(|e| e.to_string());
        assert_eq!(project, engine, "{stem}");
        assert_eq!(project.is_ok(), *playable, "{stem}: {project:?}");
    }
}

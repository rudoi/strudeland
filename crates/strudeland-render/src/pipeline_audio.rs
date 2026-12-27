//! The pipeline after planning: decode and refuse the jobs, load the recordings they name, render
//! the opening and the isolated body through a [`ChunkRenderer`], join them and build the summary.

use std::time::Instant;

use strudeland_engine::{EngineJob, Rendered, SampleBank, StemLayout};
use strudeland_host::{ChunkWindow, PlannedRender, PlannedWindow, SAMPLE_RATE};

use crate::{
    AudioMode, LoopAudio, PipelineAudio, Progress, RenderError, RenderOptions, RenderedAudio,
    Summary, Timings, join, ms_since, plan, recordings, render, stems,
};

/// Renders one chunk job. The real one is the engine; tests inject synthetic PCM. `bank` holds the
/// recordings of every job of the render.
pub(crate) trait ChunkRenderer: Sync {
    fn render(
        &self,
        job: &EngineJob,
        stems: Option<&StemLayout>,
        bank: &SampleBank,
    ) -> Result<Rendered, strudeland_engine::JobError>;
}

/// The engine: [`strudeland_engine::render_with_stems`] with a layout, else
/// [`strudeland_engine::render`].
pub(crate) struct EngineChunks;

impl ChunkRenderer for EngineChunks {
    fn render(
        &self,
        job: &EngineJob,
        stems: Option<&StemLayout>,
        bank: &SampleBank,
    ) -> Result<Rendered, strudeland_engine::JobError> {
        match stems {
            Some(layout) => strudeland_engine::render_with_stems(job, layout, bank),
            None => strudeland_engine::render(job, bank),
        }
    }
}

/// When the render started (the summary's `total_ms` runs from it) and how long planning took.
pub(crate) struct PlanTiming {
    pub started: Instant,
    pub plan_ms: f64,
}

/// Steps 2 to 5 on a finished plan: decode the jobs and refuse unsupported material, load the
/// recordings, render the opening (with `mode`'s stem layout) and any isolated body (without one)
/// through `renderer`, join each pass and build the summary. A stem render caps its workers to the
/// budget, reserves the set and joins the opening into the set's files instead of memory.
pub(crate) fn render_planned(
    mut planned: PlannedRender,
    timing: PlanTiming,
    opts: &RenderOptions,
    mode: AudioMode<'_>,
    renderer: &dyn ChunkRenderer,
    progress: &dyn Fn(Progress),
) -> Result<PipelineAudio, RenderError> {
    let PlanTiming { started, plan_ms } = timing;
    let chunk_count = planned.chunks.len()
        + planned
            .export
            .as_ref()
            .and_then(|export| export.repeat.as_ref())
            .map_or(0, |repeat| repeat.chunks.len());
    progress(Progress::Planned {
        chunks: chunk_count,
    });
    let mut jobs = plan::take_jobs(&mut planned)?;
    let PlannedRender {
        window,
        music_frames,
        cps,
        structure,
        sections: _,
        lookback_sec,
        errors: plan_errors,
        events,
        chunks,
        export,
    } = planned;
    let tail_frames = export.as_ref().map_or(0, |export| export.tail_frames);
    let loop_start = match export
        .as_ref()
        .map(|e| (e.loop_start_bar, e.loop_start_frame))
    {
        None | Some((None, None)) => None,
        Some((Some(bar), Some(frame))) => Some((bar, frame)),
        Some((Some(_), None)) => {
            return Err(RenderError::render("the plan's loop start has no frame"));
        }
        Some((None, Some(_))) => {
            return Err(RenderError::render(
                "the plan's loop start frame has no bar",
            ));
        }
    };
    let repeat_jobs = jobs.split_off(chunks.len());
    let chunks: Vec<ChunkWindow> = chunks.into_iter().map(|c| c.plan).collect();
    let requested_workers = render::workers_for(opts.jobs, chunks.len());
    let frames = music_frames
        .checked_add(tail_frames)
        .ok_or_else(|| RenderError::render("joined frame count overflows"))?;
    let all_jobs = || jobs.iter().chain(&repeat_jobs);
    let recorded = recordings::decoded_bytes(opts.recordings.as_ref(), all_jobs())?;
    let (stem_plan, workers) = if let AudioMode::Stems(mode) = mode {
        let layout = StemLayout::for_jobs(&jobs, mode.grouping.into());
        let validate = |budget| {
            stems::validate_budget(
                budget,
                layout.ids().len(),
                frames,
                &chunks,
                requested_workers,
            )
        };
        let workers = match validate(mode.budget.saturating_sub(recorded)) {
            // It would fit without the recordings, so they are what to change.
            Err(_) if recorded > 0 && validate(mode.budget).is_ok() => {
                return Err(RenderError::Recording(format!(
                    "the recordings of this song take {} MiB once decoded, which leaves too \
                     little of the 512 MiB audio buffer budget for the stems; use shorter files \
                     or fewer stem groups",
                    recorded.div_ceil(1 << 20)
                )));
            }
            result => result?,
        };
        (Some((layout, mode.target)), workers)
    } else {
        (None, requested_workers)
    };

    let render_started = Instant::now();
    // Before a stem set is reserved, so a recording that cannot be used leaves no folder.
    let bank = recordings::load(opts.recordings.as_ref(), all_jobs())?;
    let report = |event| report_chunk(progress, event, 0, chunk_count);
    let (joined, mut engine_errors, stem_output) = if let Some((layout, target)) = stem_plan {
        // From here every failure drops `reserved`, which removes the set.
        let mut reserved = target.reserve()?;
        let errors = {
            // Dropped on a failure before `reserved`, so the directory is empty when it goes.
            let files = reserved.create_files(layout.ids().len(), frames, SAMPLE_RATE)?;
            let mut joiner =
                join::FileJoiner::new(&window, &chunks, music_frames, tail_frames, files)?;
            let errors = render::render_chunks(
                jobs,
                &chunks,
                workers,
                |job| renderer.render(job, Some(&layout), &bank),
                &mut joiner,
                &report,
            )?;
            reserved.hold(joiner.finish()?);
            errors
        };
        let output = stems::StemOutput {
            layout,
            set: reserved,
        };
        (Vec::new(), errors, Some(output))
    } else {
        let Rendered {
            channels,
            errors,
            unsupported,
        } = render_window(
            join::Joiner::for_plans(&window, &chunks, 2, music_frames, tail_frames)?,
            &chunks,
            jobs,
            workers,
            |job| renderer.render(job, None, &bank),
            &report,
        )?;
        debug_assert!(
            unsupported.is_empty(),
            "render_one fails on any chunk with unsupported signatures"
        );
        (channels, errors, None)
    };
    let (isolated_body, repeat_workers) = if let Some(repeat) =
        export.and_then(|export| export.repeat)
    {
        let (from_bar, start_frame) =
            loop_start.ok_or_else(|| RenderError::render("the isolated body has no loop start"))?;
        let expected = music_frames
            .checked_sub(start_frame)
            .ok_or_else(|| RenderError::render("loop begins past the opening"))?;
        if repeat.music_frames != expected {
            return Err(RenderError::render(
                "isolated body length differs from the opening loop",
            ));
        }
        let body_window = PlannedWindow { from_bar, ..window };
        let body_chunks: Vec<_> = repeat.chunks.into_iter().map(|chunk| chunk.plan).collect();
        let repeat_workers = render::workers_for(opts.jobs, body_chunks.len());
        let body = render_window(
            join::Joiner::for_plans(&body_window, &body_chunks, 2, expected, repeat.tail_frames)?,
            &body_chunks,
            repeat_jobs,
            repeat_workers,
            |job| renderer.render(job, None, &bank),
            &|event| report_chunk(progress, event, chunks.len(), chunk_count),
        )?;
        engine_errors.extend(body.errors);
        (Some(body.channels), repeat_workers)
    } else {
        (None, 0)
    };
    let render_ms = ms_since(render_started);

    let mut summary = Summary {
        format: None,
        bytes: None,
        window,
        frames,
        seconds: frames as f64 / f64::from(SAMPLE_RATE),
        sample_rate: SAMPLE_RATE,
        chunks: chunk_count,
        jobs: workers.max(repeat_workers),
        loudness: None,
        timings: Timings {
            plan_ms,
            render_ms,
            level_ms: 0.0,
            encode_ms: 0.0,
            total_ms: ms_since(started),
        },
        warnings: render::warnings(&plan_errors, &engine_errors),
    };
    if workers < requested_workers {
        summary.warnings.push(format!(
            "stem render: workers capped from {requested_workers} to {workers} to stay within \
             the 512 MiB audio buffer budget"
        ));
    }
    Ok(PipelineAudio {
        audio: RenderedAudio {
            channels: joined,
            music_frames,
            cps,
            structure,
            lookback_sec,
            chunks,
            events,
            plan_errors,
            summary,
        },
        loop_audio: loop_start.map(|(start_bar, start_frame)| LoopAudio {
            start_bar,
            start_frame,
            isolated_body,
        }),
        stems: stem_output,
    })
}

fn report_chunk(progress: &dyn Fn(Progress), event: Progress, offset: usize, count: usize) {
    if let Progress::ChunkRendered { index, .. } = event {
        progress(Progress::ChunkRendered {
            index: offset + index,
            of: count,
        });
    }
}

fn render_window(
    mut joiner: join::Joiner,
    chunks: &[ChunkWindow],
    jobs: Vec<EngineJob>,
    workers: usize,
    render: impl Fn(&EngineJob) -> Result<Rendered, strudeland_engine::JobError> + Sync,
    progress: &dyn Fn(Progress),
) -> Result<Rendered, RenderError> {
    let errors = render::render_chunks(jobs, chunks, workers, render, &mut joiner, progress)?;
    // render_one failed on any chunk with unsupported signatures.
    Ok(Rendered {
        channels: joiner.finish()?,
        errors,
        unsupported: Vec::new(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};
    use strudeland_engine::{ErrorKind, RenderError as EngineRenderError};
    use strudeland_host::{
        Layout, PlanError, PlannedChunk, PlannedExport, PlannedRepeat, PlannedWindow,
    };
    use strudeland_project::Project;

    use super::*;
    use crate::stems::{AUDIO_BUDGET_BYTES, StemMode, StemTarget, explicit_target};
    use crate::{StemGrouping, bench, testing};

    const CPS: f64 = 0.5;

    /// The names in `dir`, sorted.
    pub(crate) fn dir_names(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// The minimal engine job: `frames` frames, `seed` (the [`Ramp`]'s chunk marker) and one hap
    /// on each of `values`.
    fn job(frames: u64, seed: i32, values: &[Value]) -> String {
        let haps: Vec<Value> = (0..values.len())
            .map(|v| json!({ "t": 0.0, "duration": 0.25, "cycle": 0.0, "v": v, "event": v }))
            .collect();
        // The validator wants at least one pause.
        let pauses = json!([{ "suspendSec": 0.0, "haps": haps }]);
        let text = json!({
            "schema": 2, "sampleRate": 44100, "frames": frames, "seed": seed, "cps": 2,
            "channels": { "count": 2, "multiChannelOrbits": false },
            "orbits": [{ "orbit": 1, "channels": [0, 1] }],
            "pauses": pauses,
            "values": values,
        })
        .to_string();
        EngineJob::from_json(&text).unwrap();
        text
    }

    /// A chunk over bars `[from_bar, to_bar)` keeping `content` frames after a `head` of
    /// lookback, with `extra` frames (a tail) after them; its job carries `seed` and `values`.
    pub(crate) fn chunk(
        from_bar: u32,
        to_bar: u32,
        head: u64,
        content: u64,
        extra: u64,
        seed: i32,
        values: &[Value],
    ) -> PlannedChunk {
        let frames = head + content + extra;
        PlannedChunk {
            json: job(frames, seed, values),
            plan: ChunkWindow {
                c0: from_bar,
                c1: to_bar,
                lookback_sec_used: 0.0,
                window_start_frame: head,
                content_frames: content,
                overlap_frames: None,
                buffer_start_sec: 0.0,
                frames,
                from_bar,
                to_bar,
                lookback_sec: 0.0,
            },
            info: None,
        }
    }

    pub(crate) fn planned(
        window: (u32, u32),
        music_frames: u64,
        chunks: Vec<PlannedChunk>,
        export: Option<PlannedExport>,
    ) -> PlannedRender {
        PlannedRender {
            window: PlannedWindow {
                from_bar: window.0,
                to_bar: window.1,
                layout: Layout::Clip,
            },
            export,
            cps: CPS,
            music_frames,
            structure: testing::structure(),
            sections: vec![],
            lookback_sec: 0.0,
            errors: vec![],
            events: None,
            chunks,
        }
    }

    /// Sample `i` of chunk `marker`'s ramp.
    fn at(marker: i32, i: usize) -> f32 {
        marker as f32 + i as f32 * 1e-6
    }

    pub(crate) fn ramp(marker: i32, range: std::ops::Range<usize>) -> Vec<f32> {
        range.map(|i| at(marker, i)).collect()
    }

    /// Returns each job's ramp on every channel and records the layout it was given. With a
    /// layout, channel `c` is the ramp plus `10 * c`, so every file of a set differs.
    #[derive(Default)]
    pub(crate) struct Ramp {
        pub(crate) calls: AtomicUsize,
        /// `(marker, stem count)` per call; `None` when no layout was passed.
        pub(crate) seen: Mutex<Vec<(i32, Option<usize>)>>,
        pub(crate) errors: Vec<EngineRenderError>,
        /// The markers whose job fails.
        pub(crate) fail: Vec<i32>,
        /// `(marker, ms)`: how long the job of `marker` takes.
        pub(crate) delays: Vec<(i32, u64)>,
        /// The buffer of the recording `take` per call, by its address.
        pub(crate) takes: Mutex<Vec<Option<usize>>>,
    }

    impl ChunkRenderer for Ramp {
        fn render(
            &self,
            job: &EngineJob,
            stems: Option<&StemLayout>,
            bank: &SampleBank,
        ) -> Result<Rendered, strudeland_engine::JobError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let stem_count = stems.map(|layout| layout.ids().len());
            self.seen.lock().unwrap().push((job.seed, stem_count));
            let take = bank.get("take").map(|b| Arc::as_ptr(b) as usize);
            self.takes.lock().unwrap().push(take);
            if let Some(&(_, ms)) = self.delays.iter().find(|(m, _)| *m == job.seed) {
                std::thread::sleep(std::time::Duration::from_millis(ms));
            }
            if self.fail.contains(&job.seed) {
                return Err(strudeland_engine::JobError::new(format!(
                    "job {} failed",
                    job.seed
                )));
            }
            let frames = job.frames as usize;
            let channels = match stem_count {
                None => vec![ramp(job.seed, 0..frames); 2],
                Some(n) => (0..n * 2 + 2)
                    .map(|c| {
                        let lift = 10.0 * c as f32;
                        (0..frames).map(|i| at(job.seed, i) + lift).collect()
                    })
                    .collect(),
            };
            Ok(Rendered {
                channels,
                errors: self.errors.clone(),
                unsupported: Vec::new(),
            })
        }
    }

    impl Ramp {
        pub(crate) fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    fn run(
        plan: PlannedRender,
        jobs: usize,
        mode: AudioMode<'_>,
        renderer: &Ramp,
    ) -> (Result<PipelineAudio, RenderError>, Vec<Progress>) {
        run_with(plan, &bench::render_options(2, jobs), mode, renderer)
    }

    fn run_with(
        plan: PlannedRender,
        opts: &RenderOptions,
        mode: AudioMode<'_>,
        renderer: &Ramp,
    ) -> (Result<PipelineAudio, RenderError>, Vec<Progress>) {
        let events = RefCell::new(Vec::new());
        let result = render_planned(
            plan,
            PlanTiming {
                started: Instant::now(),
                plan_ms: 7.0,
            },
            opts,
            mode,
            renderer,
            &|event| events.borrow_mut().push(event),
        );
        (result, events.into_inner())
    }

    fn render_err(result: Result<PipelineAudio, RenderError>) -> String {
        match result {
            Ok(_) => panic!("expected an error"),
            Err(e) => e.to_string(),
        }
    }

    fn rendered(index: usize, of: usize) -> Progress {
        Progress::ChunkRendered { index, of }
    }

    #[test]
    fn a_plan_renders_and_joins_its_chunks() {
        let plan = planned(
            (0, 2),
            2000,
            vec![
                chunk(0, 1, 10, 1000, 0, 1, &[]),
                chunk(1, 2, 20, 1000, 0, 2, &[]),
            ],
            None,
        );
        let ramp_renderer = Ramp::default();
        let (result, mut events) = run(plan, 4, AudioMode::Standard, &ramp_renderer);
        let out = result.unwrap();
        let mut expected = ramp(1, 10..1010);
        expected.extend(ramp(2, 20..1020));
        assert_eq!(out.audio.channels, vec![expected.clone(), expected]);
        assert_eq!(out.audio.music_frames, 2000);
        assert_eq!(out.audio.summary.frames, 2000);
        assert_eq!(out.audio.summary.chunks, 2);
        assert_eq!(out.audio.summary.jobs, 2);
        assert_eq!(out.audio.summary.timings.plan_ms, 7.0);
        assert_eq!(out.audio.chunks.len(), 2);
        assert!(out.loop_audio.is_none());
        assert!(out.stems.is_none());
        assert_eq!(ramp_renderer.calls(), 2);
        assert_eq!(events.first(), Some(&Progress::Planned { chunks: 2 }));
        // Two workers report in completion order.
        events[1..].sort_by_key(|e| match e {
            Progress::ChunkRendered { index, .. } => *index,
            _ => usize::MAX,
        });
        assert_eq!(
            events,
            [
                Progress::Planned { chunks: 2 },
                rendered(0, 2),
                rendered(1, 2)
            ]
        );
    }

    #[test]
    fn unsupported_material_is_refused_before_any_render() {
        let plan = planned(
            (0, 1),
            1000,
            vec![chunk(0, 1, 0, 1000, 0, 1, &[json!({ "s": "bd" })])],
            None,
        );
        let ramp_renderer = Ramp::default();
        let (result, events) = run(plan, 1, AudioMode::Standard, &ramp_renderer);
        match result {
            Err(RenderError::Unsupported(list)) => {
                assert_eq!(list.len(), 1);
                assert_eq!(list[0].s, "bd");
            }
            Err(e) => panic!("expected Unsupported, got {e}"),
            Ok(_) => panic!("expected Unsupported"),
        }
        assert_eq!(ramp_renderer.calls(), 0);
        assert_eq!(events, [Progress::Planned { chunks: 1 }]);
    }

    #[test]
    fn a_tail_extends_the_window() {
        let export = PlannedExport {
            loop_start_bar: None,
            loop_start_frame: None,
            tail_frames: 100,
            repeat: None,
        };
        let plan = planned(
            (0, 2),
            2000,
            vec![
                chunk(0, 1, 0, 1000, 0, 1, &[]),
                chunk(1, 2, 5, 1000, 100, 2, &[]),
            ],
            Some(export),
        );
        let (result, _) = run(plan, 1, AudioMode::Standard, &Ramp::default());
        let out = result.unwrap();
        let mut expected = ramp(1, 0..1000);
        expected.extend(ramp(2, 5..1105));
        assert_eq!(out.audio.channels[0].len(), 2000 + 100);
        assert_eq!(out.audio.channels[0], expected);
        assert_eq!(out.audio.music_frames, 2000);
        assert_eq!(out.audio.summary.frames, 2000 + 100);
        assert!(out.loop_audio.is_none());
    }

    #[test]
    fn a_half_loop_start_is_an_error() {
        for (bar, frame, text) in [
            (
                Some(1),
                None,
                "render failed: the plan's loop start has no frame",
            ),
            (
                None,
                Some(1000),
                "render failed: the plan's loop start frame has no bar",
            ),
        ] {
            let export = PlannedExport {
                loop_start_bar: bar,
                loop_start_frame: frame,
                tail_frames: 0,
                repeat: None,
            };
            let plan = planned(
                (0, 2),
                2000,
                vec![
                    chunk(0, 1, 0, 1000, 0, 1, &[]),
                    chunk(1, 2, 0, 1000, 0, 2, &[]),
                ],
                Some(export),
            );
            let ramp_renderer = Ramp::default();
            let (result, _) = run(plan, 1, AudioMode::Standard, &ramp_renderer);
            assert_eq!(render_err(result), text);
            assert_eq!(
                ramp_renderer.calls(),
                0,
                "{text}: refused before any render"
            );
        }
    }

    fn isolated_export(
        loop_start_bar: Option<u32>,
        loop_start_frame: Option<u64>,
        repeat_music: u64,
    ) -> PlannedExport {
        PlannedExport {
            loop_start_bar,
            loop_start_frame,
            tail_frames: 0,
            repeat: Some(PlannedRepeat {
                music_frames: repeat_music,
                tail_frames: 50,
                chunks: vec![chunk(1, 2, 10, 1000, 50, 3, &[])],
            }),
        }
    }

    fn opening(export: PlannedExport) -> PlannedRender {
        planned(
            (0, 2),
            2000,
            vec![
                chunk(0, 1, 0, 1000, 0, 1, &[]),
                chunk(1, 2, 0, 1000, 0, 2, &[]),
            ],
            Some(export),
        )
    }

    #[test]
    fn the_isolated_body_renders_after_the_opening() {
        let plan = opening(isolated_export(Some(1), Some(1000), 1000));
        let ramp_renderer = Ramp::default();
        let (result, mut events) = run(plan, 4, AudioMode::Standard, &ramp_renderer);
        let out = result.unwrap();
        let mut seen = ramp_renderer.seen.lock().unwrap().clone();
        assert_eq!(seen.last(), Some(&(3, None)), "the repeat renders last");
        seen.sort();
        assert_eq!(seen, [(1, None), (2, None), (3, None)]);

        assert_eq!(events.first(), Some(&Progress::Planned { chunks: 3 }));
        assert_eq!(
            events.last(),
            Some(&rendered(2, 3)),
            "the repeat's index is offset"
        );
        events[1..3].sort_by_key(|e| match e {
            Progress::ChunkRendered { index, .. } => *index,
            _ => usize::MAX,
        });
        assert_eq!(
            events,
            [
                Progress::Planned { chunks: 3 },
                rendered(0, 3),
                rendered(1, 3),
                rendered(2, 3)
            ]
        );

        let loop_audio = out.loop_audio.unwrap();
        assert_eq!(loop_audio.start_bar, 1);
        assert_eq!(loop_audio.start_frame, 1000);
        let body = ramp(3, 10..1060);
        assert_eq!(loop_audio.isolated_body, Some(vec![body.clone(), body]));
        assert_eq!(out.audio.summary.chunks, 3);
        // The opening's two workers, not the repeat's one.
        assert_eq!(out.audio.summary.jobs, 2);
        assert_eq!(out.audio.summary.frames, 2000);
        assert_eq!(out.audio.chunks.len(), 2);
    }

    #[test]
    fn isolated_body_errors() {
        let cases = [
            (
                isolated_export(None, None, 1000),
                "render failed: the isolated body has no loop start",
            ),
            (
                isolated_export(Some(1), Some(3000), 1000),
                "render failed: loop begins past the opening",
            ),
            (
                isolated_export(Some(1), Some(1000), 999),
                "render failed: isolated body length differs from the opening loop",
            ),
        ];
        for (export, text) in cases {
            let ramp_renderer = Ramp::default();
            let (result, _) = run(opening(export), 1, AudioMode::Standard, &ramp_renderer);
            assert_eq!(render_err(result), text);
            assert_eq!(ramp_renderer.calls(), 2, "{text}: the opening rendered");
        }
    }

    fn stem_mode(target: &StemTarget, budget: u64) -> AudioMode<'_> {
        AudioMode::Stems(StemMode {
            grouping: StemGrouping::Orbit,
            target,
            budget,
        })
    }

    /// `n` one-bar sine chunks of 1000 frames each, markers 1 to `n`.
    pub(crate) fn sine_plan(n: u32) -> PlannedRender {
        let sine = [json!({ "s": "sine" })];
        let chunks = (0..n)
            .map(|i| chunk(i, i + 1, 0, 1000, 0, i as i32 + 1, &sine))
            .collect();
        planned((0, n), u64::from(n) * 1000, chunks, None)
    }

    #[test]
    fn stems_pass_the_layout_and_write_the_set() {
        let tmp = tempfile::tempdir().unwrap();
        let target = explicit_target(&tmp.path().join("set")).unwrap();
        let ramp_renderer = Ramp::default();
        let (result, _) = run(
            sine_plan(2),
            2,
            stem_mode(&target, AUDIO_BUDGET_BYTES),
            &ramp_renderer,
        );
        let out = result.unwrap();
        let output = out.stems.unwrap();
        assert_eq!(output.layout.ids().len(), 1);
        let seen = ramp_renderer.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert!(seen.iter().all(|(_, stems)| *stems == Some(1)), "{seen:?}");
        // The window went to the set's two pending files, not to memory.
        assert!(out.audio.channels.is_empty());
        assert_eq!(out.audio.summary.frames, 2000);
        assert_eq!(out.audio.summary.jobs, 2);
        assert!(out.audio.summary.warnings.is_empty());
        assert_eq!(fs::read_dir(target.path()).unwrap().count(), 2);
        // Dropped unpublished, the set goes.
        drop(output);
        assert!(!target.path().exists());
    }

    #[test]
    fn stem_budget_refusals_come_before_the_set_is_reserved() {
        let sine = [json!({ "s": "sine" })];
        for (music, content, text) in [
            (
                1u64 << 29,
                1000,
                "encode failed: a stem WAV would exceed the RIFF size limit",
            ),
            // One worker holds two 4-channel buffers of 2^25 frames: 1 GiB.
            (
                1u64 << 25,
                1u64 << 25,
                "render failed: one chunk of stem audio exceeds the 512 MiB buffer limit; use \
                 fewer stem groups",
            ),
        ] {
            let plan = planned(
                (0, 1),
                music,
                vec![chunk(0, 1, 0, content, 0, 1, &sine)],
                None,
            );
            let tmp = tempfile::tempdir().unwrap();
            let target = explicit_target(&tmp.path().join("set")).unwrap();
            let ramp_renderer = Ramp::default();
            let mode = stem_mode(&target, AUDIO_BUDGET_BYTES);
            let (result, _) = run(plan, 1, mode, &ramp_renderer);
            assert_eq!(render_err(result), text);
            assert_eq!(ramp_renderer.calls(), 0);
            assert!(!target.path().exists(), "{text}");
        }
    }

    /// `chunk` with a hap on the sound `take`, which plays the recording of that name.
    fn playing_take(mut chunk: PlannedChunk) -> PlannedChunk {
        let mut job: Value = serde_json::from_str(&chunk.json).unwrap();
        job["samples"] = json!({ "take": ["take"] });
        chunk.json = job.to_string();
        chunk
    }

    /// A project with the recordings `take` and `other`, and options with its snapshot.
    fn with_recordings(jobs: usize) -> (tempfile::TempDir, Project, RenderOptions) {
        let tmp = tempfile::tempdir().unwrap();
        let project = Project::create(&tmp.path().join("p"), "t").unwrap();
        let mut bytes = Vec::new();
        strudeland_engine::wav::write_f32(&mut bytes, &[vec![0.5; 100]], SAMPLE_RATE).unwrap();
        for stem in ["take", "other"] {
            fs::write(project.recording_wav_path(stem), &bytes).unwrap();
        }
        let opts = RenderOptions {
            recordings: project.snapshot().unwrap().recordings,
            ..bench::render_options(2, jobs)
        };
        (tmp, project, opts)
    }

    #[test]
    fn a_recording_the_engine_refuses_fails_the_render_by_name() {
        // It would start before the buffer does. No plan says so; the engine has the last word.
        let early = [json!({ "s": "take", "nudge": -5 })];
        let chunks = || vec![playing_take(chunk(0, 1, 0, 1000, 0, 1, &early))];
        for mode in ["mix", "stems"] {
            let (tmp, _project, opts) = with_recordings(1);
            let set = tmp.path().join("set");
            let target = explicit_target(&set).unwrap();
            let mode = match mode {
                "mix" => AudioMode::Standard,
                _ => stem_mode(&target, AUDIO_BUDGET_BYTES),
            };
            let result = render_planned(
                planned((0, 1), 1000, chunks(), None),
                PlanTiming {
                    started: Instant::now(),
                    plan_ms: 0.0,
                },
                &opts,
                mode,
                &EngineChunks,
                &|_| {},
            );
            let text = render_err(result);
            assert!(
                text.starts_with("the recording 'take' cannot be played in bar 1: "),
                "{text}"
            );
            assert!(!set.exists());
        }
    }

    #[test]
    fn every_chunk_and_the_repeat_share_one_decoded_recording() {
        let (_tmp, project, opts) = with_recordings(2);
        // No job names it, so it is not read.
        fs::remove_file(project.recording_wav_path("other")).unwrap();
        let take = [json!({ "s": "take" })];
        let mut export = isolated_export(Some(1), Some(1000), 1000);
        // The first opening chunk plays nothing and gets the same bank.
        export.repeat.as_mut().unwrap().chunks =
            vec![playing_take(chunk(1, 2, 10, 1000, 50, 3, &take))];
        let chunks = vec![
            chunk(0, 1, 0, 1000, 0, 1, &[]),
            playing_take(chunk(1, 2, 0, 1000, 0, 2, &take)),
        ];
        let ramp = Ramp::default();
        let plan = planned((0, 2), 2000, chunks, Some(export));
        let (result, _) = run_with(plan, &opts, AudioMode::Standard, &ramp);
        assert!(result.unwrap().loop_audio.unwrap().isolated_body.is_some());
        let takes = ramp.takes.lock().unwrap().clone();
        assert_eq!(takes.len(), 3);
        assert!(takes[0].is_some());
        assert!(takes.iter().all(|t| *t == takes[0]), "{takes:?}");
    }

    /// Files of a few MiB whose decoded audio does not fit: refused from the headers, by name.
    #[test]
    fn recordings_that_decode_to_too_much_are_refused_before_they_are_read() {
        let take = |speed: f64| [json!({ "s": "take", "speed": speed })];
        let run_take = |frames: u64, speed: f64, mode: AudioMode<'_>| {
            let (_tmp, project, mut opts) = with_recordings(1);
            let snapshot = opts.recordings.as_mut().unwrap().as_mut().unwrap();
            let header = snapshot.entries.get_mut("take").unwrap().as_mut().unwrap();
            (header.frames, header.sample_rate, header.size) = (frames, 3_000, frames * 2);
            // So a read would say that it changed.
            fs::remove_file(project.recording_wav_path("take")).unwrap();
            let chunks = vec![playing_take(chunk(0, 1, 0, 1000, 0, 1, &take(speed)))];
            let ramp = Ramp::default();
            let (result, _) = run_with(planned((0, 1), 1000, chunks, None), &opts, mode, &ramp);
            assert_eq!(ramp.calls(), 0);
            render_err(result)
        };
        // 64 MiB of 16-bit audio at 3 kHz is 1.84 GiB of floats at 44.1 kHz.
        let long = run_take(32 << 20, 1.0, AudioMode::Standard);
        assert_eq!(
            long,
            "recording 'take' is too long to render: decoded it needs 2074 MiB, above the 512 MiB \
             limit for audio buffers"
        );
        // Four million frames are 236 MiB, and twice that for a take that plays backwards.
        let read = "recording 'take' changed while rendering, render again";
        assert_eq!(run_take(4 << 20, 1.0, AudioMode::Standard), read);
        let backwards = run_take(5 << 20, -1.0, AudioMode::Standard);
        assert!(backwards.contains("too long to render"), "{backwards}");

        // The stems get what the recordings leave.
        let tmp = tempfile::tempdir().unwrap();
        let target = explicit_target(&tmp.path().join("set")).unwrap();
        let little = run_take(4 << 20, 1.0, stem_mode(&target, 240 << 20));
        assert_eq!(little, read);
        let none = run_take(4 << 20, 1.0, stem_mode(&target, 200 << 20));
        assert!(
            none.starts_with("the recordings of this song take 236 MiB once decoded"),
            "{none}"
        );
        assert!(!target.path().exists());
    }

    #[test]
    fn a_recording_that_cannot_be_used_stops_the_render_before_the_set_is_reserved() {
        let take = [json!({ "s": "take" })];
        let plan = || {
            let chunks = vec![playing_take(chunk(0, 1, 0, 1000, 0, 1, &take))];
            planned((0, 1), 1000, chunks, None)
        };
        const CHANGED: &str = "recording 'take' changed while rendering, render again";
        type Edit = fn(&std::path::Path);
        let edits: [(Edit, &str); 3] = [
            (|path| fs::remove_file(path).unwrap(), CHANGED),
            (|path| fs::write(path, b"another take").unwrap(), CHANGED),
            // The same size and time: the change time still tells.
            (
                |path| {
                    let meta = fs::metadata(path).unwrap();
                    // Longer than a tick of the clock some systems stamp files with.
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    fs::write(path, vec![0; meta.len() as usize]).unwrap();
                    let file = fs::File::options().write(true).open(path).unwrap();
                    file.set_modified(meta.modified().unwrap()).unwrap();
                },
                CHANGED,
            ),
        ];
        for (edit, text) in edits {
            let (tmp, project, opts) = with_recordings(1);
            edit(&project.recording_wav_path("take"));
            // Reserving this directory would fail, with another error.
            let taken = tmp.path().join("set");
            fs::create_dir(&taken).unwrap();
            let target = explicit_target(&taken).unwrap();
            for mode in [AudioMode::Standard, stem_mode(&target, AUDIO_BUDGET_BYTES)] {
                let ramp = Ramp::default();
                let (result, _) = run_with(plan(), &opts, mode, &ramp);
                assert_eq!(render_err(result), text);
                assert_eq!(ramp.calls(), 0);
            }
        }
        let opts = bench::render_options(2, 1);
        let (result, _) = run_with(plan(), &opts, AudioMode::Standard, &Ramp::default());
        assert_eq!(
            render_err(result),
            "render failed: the plan names the recording 'take', but the render has no recordings"
        );
    }

    #[test]
    fn stem_workers_are_capped_to_the_budget() {
        // A 1000-frame chunk of 4 channels is 16 000 bytes, a worker's scratch 34 816 bytes and
        // the interleave block 65 536: one worker needs 132 352 bytes, two 183 168.
        let tmp = tempfile::tempdir().unwrap();
        let target = explicit_target(&tmp.path().join("set")).unwrap();
        let ramp_renderer = Ramp::default();
        let (result, _) = run(sine_plan(4), 4, stem_mode(&target, 150_000), &ramp_renderer);
        let out = result.unwrap();
        assert_eq!(ramp_renderer.calls(), 4);
        assert_eq!(out.audio.summary.jobs, 1);
        assert_eq!(
            out.audio.summary.warnings,
            [
                "stem render: workers capped from 4 to 1 to stay within the 512 MiB audio buffer \
              budget"
            ]
        );
        drop(out);

        let (result, _) = run(
            sine_plan(4),
            4,
            stem_mode(&target, 183_168),
            &Ramp::default(),
        );
        let out = result.unwrap();
        assert_eq!(out.audio.summary.jobs, 2);
        assert_eq!(
            out.audio.summary.warnings,
            [
                "stem render: workers capped from 4 to 2 to stay within the 512 MiB audio buffer \
              budget"
            ]
        );
        drop(out);

        // Asked for no more than fits: no warning.
        let (result, _) = run(
            sine_plan(4),
            2,
            stem_mode(&target, 183_168),
            &Ramp::default(),
        );
        let out = result.unwrap();
        assert_eq!(out.audio.summary.jobs, 2);
        assert!(out.audio.summary.warnings.is_empty());
        drop(out);

        // Not even one worker fits.
        let ramp_renderer = Ramp::default();
        let (result, _) = run(sine_plan(4), 4, stem_mode(&target, 132_351), &ramp_renderer);
        assert_eq!(
            render_err(result),
            "render failed: one chunk of stem audio exceeds the 512 MiB buffer limit; use fewer \
             stem groups"
        );
        assert_eq!(ramp_renderer.calls(), 0);
        assert!(!target.path().exists());
    }

    #[test]
    fn engine_errors_become_render_warnings() {
        let mut plan = planned((0, 1), 1000, vec![chunk(0, 1, 0, 1000, 0, 1, &[])], None);
        plan.errors = vec![PlanError {
            kind: "eval".into(),
            message: "bad mini".into(),
            bar: Some(0),
        }];
        let ramp_renderer = Ramp {
            errors: vec![EngineRenderError::new(ErrorKind::Hap, "too loud", Some(2))],
            ..Ramp::default()
        };
        let (result, _) = run(plan, 1, AudioMode::Standard, &ramp_renderer);
        let out = result.unwrap();
        assert_eq!(
            out.audio.summary.warnings,
            [
                "plan: eval: bad mini (bar 1)",
                "render: hap: too loud (bar 3)"
            ]
        );
        assert_eq!(out.audio.plan_errors.len(), 1);
    }
}

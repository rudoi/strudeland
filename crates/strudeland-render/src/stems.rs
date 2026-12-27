//! Pre-master stereo WAV sets. Every pair comes from the same render and uses the same join.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use strudeland_engine::{StemId, StemLayout, wav};
use strudeland_host::{ChunkWindow, PlannedRender, PlannedWindow};
use strudeland_project::{PendingFile, Project, RenderSet, render_filename};

use crate::join::INTERLEAVE_BLOCK_BYTES;
use crate::output::{io_error, render_suffix};
use crate::pipeline_audio::{ChunkRenderer, EngineChunks, PlanTiming, render_planned};
use crate::{
    AudioMode, Format, LengthRequest, PipelineAudio, Progress, RenderError, RenderOptions, Summary,
    ms_since, plan, render,
};

const MAX_STEMS: usize = 128;
pub(crate) const AUDIO_BUDGET_BYTES: u64 = 512 << 20;
const MANIFEST_NAME: &str = "stems.json";
const MIX_NAME: &str = "mix.wav";

/// How the musical outputs of a stem export are grouped.
#[derive(clap::ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StemGrouping {
    Orbit,
    Voice,
    Instrument,
}

impl From<StemGrouping> for strudeland_engine::StemGrouping {
    fn from(group: StemGrouping) -> Self {
        match group {
            StemGrouping::Orbit => Self::Orbit,
            StemGrouping::Voice => Self::Voice,
            StemGrouping::Instrument => Self::Instrument,
        }
    }
}

#[derive(Debug)]
pub struct StemExport {
    pub directory: PathBuf,
    /// Absolute paths in publication order, including the mix and manifest.
    pub files: Vec<PathBuf>,
    pub summary: Summary,
}

/// Destination of a set. Previewing the path does not reserve it.
#[derive(Debug)]
pub struct StemTarget {
    path: PathBuf,
    destination: Destination,
}

#[derive(Debug)]
enum Destination {
    Explicit,
    ChosenFolder,
    Project(Project),
}

impl StemTarget {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Check whether the destination could be reserved, without changing the filesystem.
    pub(crate) fn check_available(&self) -> Result<(), RenderError> {
        if let Destination::Project(project) = &self.destination {
            let Some(name) = self.path.file_name().and_then(|s| s.to_str()) else {
                return Err(bad_output("a stem set needs a directory name"));
            };
            project
                .render_set_path(name)
                .map_err(|e| io_error(&self.path, e))?;
        } else {
            self.check_parent()?;
        }
        match fs::symlink_metadata(&self.path) {
            Ok(_) => Err(io_at(
                &self.path,
                io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "the stem set destination already exists",
                ),
            )),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_at(&self.path, e)),
        }
    }

    fn check_parent(&self) -> Result<(), RenderError> {
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        check_directory(
            parent,
            matches!(self.destination, Destination::ChosenFolder),
        )
    }

    /// Creates the set directory, and the project's `renders/` folder when it is missing. The
    /// returned guard removes both again if it is dropped before publishing starts, including
    /// when a check here fails after the directory was created.
    pub(crate) fn reserve(&self) -> Result<ReservedSet, RenderError> {
        let (set, created_renders) = match &self.destination {
            Destination::Project(project) => project.reserve_render_set(&self.path),
            Destination::Explicit | Destination::ChosenFolder => {
                self.check_parent()?;
                RenderSet::reserve(&self.path).map(|set| (set, false))
            }
        }
        .map_err(|e| io_error(&self.path, e))?;
        let reserved = ReservedSet {
            path: self.path.clone(),
            set: Some(set),
            files: Vec::new(),
            created_renders: match &self.destination {
                Destination::Project(project) if created_renders => Some(project.clone()),
                _ => None,
            },
        };
        if matches!(self.destination, Destination::ChosenFolder) {
            // A failure drops `reserved`, which removes the directory again.
            check_directory(&self.path, true)?;
        }
        Ok(reserved)
    }
}

/// What a stem render asks of the pipeline: the grouping, the set to write and the audio buffer
/// budget, in bytes, that the chunks in flight must fit.
pub(crate) struct StemMode<'a> {
    pub grouping: StemGrouping,
    pub target: &'a StemTarget,
    pub budget: u64,
}

/// A stem render's output before publishing: the layout and the reserved set.
#[derive(Debug)]
pub(crate) struct StemOutput {
    pub layout: StemLayout,
    pub set: ReservedSet,
}

/// A reserved stem set and its written, unpublished files, until publishing starts. Dropped
/// before then, it discards the set: it drops the pending files (which removes their temporary
/// files), removes the empty set directory and, when this render created it, the project's empty
/// `renders/` folder.
#[derive(Debug)]
pub(crate) struct ReservedSet {
    path: PathBuf,
    /// `None` once publishing started.
    set: Option<RenderSet>,
    files: Vec<PendingFile>,
    /// The project whose `renders/` folder this render created.
    created_renders: Option<Project>,
}

impl ReservedSet {
    /// Creates the set's pending files, `mix.wav` and then one `stem-NNN.wav` per stem, each a
    /// stereo float WAV header sized for `frames` frames.
    pub(crate) fn create_files(
        &self,
        stems: usize,
        frames: u64,
        sample_rate: u32,
    ) -> Result<Vec<PendingFile>, RenderError> {
        let set = self
            .set
            .as_ref()
            .ok_or_else(|| RenderError::render("the stem set is already publishing"))?;
        let data_len = u64::from(stereo_data_size(frames)?);
        let header = usize::try_from(frames)
            .ok()
            .and_then(|frames| wav::header_f32(2, frames, sample_rate).ok())
            .ok_or_else(|| RenderError::Encode("a stem WAV header cannot be written".into()))?;
        file_names(stems)
            .map(|name| {
                set.create_pending(&name, &header, data_len)
                    .map_err(|e| io_error(&self.path.join(&name), e))
            })
            .collect()
    }

    /// Keeps the written files until publishing.
    pub(crate) fn hold(&mut self, files: Vec<PendingFile>) {
        self.files = files;
    }

    /// Takes the written files out for publication. The guard stays armed.
    fn take_files(&mut self) -> Vec<PendingFile> {
        std::mem::take(&mut self.files)
    }

    /// The reserved set, while the guard is armed.
    fn set(&self) -> Result<&RenderSet, RenderError> {
        self.set
            .as_ref()
            .ok_or_else(|| RenderError::render("the stem set is already publishing"))
    }

    /// Disarms the guard once the first file is published: from here a failure keeps what was
    /// published.
    fn published_first(mut self) -> Result<RenderSet, RenderError> {
        self.created_renders = None;
        self.set
            .take()
            .ok_or_else(|| RenderError::render("the stem set is already publishing"))
    }
}

impl Drop for ReservedSet {
    fn drop(&mut self) {
        // The pending files hold the directory open: drop them before removing it.
        self.files.clear();
        if let Some(set) = self.set.take() {
            set.discard();
            if let Some(project) = self.created_renders.take() {
                project.remove_empty_renders();
            }
        }
    }
}

/// The set's WAV names in publication order: the mix, then each stem.
fn file_names(stems: usize) -> impl Iterator<Item = String> {
    std::iter::once(MIX_NAME.to_owned()).chain((1..=stems).map(stem_file_name))
}

/// The file of the stem at one-based `number`.
fn stem_file_name(number: usize) -> String {
    format!("stem-{number:03}.wav")
}

/// An explicit set directory (`--out`), which must name a directory.
pub(crate) fn explicit_target(path: &Path) -> Result<StemTarget, RenderError> {
    if path.file_name().is_none() {
        return Err(bad_output("a stem set needs a directory name for --out"));
    }
    Ok(StemTarget {
        path: path.to_owned(),
        destination: Destination::Explicit,
    })
}

/// Resolve the default path under an already-open project, including for an unsaved editor buffer.
pub(crate) fn resolve_project_stem_output(
    project: &Project,
    song: &Path,
    length: &LengthRequest,
) -> Result<StemTarget, RenderError> {
    project_target(project, song_stem(song)?, length)
}

/// Resolve the default set name beneath an explicitly chosen parent folder.
pub(crate) fn resolve_stem_output_in(
    parent: &Path,
    song: &Path,
    length: &LengthRequest,
) -> Result<StemTarget, RenderError> {
    let parent = parent.canonicalize().map_err(|e| io_at(parent, e))?;
    let path = parent.join(set_name(song_stem(song)?, length)?);
    Ok(StemTarget {
        path,
        destination: Destination::ChosenFolder,
    })
}

fn song_stem(song: &Path) -> Result<&str, RenderError> {
    song.file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| bad_output("a stem set needs a valid song name"))
}

fn set_name(stem: &str, length: &LengthRequest) -> Result<String, RenderError> {
    let suffix =
        render_suffix(length).map_or_else(|| "stems".into(), |range| format!("{range}-stems"));
    let name =
        render_filename(stem, Some(&suffix), "wav").map_err(|e| bad_output(e.to_string()))?;
    Ok(Path::new(&name)
        .with_extension("")
        .to_string_lossy()
        .into_owned())
}

pub(crate) fn project_target(
    project: &Project,
    stem: &str,
    length: &LengthRequest,
) -> Result<StemTarget, RenderError> {
    let name = set_name(stem, length)?;
    let path = project
        .render_set_path(&name)
        .map_err(|e| io_error(&project.root().join("renders").join(&name), e))?;
    Ok(StemTarget {
        path,
        destination: Destination::Project(project.clone()),
    })
}

fn bad_output(message: impl Into<String>) -> RenderError {
    RenderError::Usage {
        flag: "--out",
        message: message.into(),
    }
}

fn io_at(path: &Path, source: io::Error) -> RenderError {
    RenderError::Io {
        path: path.to_owned(),
        source,
    }
}

fn check_directory(path: &Path, canonical: bool) -> Result<(), RenderError> {
    if !fs::metadata(path).map_err(|e| io_at(path, e))?.is_dir() {
        return Err(io_at(
            path,
            io::Error::new(io::ErrorKind::NotADirectory, "not a directory"),
        ));
    }
    if canonical && path.canonicalize().map_err(|e| io_at(path, e))? != path {
        return Err(io_at(
            path,
            io::Error::other("the chosen output directory changed"),
        ));
    }
    Ok(())
}

fn stereo_data_size(frames: u64) -> Result<u32, RenderError> {
    usize::try_from(frames)
        .ok()
        .and_then(|frames| wav::data_size(2, frames))
        .ok_or_else(|| RenderError::Encode("a stem WAV would exceed the RIFF size limit".into()))
}

/// Checks a stem render of `stem_count` stems over `frames` frames against `budget` bytes of
/// audio buffers and returns the worker count to use. The buffers are the
/// chunks in flight (one per worker and the one the calling thread is writing, each as large as
/// the largest chunk), each worker's scratch and one interleave block; the window itself goes to
/// the files. `workers` is lowered to the largest count that fits, never below one. Refuses more
/// than [`MAX_STEMS`] stems, a window whose WAV would pass the RIFF size limit, and a chunk that
/// does not fit with one worker.
pub(crate) fn validate_budget(
    budget: u64,
    stem_count: usize,
    frames: u64,
    chunks: &[ChunkWindow],
    workers: usize,
) -> Result<usize, RenderError> {
    if stem_count > MAX_STEMS {
        return Err(RenderError::Render(format!(
            "the set has {stem_count} stems, above the limit of {MAX_STEMS}"
        )));
    }
    let channels = 2 * (1 + stem_count);
    stereo_data_size(frames)?;
    let refuse = || {
        RenderError::Render(
            "one chunk of stem audio exceeds the 512 MiB buffer limit; use fewer stem groups"
                .into(),
        )
    };
    let chunk_frames = chunks.iter().map(|chunk| chunk.frames).max().unwrap_or(0);
    let chunk_bytes = chunk_frames
        .checked_mul(channels as u64 * 4)
        .ok_or_else(refuse)?;
    // Per-worker planar sums and the fixed stereo accumulator for shared FX.
    let scratch = channels as u64 * strudeland_engine::QUANTUM as u64 * 4 + (32 << 10);
    let per_worker = chunk_bytes.checked_add(scratch).ok_or_else(refuse)?;
    // The buffer the calling thread is writing, interleaved one block at a time.
    let shared = chunk_bytes
        .checked_add(INTERLEAVE_BLOCK_BYTES as u64)
        .ok_or_else(refuse)?;
    let fits = budget
        .checked_sub(shared)
        .map_or(0, |room| room / per_worker);
    if fits == 0 {
        return Err(refuse());
    }
    Ok(workers
        .max(1)
        .min(usize::try_from(fits).unwrap_or(usize::MAX)))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    version: u8,
    grouping: StemGrouping,
    mix: &'static str,
    window: PlannedWindow,
    sample_rate: u32,
    frames: u64,
    stems: Vec<ManifestStem>,
}

#[derive(Serialize)]
struct ManifestStem {
    file: String,
    #[serde(flatten)]
    group: ManifestGroup,
}

#[derive(Serialize)]
#[serde(tag = "kind", content = "id", rename_all = "lowercase")]
enum ManifestGroup {
    Orbit(String),
    Voice(String),
    Unlabeled,
    Instrument(String),
    Effects(String),
}

impl From<&StemId> for ManifestGroup {
    fn from(id: &StemId) -> Self {
        match id {
            StemId::Orbit(id) => Self::Orbit(id.clone()),
            StemId::Voice(id) => Self::Voice(id.clone()),
            StemId::Unlabeled => Self::Unlabeled,
            StemId::Instrument(id) => Self::Instrument(id.clone()),
            StemId::Effects(id) => Self::Effects(id.clone()),
        }
    }
}

/// Renders a standard window as a pre-master float WAV set. The mastering and encoder options
/// in `opts` apply to mix exports. A stem set always writes raw 32-bit float PCM.
pub(crate) fn render_stems(
    code: &str,
    opts: &RenderOptions,
    grouping: StemGrouping,
    target: &StemTarget,
    progress: &dyn Fn(Progress),
) -> Result<StemExport, RenderError> {
    let started = Instant::now();
    target.check_available()?;
    render::validate_jobs(opts.jobs)?;
    let (planned, plan_ms) = plan::plan(code, opts, None)?;
    let mode = StemMode {
        grouping,
        target,
        budget: AUDIO_BUDGET_BYTES,
    };
    render_planned_stems(
        planned,
        PlanTiming { started, plan_ms },
        opts,
        mode,
        &EngineChunks,
        progress,
    )
}

/// [`render_stems`] after planning: renders the set's files through `renderer` as the chunks
/// finish, then publishes them in order, `mix.wav`, each stem and `stems.json`. A failure before
/// the first file is published removes the set; after that the published files stay.
pub(crate) fn render_planned_stems(
    planned: PlannedRender,
    timing: PlanTiming,
    opts: &RenderOptions,
    mode: StemMode<'_>,
    renderer: &dyn ChunkRenderer,
    progress: &dyn Fn(Progress),
) -> Result<StemExport, RenderError> {
    let started = timing.started;
    let (grouping, target) = (mode.grouping, mode.target);
    let PipelineAudio { audio, stems, .. } = render_planned(
        planned,
        timing,
        opts,
        AudioMode::Stems(mode),
        renderer,
        progress,
    )?;
    let StemOutput {
        layout,
        set: reserved,
    } = stems.ok_or_else(|| RenderError::Render("missing stem layout".into()))?;
    let mut summary = audio.summary;
    let manifest = Manifest {
        version: 1,
        grouping,
        mix: MIX_NAME,
        window: summary.window,
        sample_rate: summary.sample_rate,
        frames: summary.frames,
        stems: layout
            .ids()
            .iter()
            .enumerate()
            .map(|(index, id)| ManifestStem {
                file: stem_file_name(index + 1),
                group: id.into(),
            })
            .collect(),
    };
    let mut manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| RenderError::Encode(format!("stem manifest: {e}")))?;
    manifest_bytes.push(b'\n');
    let wav_bytes = usize::try_from(summary.frames)
        .ok()
        .and_then(|frames| wav::file_size_f32(2, frames).ok())
        .ok_or_else(|| RenderError::Encode("a stem WAV would exceed the RIFF size limit".into()))?;
    let bytes_written = (manifest.stems.len() as u64 + 1)
        .checked_mul(wav_bytes)
        .and_then(|bytes| bytes.checked_add(manifest_bytes.len() as u64))
        .ok_or_else(|| RenderError::Encode("the stem set size overflows".into()))?;

    let mut reserved = reserved;
    let mut pending = reserved.take_files().into_iter();
    let mut files = Vec::with_capacity(pending.len() + 1);
    let mut written = |path: PathBuf| {
        let path = std::path::absolute(&path).unwrap_or(path);
        progress(Progress::Written { path: path.clone() });
        files.push(path);
    };
    // The guard stays armed through the first file: a failure before anything is published
    // removes the set. `pending` is declared after `reserved`, so the unpublished files drop
    // first.
    if let Some(first) = pending.next() {
        // Checked first so a moved set directory is reported at the directory.
        reserved
            .set()?
            .check_current()
            .map_err(|e| io_error(target.path(), e))?;
        let path = first.path();
        first.publish().map_err(|e| io_error(&path, e))?;
        written(path);
    }
    let set = reserved.published_first()?;
    for file in pending {
        set.check_current()
            .map_err(|e| io_error(target.path(), e))?;
        let path = file.path();
        file.publish().map_err(|e| io_error(&path, e))?;
        written(path);
    }
    progress(Progress::Encoded { pass: 1 });
    let path = target.path().join(MANIFEST_NAME);
    set.create_file(MANIFEST_NAME, &manifest_bytes)
        .map_err(|e| io_error(&path, e))?;
    written(path);
    set.check_current()
        .map_err(|e| io_error(target.path(), e))?;
    summary.format = Some(Format::Wav);
    summary.bytes = Some(bytes_written);
    summary.timings.total_ms = ms_since(started);
    let directory = std::path::absolute(target.path()).unwrap_or_else(|_| target.path().to_owned());
    Ok(StemExport {
        directory,
        files,
        summary,
    })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use strudeland_engine::{EngineJob, SampleBank};
    use strudeland_host::SAMPLE_RATE;

    use super::*;
    use crate::bench;
    use crate::join::Joiner;
    use crate::pipeline_audio::tests::{Ramp, chunk, dir_names, sine_plan};

    fn chunk_of(frames: u64) -> ChunkWindow {
        chunk(0, 1, 0, frames, 0, 1, &[]).plan
    }

    #[test]
    fn budget_counts_the_chunks_in_flight_and_caps_the_workers() {
        let budget = AUDIO_BUDGET_BYTES;
        // No chunk term: the window's length alone is never refused.
        assert_eq!(validate_budget(budget, 7, 44_100, &[], 2).unwrap(), 2);
        assert_eq!(validate_budget(budget, 128, 1 << 20, &[], 4).unwrap(), 4);
        // 18 stems are 38 channels; a 1M-frame chunk is 152 MB: two workers hold three
        // buffers, three would hold four.
        let chunks = [chunk_of(1000), chunk_of(1_000_000), chunk_of(10)];
        assert_eq!(validate_budget(budget, 18, 1 << 24, &chunks, 4).unwrap(), 2);
        assert_eq!(validate_budget(budget, 18, 1 << 24, &chunks, 1).unwrap(), 1);
        // 2M frames: one worker's two buffers are 608 MB.
        let e = validate_budget(budget, 18, 1 << 24, &[chunk_of(2_000_000)], 1).unwrap_err();
        assert_eq!(
            e.to_string(),
            "render failed: one chunk of stem audio exceeds the 512 MiB buffer limit; use fewer \
             stem groups"
        );
        let mut huge = chunk_of(1);
        huge.frames = u64::MAX;
        assert!(validate_budget(budget, 1, 1000, &[huge], 1).is_err());
        assert_eq!(
            validate_budget(budget, 129, 0, &[], 1)
                .unwrap_err()
                .to_string(),
            "render failed: the set has 129 stems, above the limit of 128"
        );
        assert!(matches!(
            validate_budget(budget, 1, 1 << 29, &[], 1),
            Err(RenderError::Encode(_))
        ));
    }

    fn mode(target: &StemTarget) -> StemMode<'_> {
        StemMode {
            grouping: StemGrouping::Orbit,
            target,
            budget: AUDIO_BUDGET_BYTES,
        }
    }

    fn render_set(
        plan: PlannedRender,
        workers: usize,
        target: &StemTarget,
        renderer: &Ramp,
    ) -> (Result<StemExport, RenderError>, Vec<Progress>) {
        let events = RefCell::new(Vec::new());
        let result = render_planned_stems(
            plan,
            PlanTiming {
                started: Instant::now(),
                plan_ms: 0.0,
            },
            &bench::render_options(2, workers),
            mode(target),
            renderer,
            &|event| events.borrow_mut().push(event),
        );
        (result, events.into_inner())
    }

    /// The files the in-memory path writes for `plan`'s chunks rendered by [`Ramp`]: the whole
    /// window joined, then each stereo pair through `wav::write_f32`.
    fn joined_files(plan: &PlannedRender) -> Vec<Vec<u8>> {
        let jobs: Vec<EngineJob> = plan
            .chunks
            .iter()
            .map(|c| EngineJob::from_json(&c.json).unwrap())
            .collect();
        let layout = StemLayout::for_jobs(&jobs, StemGrouping::Orbit.into());
        let plans: Vec<ChunkWindow> = plan.chunks.iter().map(|c| c.plan.clone()).collect();
        let channels = 2 * (1 + layout.ids().len());
        let mut joiner =
            Joiner::for_plans(&plan.window, &plans, channels, plan.music_frames, 0).unwrap();
        let ramp = Ramp::default();
        for (index, (job, window)) in jobs.iter().zip(&plans).enumerate() {
            let rendered = ramp.render(job, Some(&layout), &SampleBank::new()).unwrap();
            joiner
                .place_rendered(index, window, &rendered.channels)
                .unwrap();
        }
        joiner
            .finish()
            .unwrap()
            .chunks(2)
            .map(|pair| {
                let mut bytes = Vec::new();
                wav::write_f32(&mut bytes, pair, SAMPLE_RATE).unwrap();
                bytes
            })
            .collect()
    }

    #[test]
    fn a_streamed_set_has_the_bytes_of_the_joined_window() {
        let expected = joined_files(&sine_plan(3));
        assert_eq!(expected.len(), 2);
        // In chunk order, with later chunks finishing first, and on one worker.
        for (workers, delays) in [
            (3, vec![]),
            (3, vec![(1, 40), (2, 20)]),
            (2, vec![(1, 30)]),
            (1, vec![]),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let target = explicit_target(&tmp.path().join("set")).unwrap();
            let ramp = Ramp {
                delays,
                ..Ramp::default()
            };
            let (result, events) = render_set(sine_plan(3), workers, &target, &ramp);
            let export = result.unwrap();
            let dir = std::path::absolute(target.path()).unwrap();
            assert_eq!(export.directory, dir);
            let files = [
                dir.join("mix.wav"),
                dir.join("stem-001.wav"),
                dir.join("stems.json"),
            ];
            assert_eq!(export.files, files);
            assert_eq!(dir_names(&dir), ["mix.wav", "stem-001.wav", "stems.json"]);
            assert!(fs::read(&files[0]).unwrap() == expected[0]);
            assert!(fs::read(&files[1]).unwrap() == expected[1]);
            assert_ne!(expected[0], expected[1]);

            let manifest = fs::read(&files[2]).unwrap();
            assert_eq!(manifest.last(), Some(&b'\n'));
            let manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
            assert_eq!(manifest["version"], 1);
            assert_eq!(manifest["grouping"], "orbit");
            assert_eq!(manifest["mix"], "mix.wav");
            assert_eq!(manifest["frames"], 3000);
            assert_eq!(manifest["sampleRate"], SAMPLE_RATE);
            assert_eq!(manifest["window"]["toBar"], 3);
            assert_eq!(manifest["stems"][0]["file"], "stem-001.wav");
            assert_eq!(manifest["stems"][0]["kind"], "orbit");

            let sizes: u64 = files.iter().map(|f| fs::metadata(f).unwrap().len()).sum();
            let summary = &export.summary;
            assert_eq!(summary.bytes, Some(sizes));
            assert_eq!(summary.format, Some(Format::Wav));
            assert_eq!(summary.frames, 3000);
            assert_eq!(summary.jobs, workers);
            assert_eq!(summary.timings.encode_ms, 0.0);

            // Chunks in completion order, then the files in publication order.
            let tail: Vec<_> = events
                .iter()
                .filter(|e| !matches!(e, Progress::ChunkRendered { .. } | Progress::Planned { .. }))
                .cloned()
                .collect();
            assert_eq!(
                tail,
                [
                    Progress::Written {
                        path: files[0].clone()
                    },
                    Progress::Written {
                        path: files[1].clone()
                    },
                    Progress::Encoded { pass: 1 },
                    Progress::Written {
                        path: files[2].clone()
                    },
                ]
            );
            let rendered = events
                .iter()
                .filter(|e| matches!(e, Progress::ChunkRendered { .. }))
                .count();
            assert_eq!(rendered, 3);
        }
    }

    #[test]
    fn a_failed_render_leaves_no_set_and_no_renders_folder_it_created() {
        let failing = || Ramp {
            fail: vec![2],
            ..Ramp::default()
        };
        // An explicit directory, the first chunk written: nothing is left beside it.
        let tmp = tempfile::tempdir().unwrap();
        let target = explicit_target(&tmp.path().join("set")).unwrap();
        let (result, events) = render_set(sine_plan(3), 1, &target, &failing());
        assert!(events.contains(&Progress::ChunkRendered { index: 0, of: 3 }));
        assert_eq!(
            result.unwrap_err().to_string(),
            "render failed: chunk 1: job 2 failed"
        );
        assert!(!events.iter().any(|e| matches!(e, Progress::Written { .. })));
        assert!(dir_names(tmp.path()).is_empty());

        // A project without `renders/`: the render created it, and removes it.
        let project = Project::create(&tmp.path().join("p"), "t").unwrap();
        let renders = project.root().join("renders");
        fs::remove_dir(&renders).unwrap();
        let length = LengthRequest::Length { bars: 3 };
        let target = project_target(&project, "song", &length).unwrap();
        assert!(target.path().starts_with(&renders));
        let (result, _) = render_set(sine_plan(3), 2, &target, &failing());
        assert!(result.is_err());
        assert!(!renders.exists());

        // A project with `renders/`: it stays, empty.
        fs::create_dir(&renders).unwrap();
        let (result, _) = render_set(sine_plan(3), 2, &target, &failing());
        assert!(result.is_err());
        assert!(dir_names(&renders).is_empty());

        // The same project renders once the failure is gone.
        let (result, _) = render_set(sine_plan(3), 2, &target, &Ramp::default());
        assert_eq!(result.unwrap().files.len(), 3);
        assert_eq!(
            dir_names(target.path()),
            ["mix.wav", "stem-001.wav", "stems.json"]
        );
    }

    // Windows refuses to rename a directory the set holds open.
    #[cfg(unix)]
    #[test]
    fn a_failure_on_the_first_publish_removes_the_set_it_reserved() {
        let tmp = tempfile::tempdir().unwrap();
        let project = Project::create(&tmp.path().join("p"), "t").unwrap();
        let renders = project.root().join("renders");
        fs::remove_dir(&renders).unwrap();
        let target = project_target(&project, "song", &LengthRequest::Length { bars: 3 }).unwrap();
        let moved = tmp.path().join("moved");
        let rendered = std::cell::Cell::new(0);
        // The set directory moves once every chunk is rendered, before anything is published.
        let result = render_planned_stems(
            sine_plan(3),
            PlanTiming {
                started: Instant::now(),
                plan_ms: 0.0,
            },
            &bench::render_options(2, 1),
            mode(&target),
            &Ramp::default(),
            &|event| {
                if matches!(event, Progress::ChunkRendered { .. }) {
                    rendered.set(rendered.get() + 1);
                    if rendered.get() == 3 {
                        fs::rename(target.path(), &moved).unwrap();
                    }
                }
            },
        );
        assert_eq!(rendered.get(), 3);
        assert!(result.is_err());
        // Nothing stays at the old path, and the moved directory has no temporary file.
        assert!(!renders.exists());
        assert!(dir_names(&moved).is_empty());
    }

    #[test]
    fn a_failed_render_keeps_another_set_in_a_renders_folder_it_created() {
        let tmp = tempfile::tempdir().unwrap();
        let project = Project::create(&tmp.path().join("p"), "t").unwrap();
        let renders = project.root().join("renders");
        fs::remove_dir(&renders).unwrap();
        let target = project_target(&project, "song", &LengthRequest::Length { bars: 3 }).unwrap();
        let ramp = Ramp {
            fail: vec![3],
            ..Ramp::default()
        };
        let other = renders.join("other.wav");
        // Another render's file, written while this one runs, keeps the folder.
        let wrote = std::cell::Cell::new(false);
        let result = render_planned_stems(
            sine_plan(3),
            PlanTiming {
                started: Instant::now(),
                plan_ms: 0.0,
            },
            &bench::render_options(2, 1),
            mode(&target),
            &ramp,
            &|event| {
                if matches!(event, Progress::ChunkRendered { .. }) && !wrote.replace(true) {
                    fs::write(&other, b"other").unwrap();
                }
            },
        );
        assert!(result.is_err());
        assert_eq!(dir_names(&renders), ["other.wav"]);
    }
}

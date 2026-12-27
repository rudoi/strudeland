//! Native audio export. Rust retains the chosen folder, checks the displayed destinations,
//! and renders the captured editor text on a blocking worker before publishing any output.

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use strudeland_project::Project;
use strudeland_render::export;
use strudeland_render::{
    EncoderOptions, ExportPreset, ExportRole, Format, LengthRequest, Loudness, MAX_BARS,
    OutputOptions, Progress, StemGrouping,
};
use tauri::{Manager, State, WebviewWindow, ipc::Channel};
use tauri_plugin_dialog::{
    DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};

use crate::command_error::{CommandError, CommandErrorKind};
use crate::project::ProjectState;

#[derive(Default)]
pub struct ExportState {
    folder: Mutex<Option<PathBuf>>,
    running: Arc<tokio::sync::Mutex<()>>,
}

impl ExportState {
    pub(super) fn reserve(&self) -> Result<tokio::sync::OwnedMutexGuard<()>, ExportError> {
        Arc::clone(&self.running).try_lock_owned().map_err(|_| {
            ExportError::from(CommandError::busy("an audio export is already running"))
        })
    }

    fn check_folder(&self, folder: &Path) -> Result<(), ExportError> {
        if self
            .folder
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_deref()
            != Some(folder)
        {
            return Err(problem("choose the output folder again"));
        }
        export::check_chosen_folder(folder).map_err(export_error)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportRequest {
    root: String,
    song_path: String,
    folder: Option<PathBuf>,
    format: Format,
    preset: Option<ExportPreset>,
    stems: Option<StemGrouping>,
    length: LengthRequest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewFile {
    role: ExportRole,
    path: PathBuf,
    exists: bool,
}

/// A mix previews its individual paths. Stems are discovered during planning, so only
/// their common directory is available when the dialog opens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum ExportPreview {
    Mix(Vec<PreviewFile>),
    Stems { directory: PathBuf },
}

impl From<export::Preview> for ExportPreview {
    fn from(preview: export::Preview) -> Self {
        match preview {
            export::Preview::Mix(files) => Self::Mix(
                files
                    .into_iter()
                    .map(|file| PreviewFile {
                        role: file.role,
                        path: file.path,
                        exists: file.exists,
                    })
                    .collect(),
            ),
            export::Preview::Stems { directory } => Self::Stems { directory },
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishedFile {
    role: ExportRole,
    path: PathBuf,
    godot_loop_offset: Option<f64>,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum ExportResult {
    Mix {
        files: Vec<FinishedFile>,
        warnings: Vec<String>,
    },
    Stems {
        directory: PathBuf,
        paths: Vec<PathBuf>,
        warnings: Vec<String>,
    },
}

/// A [`CommandError`] with the files already published when a run stopped part way.
#[derive(Debug, Serialize)]
pub struct ExportError {
    kind: CommandErrorKind,
    message: String,
    written: Vec<PathBuf>,
}

/// Keeps the kind, with nothing written.
impl From<CommandError> for ExportError {
    fn from(error: CommandError) -> Self {
        ExportError {
            kind: error.kind,
            message: error.message,
            written: Vec::new(),
        }
    }
}

fn problem(error: impl Display) -> ExportError {
    CommandError::other(error).into()
}

/// The dialog's wording of an export module error: a length problem gets the dialog's own
/// wording ([`export::dialog_text`], no CLI flags), everything else the module's.
fn export_message(error: &export::Error) -> String {
    match error {
        export::Error::Render(e) => match e.length_problem() {
            Some(problem) => export::dialog_text(problem),
            None => e.to_string(),
        },
        export::Error::Project { source, .. } => source.to_string(),
        export::Error::OverSource { path, source } => export::over_source(path, *source),
        export::Error::FolderChanged { path } => {
            format!("the selected output folder changed: {}", path.display())
        }
        export::Error::FolderUnreadable { source, .. } => source.to_string(),
        export::Error::InvalidSongName => "invalid song filename".into(),
        export::Error::RolesMismatch { .. } => "the rendered files do not match the preview".into(),
        export::Error::PreviewMismatch => {
            "the output files changed; review the new preview before exporting".into()
        }
        export::Error::ReplacementNotApproved => "replacement requires confirmation".into(),
        export::Error::PreviewRequired => "the export has no preview".into(),
    }
}

fn export_error(error: export::Error) -> ExportError {
    CommandError::other(export_message(&error)).into()
}

/// A failed run, with the files already published when it stopped part way.
fn run_error(error: export::RunError) -> ExportError {
    ExportError {
        kind: CommandErrorKind::Other,
        message: export_message(&error.source),
        written: error.written.into_iter().map(|w| w.path).collect(),
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ExportProgress {
    Confirming,
    Planning,
    Planned { chunks: usize },
    ChunkRendered { index: usize, of: usize },
    Encoded { pass: u32 },
    Writing,
    Written { path: PathBuf },
}

impl From<Progress> for ExportProgress {
    fn from(event: Progress) -> Self {
        match event {
            Progress::Planned { chunks } => Self::Planned { chunks },
            Progress::ChunkRendered { index, of } => Self::ChunkRendered { index, of },
            Progress::Encoded { pass } => Self::Encoded { pass },
            Progress::Written { path } => Self::Written { path },
        }
    }
}

impl ExportRequest {
    /// The checks the dialog shows, in the app's order, then the module's resolution and
    /// preview. Creates nothing.
    fn prepare(
        &self,
        project: &Project,
        state: &ExportState,
    ) -> Result<(export::Prepared, export::Preview), ExportError> {
        export::check_length_for_preset(&self.length, self.preset)
            .map_err(|_| problem("loop exports use the marked loop section"))?;
        match &self.length {
            LengthRequest::Clip { loops: None } => (),
            LengthRequest::Section { name } if !name.is_empty() => (),
            LengthRequest::Length { bars } if (1..=MAX_BARS).contains(&u64::from(*bars)) => (),
            _ => return Err(problem("choose a valid clip, section, or length in bars")),
        }
        let song = project.resolve(&self.song_path).map_err(problem)?;
        if let Some(folder) = &self.folder {
            state.check_folder(folder)?;
        }
        let kind = match self.stems {
            Some(grouping) => {
                if self.preset.is_some() || self.format != Format::Wav {
                    return Err(problem("stem sets require a standard range and WAV format"));
                }
                export::Kind::Stems { grouping }
            }
            None => export::Kind::Mix {
                preset: self.preset,
                output: OutputOptions {
                    loudness: Loudness::default(),
                    encoder: EncoderOptions::default_for(self.format),
                },
            },
        };
        let destination = match &self.folder {
            Some(folder) => export::Destination::ChosenFolder(folder.clone()),
            None => export::Destination::project(project.clone()),
        };
        export::prepare_previewed(
            export::Request {
                song,
                length: self.length.clone(),
                kind,
                jobs: None,
                plan_timeout: Some(Duration::from_secs(120)),
            },
            destination,
        )
        .map_err(export_error)
    }
}

/// Resolve and compare native targets before asking for approval and again before rendering.
fn checked(
    projects: &ProjectState,
    state: &ExportState,
    request: &ExportRequest,
    preview: &ExportPreview,
) -> Result<(Arc<Project>, export::Prepared, export::Preview), ExportError> {
    let project = projects.current_for(&request.root)?;
    let (prepared, fresh) = request.prepare(&project, state)?;
    if ExportPreview::from(fresh.clone()) != *preview {
        return Err(problem(
            "the output files changed; review the new preview before exporting",
        ));
    }
    Ok((project, prepared, fresh))
}

fn run(
    projects: &ProjectState,
    state: &ExportState,
    request: &ExportRequest,
    source: &str,
    preview: &ExportPreview,
    replacement_approved: bool,
    progress: &dyn Fn(ExportProgress),
) -> Result<ExportResult, ExportError> {
    let (project, prepared, fresh) = checked(projects, state, request, preview)?;
    let snapshot = project.snapshot().map_err(problem)?;
    let finished = prepared
        .run(
            &mut export::RealPipeline,
            source,
            export::ReplacePolicy::CreateNew {
                approved: replacement_approved,
            },
            Some(&fresh),
            snapshot,
            &|event| match event {
                export::Event::Pipeline(p) => progress(p.into()),
                export::Event::Publishing => progress(ExportProgress::Writing),
                export::Event::Written { file, .. } => progress(ExportProgress::Written {
                    path: file.path.clone(),
                }),
            },
        )
        .map_err(run_error)?;
    Ok(match finished {
        export::Finished::Mix {
            files, warnings, ..
        } => ExportResult::Mix {
            files: files
                .into_iter()
                .map(|file| FinishedFile {
                    role: file.role,
                    path: file.path,
                    godot_loop_offset: file.loop_points.map(|p| p.godot_loop_offset()),
                })
                .collect(),
            warnings,
        },
        export::Finished::Stems { export, .. } => ExportResult::Stems {
            directory: export.directory,
            paths: export.files,
            warnings: export.summary.warnings,
        },
    })
}

#[tauri::command]
pub async fn export_audio_pick_folder(
    window: WebviewWindow,
    state: State<'_, ExportState>,
) -> Result<Option<PathBuf>, ExportError> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let dialog = window.dialog().file();
    #[cfg(any(target_os = "macos", windows))]
    let dialog = dialog.set_parent(&window);
    dialog
        .set_title("Choose export folder")
        .pick_folder(move |folder| {
            let _ = tx.send(folder);
        });
    let Some(folder) = rx.await.map_err(problem)? else {
        return Ok(None);
    };
    let folder = folder
        .into_path()
        .map_err(problem)?
        .canonicalize()
        .map_err(problem)?;
    if folder.to_str().is_none() {
        return Err(problem("the selected folder name cannot be displayed"));
    }
    *state.folder.lock().unwrap_or_else(|e| e.into_inner()) = Some(folder.clone());
    Ok(Some(folder))
}

#[tauri::command]
pub async fn export_audio_preview(
    projects: State<'_, ProjectState>,
    state: State<'_, ExportState>,
    request: ExportRequest,
) -> Result<ExportPreview, ExportError> {
    let project = projects.current_for(&request.root)?;
    request
        .prepare(&project, &state)
        .map(|(_, preview)| preview.into())
}

const REPLACE: &str = "Replace";

async fn confirm_replacement(
    window: &WebviewWindow,
    paths: &[String],
) -> Result<bool, ExportError> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let dialog = window.dialog().message(format!(
        "Replace the existing audio files at these paths?\n\n{}",
        paths.join("\n")
    ));
    #[cfg(any(target_os = "macos", windows))]
    let dialog = dialog.parent(window);
    dialog
        .title("Replace audio files?")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            REPLACE.into(),
            "Cancel".into(),
        ))
        .show_with_result(move |choice| {
            let _ =
                tx.send(matches!(choice, MessageDialogResult::Custom(label) if label == REPLACE));
        });
    rx.await.map_err(problem)
}

#[tauri::command]
pub async fn export_audio_start(
    window: WebviewWindow,
    request: ExportRequest,
    source: String,
    preview: ExportPreview,
    on_progress: Channel<ExportProgress>,
) -> Result<Option<ExportResult>, ExportError> {
    let permit = window.state::<ExportState>().reserve()?;
    checked(
        &window.state::<ProjectState>(),
        &window.state::<ExportState>(),
        &request,
        &preview,
    )?;
    let existing: Vec<_> = match &preview {
        ExportPreview::Mix(files) => files
            .iter()
            .filter(|file| file.exists)
            .map(|file| file.path.display().to_string())
            .collect(),
        ExportPreview::Stems { .. } => Vec::new(),
    };
    let mut replacement_approved = false;
    if !existing.is_empty() {
        let _ = on_progress.send(ExportProgress::Confirming);
        replacement_approved = confirm_replacement(&window, &existing).await?;
        if !replacement_approved {
            return Ok(None);
        }
    }
    let _ = on_progress.send(ExportProgress::Planning);
    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        run(
            &window.state::<ProjectState>(),
            &window.state::<ExportState>(),
            &request,
            &source,
            &preview,
            replacement_approved,
            &|event| {
                let _ = on_progress.send(event);
            },
        )
        .map(Some)
    })
    .await
    .map_err(problem)?
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;

    use super::*;
    use strudeland_project::read_wav_header;

    struct Fixture {
        dir: tempfile::TempDir,
        projects: ProjectState,
        project: Arc<Project>,
        state: ExportState,
        request: ExportRequest,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let project = Project::create(&dir.path().join("project"), "project").unwrap();
            let projects = ProjectState::default();
            let root = projects.open_unwatched(project);
            let project = projects.current_for(&root).unwrap();
            let request = ExportRequest {
                root,
                song_path: "songs/main.js".into(),
                format: Format::Wav,
                folder: None,
                preset: Some(ExportPreset::IntroLoop),
                stems: None,
                length: LengthRequest::Clip { loops: None },
            };
            Self {
                dir,
                projects,
                project,
                state: ExportState::default(),
                request,
            }
        }

        fn preview(&self) -> Vec<PreviewFile> {
            match ExportPreview::from(self.request.prepare(&self.project, &self.state).unwrap().1) {
                ExportPreview::Mix(files) => files,
                _ => panic!("expected mix files"),
            }
        }

        fn run(
            &self,
            source: &str,
            preview: &[PreviewFile],
            replacement_approved: bool,
            progress: &dyn Fn(ExportProgress),
        ) -> Result<ExportResult, ExportError> {
            run(
                &self.projects,
                &self.state,
                &self.request,
                source,
                &ExportPreview::Mix(preview.to_owned()),
                replacement_approved,
                progress,
            )
        }

        fn pick(&mut self) {
            let path = self.dir.path().canonicalize().unwrap();
            *self.state.folder.lock().unwrap() = Some(path.clone());
            self.request.folder = Some(path);
        }
    }

    #[test]
    fn folder_song_and_project_identity_are_checked() {
        let mut f = Fixture::new();
        f.request.folder = Some(f.dir.path().canonicalize().unwrap());
        assert!(
            f.request
                .prepare(&f.project, &f.state)
                .unwrap_err()
                .message
                .contains("choose")
        );
        f.pick();
        f.request.song_path = "../escape.js".into();
        assert!(f.request.prepare(&f.project, &f.state).is_err());
        f.request.song_path = "songs/main.js".into();
        let preview = f.preview();
        f.projects
            .open_unwatched(Project::create(&f.dir.path().join("other"), "other").unwrap());
        let err = f
            .run("unreachable", &preview, false, &|_| panic!())
            .unwrap_err();
        assert_eq!(err.kind, CommandErrorKind::ProjectChanged);
        assert_eq!(err.message, "the project changed");
    }

    #[test]
    fn reserve_one_job_and_release_on_drop() {
        let state = ExportState::default();
        let permit = state.reserve().unwrap();
        let busy = state.reserve().unwrap_err();
        assert_eq!(busy.kind, CommandErrorKind::Busy);
        assert_eq!(busy.message, "an audio export is already running");
        drop(permit);
        assert!(state.reserve().is_ok());
    }

    #[test]
    fn export_errors_serialize_kind_first_with_the_written_paths() {
        let err = ExportError {
            kind: CommandErrorKind::Other,
            message: "disk full".into(),
            written: vec![PathBuf::from("/a.wav")],
        };
        assert_eq!(
            serde_json::to_string(&err).unwrap(),
            r#"{"kind":"other","message":"disk full","written":["/a.wav"]}"#
        );
        let stale = ExportError::from(CommandError::project_changed());
        assert_eq!(
            serde_json::to_string(&stale).unwrap(),
            r#"{"kind":"projectChanged","message":"the project changed","written":[]}"#
        );
    }

    #[test]
    fn a_changed_preview_is_refused_before_planning() {
        let f = Fixture::new();
        let preview = f.preview();
        fs::write(&preview[1].path, b"existing repeat").unwrap();
        let e = f
            .run("unreachable", &preview, false, &|_| panic!())
            .unwrap_err();
        assert!(e.message.contains("review the new preview"));
        assert!(e.written.is_empty());
        assert!(!preview[0].path.exists());
        assert!(f.preview()[1].exists);
    }

    #[test]
    fn matching_preview_cannot_authorize_overwriting_a_file() {
        let f = Fixture::new();
        let opening = f.preview()[0].path.clone();
        fs::write(&opening, b"original audio").unwrap();
        let preview = f.preview();
        assert!(preview[0].exists);
        let err = f
            .run("unreachable", &preview, false, &|_| panic!())
            .unwrap_err();
        assert!(err.message.contains("confirmation"));
        assert!(err.written.is_empty());
        assert_eq!(fs::read(&opening).unwrap(), b"original audio");
        assert!(!preview[1].path.exists());
    }

    const BODY: &str = "const meta = { bpm: 240, meter: '1/4', sections: [{ name: 'body', bars: 1, loop: true }] };\nsong(meta, { body: note('a4').s('sine') })";
    const INTRO_BODY: &str = "const meta = { bpm: 240, meter: '1/4', sections: [{ name: 'intro', bars: 1 }, { name: 'body', bars: 1, loop: true }] };\nsong(meta, { intro: note('a3').s('sine'), body: note('a4').s('sine') })";

    #[test]
    fn stem_preview_rejects_incompatible_settings_and_occupied_destinations() {
        let mut f = Fixture::new();
        f.request.stems = Some(StemGrouping::Voice);
        assert!(f.request.prepare(&f.project, &f.state).is_err(), "preset");
        f.request.preset = None;
        f.request.format = Format::Ogg;
        assert!(
            f.request.prepare(&f.project, &f.state).is_err(),
            "compressed format"
        );
        f.request.format = Format::Wav;
        // The editor still holds the buffer after an external deletion.
        fs::remove_file(f.project.resolve(&f.request.song_path).unwrap()).unwrap();
        let preview = ExportPreview::from(f.request.prepare(&f.project, &f.state).unwrap().1);
        let ExportPreview::Stems { directory } = &preview else {
            panic!("expected stem set")
        };
        assert_eq!(directory, &f.project.root().join("renders/main-stems"));
        assert!(!directory.exists());
        fs::create_dir(directory).unwrap();
        let marker = directory.join("keep");
        fs::write(&marker, "original").unwrap();
        assert!(
            run(
                &f.projects,
                &f.state,
                &f.request,
                "unreachable",
                &preview,
                true,
                &|_| panic!()
            )
            .is_err()
        );
        assert_eq!(fs::read(marker).unwrap(), b"original");
        f.pick();
        let picked = ExportPreview::from(f.request.prepare(&f.project, &f.state).unwrap().1);
        assert_eq!(
            picked,
            ExportPreview::Stems {
                directory: f.request.folder.unwrap().join("main-stems")
            }
        );
    }

    #[test]
    fn stem_export_lists_written_paths_and_reports_collisions_after_publication() {
        let mut f = Fixture::new();
        f.request.preset = None;
        f.request.stems = Some(StemGrouping::Orbit);
        for collision in [false, true] {
            if collision {
                f.pick();
            }
            let preview = ExportPreview::from(f.request.prepare(&f.project, &f.state).unwrap().1);
            let ExportPreview::Stems { directory } = &preview else {
                panic!("expected stem set")
            };
            let manifest = directory.join("stems.json");
            let published = RefCell::new(Vec::new());
            let result = run(
                &f.projects,
                &f.state,
                &f.request,
                BODY,
                &preview,
                false,
                &|event| {
                    if let ExportProgress::Written { path } = event {
                        published.borrow_mut().push(path);
                        if collision && published.borrow().len() == 1 {
                            fs::write(&manifest, b"competing file").unwrap();
                        }
                    }
                },
            );
            let published = published.into_inner();
            if collision {
                let error = result.unwrap_err();
                assert!(!published.is_empty());
                assert_eq!(error.written, published);
                assert_eq!(fs::read(&manifest).unwrap(), b"competing file");
            } else {
                let ExportResult::Stems {
                    directory: finished,
                    paths,
                    ..
                } = result.unwrap()
                else {
                    panic!("expected stems")
                };
                assert_eq!(finished, *directory);
                assert_eq!(paths, published);
                assert_eq!(paths.last(), Some(&manifest));
                assert!(paths.contains(&directory.join("mix.wav")));
                assert!(paths.len() >= 3);
                assert!(paths.iter().all(|file| file.is_file()));
            }
        }
    }

    #[test]
    fn split_wavs_include_the_first_pass_and_encoded_loop_markers() {
        let f = Fixture::new();
        for (source, opening_frames, approve_replacement) in
            [(INTRO_BODY, 22_050, false), (BODY, 11_025, true)]
        {
            let preview = f.preview();
            let events = RefCell::new(Vec::new());
            let result = f
                .run(source, &preview, approve_replacement, &|event| {
                    events.borrow_mut().push(event)
                })
                .unwrap();
            let ExportResult::Mix { files, .. } = result else {
                panic!("expected mix result")
            };
            let [opening, repeat] = &files[..] else {
                panic!("expected two files");
            };
            assert_eq!(opening.role, ExportRole::Intro);
            assert_eq!(opening.godot_loop_offset, None);
            assert_eq!(repeat.role, ExportRole::Loop);
            assert_eq!(repeat.godot_loop_offset, Some(0.0));
            assert_eq!(
                read_wav_header(&opening.path).unwrap().frames,
                opening_frames
            );
            assert_eq!(read_wav_header(&repeat.path).unwrap().frames, 11_025);
            // The encoder appends a 60-byte sampler chunk after the audio data.
            let bytes = fs::read(&repeat.path).unwrap();
            let marker = &bytes[bytes.len() - 68..];
            assert_eq!(&marker[..4], b"smpl");
            assert_eq!(u32::from_le_bytes(marker[52..56].try_into().unwrap()), 0);
            assert_eq!(
                u32::from_le_bytes(marker[56..60].try_into().unwrap()),
                11_024
            );
            let events = events.into_inner();
            assert!(matches!(
                events.first(),
                Some(ExportProgress::Planned { .. })
            ));
            assert!(
                events
                    .iter()
                    .any(|p| matches!(p, ExportProgress::ChunkRendered { .. }))
            );
            assert!(
                events
                    .iter()
                    .any(|p| matches!(p, ExportProgress::Encoded { .. }))
            );
            assert!(matches!(
                &events[events.len() - 3..],
                [
                    ExportProgress::Writing,
                    ExportProgress::Written { .. },
                    ExportProgress::Written { .. }
                ]
            ));
        }
    }

    #[test]
    fn the_open_projects_recording_is_exported() {
        const TAKE: &str = "const meta = { bpm: 240, meter: '1/4', sections: [{ name: 'body', bars: 1, loop: true }] };\nsamples({ take: 'recording:take' });\nsong(meta, { body: s('take') })";
        let mut f = Fixture::new();
        f.request.preset = None;
        let preview = f.preview();
        let error = f.run(TAKE, &preview, false, &|_| {}).unwrap_err();
        assert!(
            error
                .message
                .contains("recording 'take' not found: this project has no recordings/take.wav"),
            "{error:?}"
        );
        assert!(!preview[0].path.exists());

        let samples: Vec<f32> = (0..8_000).map(|i| (i % 100) as f32 / 200.0).collect();
        let wav = strudeland_render::encode::wav::encode_wav(
            &[samples.clone(), samples],
            44_100,
            strudeland_render::BitDepth::F32,
        )
        .unwrap();
        let path = f.project.recording_wav_path("take");
        fs::write(&path, wav).unwrap();
        // Changed after the plan: refused, and the next export plays it.
        let error = f
            .run(TAKE, &preview, false, &|event| {
                if matches!(event, ExportProgress::Planned { .. }) {
                    let file = fs::File::options().write(true).open(&path).unwrap();
                    file.set_modified(std::time::UNIX_EPOCH).unwrap();
                }
            })
            .unwrap_err();
        assert!(
            error
                .message
                .contains("recording 'take' changed while rendering, render again"),
            "{error:?}"
        );
        assert!(!preview[0].path.exists());
        f.run(TAKE, &preview, false, &|_| {}).unwrap();
        // 24-bit stereo, leveled: the shape of the sawtooth is the take's.
        let bytes = fs::read(&preview[0].path).unwrap();
        let left = |frame: usize| {
            let at = 44 + frame * 6;
            i32::from_le_bytes([0, bytes[at], bytes[at + 1], bytes[at + 2]])
        };
        assert!(left(1_299) > 1 << 20, "{}", left(1_299));
        let ratio = f64::from(left(1_299)) / f64::from(left(1_250));
        assert!((ratio - 99.0 / 50.0).abs() < 0.01, "{ratio}");
        // After the take, only dither.
        assert!(left(10_000).abs() < 1 << 12, "{}", left(10_000));
    }

    #[test]
    fn a_collision_during_publish_preserves_the_new_file_and_reports_partial_output() {
        let mut f = Fixture::new();
        for custom in [false, true] {
            if custom {
                f.pick();
            }
            let preview = f.preview();
            let collision = &preview[1].path;
            let e = f
                .run(BODY, &preview, false, &|p| {
                    if matches!(p, ExportProgress::Written { .. }) {
                        fs::write(collision, b"concurrent file").unwrap();
                    }
                })
                .unwrap_err();
            assert_eq!(e.written, [preview[0].path.clone()]);
            assert!(read_wav_header(&preview[0].path).is_some());
            assert_eq!(fs::read(collision).unwrap(), b"concurrent file");
        }
    }

    #[test]
    fn export_messages_keep_their_wording() {
        use std::io;
        use strudeland_project::ProjectError;
        use strudeland_render::{HostError, LengthProblem, RenderError};
        let outside = ProjectError::PathOutsideProject("renders/x.wav".into());
        let outside_text = outside.to_string();
        let cases: Vec<(export::Error, &str)> = vec![
            (
                export::Error::Render(RenderError::Encode("boom".into())),
                "encode failed: boom",
            ),
            (
                export::Error::Project {
                    at: "/p/renders".into(),
                    source: outside,
                },
                &outside_text,
            ),
            (
                export::Error::OverSource {
                    path: "/p/recordings/take.wav".into(),
                    source: strudeland_project::SourceFile::Recording,
                },
                "/p/recordings/take.wav is a recording of a project; choose another output file",
            ),
            (
                export::Error::FolderChanged {
                    path: "/out".into(),
                },
                "the selected output folder changed: /out",
            ),
            (
                export::Error::FolderUnreadable {
                    path: "/out".into(),
                    source: io::Error::other("gone"),
                },
                "gone",
            ),
            (export::Error::InvalidSongName, "invalid song filename"),
            (
                export::Error::RolesMismatch { extra_intro: false },
                "the rendered files do not match the preview",
            ),
            (
                export::Error::PreviewMismatch,
                "the output files changed; review the new preview before exporting",
            ),
            (
                export::Error::ReplacementNotApproved,
                "replacement requires confirmation",
            ),
            (export::Error::PreviewRequired, "the export has no preview"),
            (
                export::Error::Render(RenderError::Plan(HostError::MetaFlag {
                    problem: Some(LengthProblem::NoSections),
                    message:
                        "this song has no sections; pass --length N to say how many bars to render"
                            .into(),
                })),
                "this song has no sections; choose a length in bars",
            ),
            (
                export::Error::Render(RenderError::Plan(HostError::MetaFlag {
                    problem: Some(LengthProblem::PresetWithoutLoop),
                    message:
                        "--preset needs meta.loop or a section with loop: true in meta.sections"
                            .into(),
                })),
                "loop export needs a meta.loop range or a section with loop: true",
            ),
            (
                // A problem the host could not parse keeps the planner's message.
                export::Error::Render(RenderError::Plan(HostError::MetaFlag {
                    problem: None,
                    message: "pass --length N".into(),
                })),
                "pass --length N",
            ),
            (
                export::Error::Render(RenderError::Plan(HostError::Eval("boom".into()))),
                "eval: boom",
            ),
            (
                export::Error::Render(RenderError::Plan(HostError::Meta("bad".into()))),
                "meta: bad",
            ),
        ];
        for (error, text) in cases {
            let label = format!("{error:?}");
            let e = run_error(error.into());
            assert_eq!(e.message, text, "{label}");
            assert!(matches!(e.kind, CommandErrorKind::Other), "{label}");
            assert!(e.written.is_empty(), "{label}");
        }
        let e = run_error(export::RunError {
            written: vec![export::WrittenPath {
                path: "renders/main-intro.wav".into(),
                absolute: "/abs/renders/main-intro.wav".into(),
            }],
            failed: Some("renders/main-loop.wav".into()),
            source: Box::new(export::Error::RolesMismatch { extra_intro: true }),
        });
        assert_eq!(e.message, "the rendered files do not match the preview");
        assert_eq!(e.written, [PathBuf::from("renders/main-intro.wav")]);
    }

    #[cfg(unix)]
    #[test]
    fn preview_order_is_the_apps() {
        let f = Fixture::new();
        let renders = f.project.root().join("renders");
        let intro = renders.join("main-intro.wav");
        fs::create_dir(&intro).unwrap();
        let outside = f.dir.path().join("elsewhere.wav");
        fs::write(&outside, b"x").unwrap();
        std::os::unix::fs::symlink(&outside, renders.join("main-loop.wav")).unwrap();
        let e = f.request.prepare(&f.project, &f.state).unwrap_err();
        assert_eq!(
            e.message,
            format!("{}: not a regular output file", intro.display())
        );
        assert!(e.written.is_empty());
    }
}

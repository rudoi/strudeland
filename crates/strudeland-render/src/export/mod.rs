//! One export, shared by `strudeland render` and the desktop export: the request, where its
//! files go, the role table, the preview, render, the role check, the ordered publish of a mix
//! and the typed errors. Each caller keeps its adapter (flags or IPC, wording, progress).
//!
//! 1. [`check_length_for_preset`]: the loop-preset length rule, called by each adapter at its
//!    own point.
//! 2. [`prepare`] (the CLI: resolve only, primary role first, no stats) or
//!    [`prepare_previewed`] (the app: per role, resolve then stat, in table order; the
//!    [`Preview`]). Neither creates anything.
//! 3. [`Prepared::run`]: render and publish.
//!
//! [`dialog_text`] is the dialog's wording of the planner's length problems.

mod destination;
mod error;
mod pipeline;
mod publish;
mod request;
mod wording;

use std::cell::RefCell;
use std::path::{Path, PathBuf};

pub use destination::{Destination, Preview, PreviewFile};
pub use error::{Error, RunError, WrittenPath, over_source};
pub use pipeline::{Pipeline, RealPipeline};
pub(crate) use publish::publish_file;
pub use publish::{PublishStep, ReplacePolicy, check_chosen_folder};
pub(crate) use request::roles;
pub use request::{ExportProblem, Kind, Request, check_length_for_preset};
pub use wording::dialog_text;

use destination::{MixNames, Place, stem_target};
use publish::Mode;
use strudeland_project::{ProjectSnapshot, SourceFile, render_exists};

use crate::{
    BitDepth, EncoderOptions, ExportFile, ExportPreset, ExportRole, LoopPoints, Loudness,
    OutputOptions, Progress, RenderOptions, StemExport, StemGrouping, StemTarget, Summary,
};

/// One mix file's destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) role: ExportRole,
    pub(crate) path: PathBuf,
}

/// A request with its destination resolved. Nothing has been created.
#[derive(Debug)]
pub struct Prepared {
    request: Request,
    targets: Targets,
}

#[derive(Debug)]
enum Targets {
    Mix {
        files: Vec<Target>,
        place: Place,
    },
    Stems {
        grouping: StemGrouping,
        target: StemTarget,
    },
}

/// Resolves the destination without touching a mix target (the CLI): the roles are resolved in
/// reverse table order, primary first, and stored in table order. A stem set's availability is
/// left to the render.
///
/// This assumes `check_length_for_preset` already passed (each adapter calls it at its own
/// point); a loop preset with a non-clip length is the caller's error.
pub fn prepare(request: Request, destination: Destination) -> Result<Prepared, Error> {
    resolve(request, destination, false).map(|(prepared, _)| prepared)
}

/// Resolves the destination and previews it (the app): each mix role in table order is
/// resolved, then checked for an existing file, before the next; a stem set's directory must be
/// available.
///
/// Like [`prepare`], this assumes `check_length_for_preset` already passed (each adapter calls
/// it at its own point); a loop preset with a non-clip length is the caller's error.
pub fn prepare_previewed(
    request: Request,
    destination: Destination,
) -> Result<(Prepared, Preview), Error> {
    resolve(request, destination, true)
}

/// Resolves the destination. With `stat` (the app), mix roles go in table order and each is
/// checked for an existing file before the next is resolved, and a stem set's directory must be
/// available. Without it (the CLI), mix roles go in reverse table order, nothing is checked and
/// the returned preview, whose `exists` are all false, is for discarding.
fn resolve(
    request: Request,
    destination: Destination,
    stat: bool,
) -> Result<(Prepared, Preview), Error> {
    let (targets, preview) = match &request.kind {
        Kind::Mix { preset, output } => {
            let (place, stem) = Place::for_mix(&request, destination)?;
            let names = MixNames {
                request: &request,
                preset: *preset,
                ext: output.encoder.format().ext(),
                place: &place,
                stem: &stem,
            };
            let mut order = roles(*preset).to_vec();
            if !stat {
                order.reverse();
            }
            let mut preview = Vec::with_capacity(order.len());
            for role in order {
                let path = names.path(role)?;
                if stat {
                    refuse_source(&path, &request.song)?;
                }
                let exists = stat
                    && render_exists(&path).map_err(|source| Error::Project {
                        at: path.clone(),
                        source,
                    })?;
                preview.push(PreviewFile { role, path, exists });
            }
            if !stat {
                preview.reverse();
            }
            let files = preview
                .iter()
                .map(|file| Target {
                    role: file.role,
                    path: file.path.clone(),
                })
                .collect();
            (Targets::Mix { files, place }, Preview::Mix(preview))
        }
        Kind::Stems { grouping } => {
            let target = stem_target(&request, destination)?;
            if stat {
                target.check_available().map_err(Error::Render)?;
            }
            let directory = target.path().to_owned();
            (
                Targets::Stems {
                    grouping: *grouping,
                    target,
                },
                Preview::Stems { directory },
            )
        }
    };
    Ok((Prepared { request, targets }, preview))
}

/// Whether nothing is at `path`, not even a link that leads nowhere.
fn is_free(path: &Path) -> bool {
    path.symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// Refuses a mix file that would replace a file the project is made of.
fn refuse_source(path: &Path, song: &Path) -> Result<(), Error> {
    match SourceFile::at(path, song) {
        Ok(None) => Ok(()),
        Ok(Some(source)) => Err(Error::OverSource {
            path: path.to_owned(),
            source,
        }),
        Err(source) => Err(Error::Project {
            at: path.to_owned(),
            source,
        }),
    }
}

/// A step of an export, reported from the calling thread.
#[derive(Debug)]
pub enum Event<'a> {
    /// A pipeline step, forwarded unchanged.
    Pipeline(Progress),
    /// A mix only: once, after the render and the role check, before the first file.
    Publishing,
    /// A mix only: one file was published. Reported before the next file is published.
    /// `new_warnings` are the file's warnings not reported for an earlier file of this export.
    Written {
        file: &'a Published,
        new_warnings: &'a [String],
    },
}

/// A published mix file.
#[derive(Debug, Clone, PartialEq)]
pub struct Published {
    pub role: ExportRole,
    /// The resolved target (the app reports this).
    pub path: PathBuf,
    /// `path` made absolute, or `path` when that fails (the CLI prints this).
    pub absolute: PathBuf,
    pub summary: Summary,
    pub loop_points: Option<LoopPoints>,
}

/// A finished export.
#[derive(Debug)]
// Built once per export, so the stem set's summary is not boxed.
#[allow(clippy::large_enum_variant)]
pub enum Finished {
    Mix {
        preset: Option<ExportPreset>,
        files: Vec<Published>,
        /// Every file's warnings, first seen first, without repeats.
        warnings: Vec<String>,
    },
    Stems {
        grouping: StemGrouping,
        export: StemExport,
    },
}

impl Prepared {
    /// The mix files in table order; empty for a stem set.
    #[cfg(test)]
    pub(crate) fn targets(&self) -> &[Target] {
        match &self.targets {
            Targets::Mix { files, .. } => files,
            Targets::Stems { .. } => &[],
        }
    }

    /// The stem set's directory; `None` for a mix.
    #[cfg(test)]
    pub(crate) fn stem_directory(&self) -> Option<&std::path::Path> {
        match &self.targets {
            Targets::Mix { .. } => None,
            Targets::Stems { target, .. } => Some(target.path()),
        }
    }

    /// The mix preset; `None` for a plain mix and for a stem set.
    pub fn preset(&self) -> Option<ExportPreset> {
        match &self.request.kind {
            Kind::Mix { preset, .. } => *preset,
            Kind::Stems { .. } => None,
        }
    }

    /// Renders and publishes. A mix that would replace a file the project is made of is refused
    /// ([`Error::OverSource`]). It is checked against the policy and the preview before it
    /// renders, then its files are published in table order. A stem set ignores the policy
    /// and the preview: it never replaces. `project` is what the song may use of its project,
    /// captured by the caller.
    pub fn run(
        self,
        pipeline: &mut dyn Pipeline,
        code: &str,
        policy: ReplacePolicy,
        preview: Option<&Preview>,
        project: ProjectSnapshot,
        progress: &dyn Fn(Event<'_>),
    ) -> Result<Finished, RunError> {
        let preset = self.preset();
        let Prepared { request, targets } = self;
        let output = match &request.kind {
            Kind::Mix { output, .. } => *output,
            Kind::Stems { .. } => OutputOptions {
                loudness: Loudness::Off,
                encoder: EncoderOptions::Wav {
                    bit_depth: BitDepth::F32,
                },
            },
        };
        let opts = RenderOptions {
            instruments: project.instruments,
            recordings: project.recordings,
            length: request.length.clone(),
            jobs: request.jobs,
            plan_timeout: request.plan_timeout,
            include_events: false,
            output,
        };
        match targets {
            Targets::Mix { files, place } => run_mix(
                pipeline,
                code,
                &opts,
                MixRun {
                    song: &request.song,
                    preset,
                    files,
                    place,
                    policy,
                    preview,
                },
                progress,
            ),
            Targets::Stems { grouping, target } => {
                run_stems(pipeline, code, &opts, grouping, &target, progress)
            }
        }
    }
}

struct MixRun<'a> {
    song: &'a Path,
    preset: Option<ExportPreset>,
    files: Vec<Target>,
    place: Place,
    policy: ReplacePolicy,
    preview: Option<&'a Preview>,
}

/// Each file's publish mode, from the policy and the approved preview. Nothing has rendered.
fn modes(
    files: &[Target],
    policy: ReplacePolicy,
    preview: Option<&Preview>,
) -> Result<Vec<Mode>, Error> {
    let ReplacePolicy::CreateNew { approved } = policy else {
        return Ok(vec![Mode::Write { verify: false }; files.len()]);
    };
    let snapshot = match preview {
        None => return Err(Error::PreviewRequired),
        Some(Preview::Mix(snapshot)) => snapshot,
        Some(Preview::Stems { .. }) => return Err(Error::PreviewMismatch),
    };
    if !snapshot
        .iter()
        .map(|file| (file.role, &file.path))
        .eq(files.iter().map(|target| (target.role, &target.path)))
    {
        return Err(Error::PreviewMismatch);
    }
    if !approved && snapshot.iter().any(|file| file.exists) {
        return Err(Error::ReplacementNotApproved);
    }
    Ok(snapshot
        .iter()
        .map(|file| {
            if file.exists {
                Mode::Write { verify: true }
            } else {
                Mode::Create
            }
        })
        .collect())
}

fn run_mix(
    pipeline: &mut dyn Pipeline,
    code: &str,
    opts: &RenderOptions,
    run: MixRun<'_>,
    progress: &dyn Fn(Event<'_>),
) -> Result<Finished, RunError> {
    let MixRun {
        song,
        preset,
        files,
        place,
        policy,
        preview,
    } = run;
    for target in &files {
        refuse_source(&target.path, song)?;
    }
    let modes = modes(&files, policy, preview)?;
    let forward = |p| progress(Event::Pipeline(p));
    let rendered = match preset {
        None => pipeline.render(code, opts, &forward).map(|output| {
            vec![ExportFile {
                role: ExportRole::Single,
                output,
                loop_points: None,
            }]
        }),
        Some(preset) => pipeline.render_export(code, opts, preset, &forward),
    }
    .map_err(Error::Render)?;
    if !rendered
        .iter()
        .map(|file| file.role)
        .eq(files.iter().map(|target| target.role))
    {
        let extra_intro = rendered.iter().any(|f| f.role == ExportRole::Intro)
            && !files.iter().any(|t| t.role == ExportRole::Intro);
        return Err(Error::RolesMismatch { extra_intro }.into());
    }
    progress(Event::Publishing);
    let mut published: Vec<Published> = Vec::with_capacity(files.len());
    let mut seen: Vec<String> = Vec::new();
    for (index, ((file, target), mode)) in rendered.into_iter().zip(files).zip(modes).enumerate() {
        // Looked at before the check for sources: what appears after it is not replaced.
        let free = mode == (Mode::Write { verify: false }) && is_free(&target.path);
        let mut publish = |mode| {
            // Again now: a render can take minutes, and a recording may have been saved meanwhile.
            refuse_source(&target.path, song)?;
            let step = PublishStep {
                index,
                role: target.role,
                path: &target.path,
                mode,
                place: &place,
            };
            pipeline.publish(&step, &file.output.bytes)
        };
        let publish = if free {
            match publish(Mode::Create) {
                Err(e) if e.is_unsupported() => publish(mode),
                result => result,
            }
        } else {
            publish(mode)
        };
        if let Err(source) = publish {
            return Err(RunError {
                source: Box::new(source),
                written: published
                    .iter()
                    .map(|file| WrittenPath {
                        path: file.path.clone(),
                        absolute: file.absolute.clone(),
                    })
                    .collect(),
                failed: Some(target.path),
            });
        }
        let mut new_warnings = Vec::new();
        for warning in &file.output.summary.warnings {
            if !seen.contains(warning) {
                seen.push(warning.clone());
                new_warnings.push(warning.clone());
            }
        }
        let absolute = std::path::absolute(&target.path).unwrap_or_else(|_| target.path.clone());
        published.push(Published {
            role: file.role,
            path: target.path,
            absolute,
            summary: file.output.summary,
            loop_points: file.loop_points,
        });
        if let Some(file) = published.last() {
            progress(Event::Written {
                file,
                new_warnings: &new_warnings,
            });
        }
    }
    Ok(Finished::Mix {
        preset,
        files: published,
        warnings: seen,
    })
}

fn run_stems(
    pipeline: &mut dyn Pipeline,
    code: &str,
    opts: &RenderOptions,
    grouping: StemGrouping,
    target: &StemTarget,
    progress: &dyn Fn(Event<'_>),
) -> Result<Finished, RunError> {
    let written = RefCell::new(Vec::new());
    let result = pipeline.render_stems(code, opts, grouping, target, &|event| {
        if let Progress::Written { path } = &event {
            written.borrow_mut().push(WrittenPath {
                path: path.clone(),
                absolute: path.clone(),
            });
        }
        progress(Event::Pipeline(event));
    });
    result
        .map(|export| Finished::Stems { grouping, export })
        .map_err(|e| RunError {
            source: Box::new(Error::Render(e)),
            written: written.into_inner(),
            failed: None,
        })
}

#[cfg(test)]
mod tests;

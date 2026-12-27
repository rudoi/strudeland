//! Why an export failed. [`Error`] has no `Display`: each adapter words it.

use std::io;
use std::path::{Path, PathBuf};

use strudeland_project::{ProjectError, SourceFile};

use crate::RenderError;
use crate::output::io_error;

#[derive(Debug)]
pub enum Error {
    /// The pipeline or a resolver failed.
    Render(RenderError),
    /// A project rule or a write failed. `at` is the path the CLI names for an error that has
    /// none of its own.
    Project { at: PathBuf, source: ProjectError },
    /// The export would replace a file the project is made of, such as a recording.
    OverSource { path: PathBuf, source: SourceFile },
    /// The chosen folder is no longer the directory the user picked.
    FolderChanged { path: PathBuf },
    /// The chosen folder could not be resolved.
    FolderUnreadable { path: PathBuf, source: io::Error },
    /// The song's file name has no UTF-8 stem.
    InvalidSongName,
    /// The rendered files do not match the destinations' roles. `extra_intro` is true when the
    /// render produced an intro file the destinations have no place for.
    RolesMismatch { extra_intro: bool },
    /// The approved preview does not match the resolved destinations, or is a stem preview for
    /// a mix.
    PreviewMismatch,
    /// The preview said a file exists and the replacement was not approved.
    ReplacementNotApproved,
    /// `ReplacePolicy::CreateNew` needs the preview the user approved.
    PreviewRequired,
}

impl Error {
    /// Whether the file system has no rename that refuses an occupied name (exFAT and some
    /// network shares).
    pub(super) fn is_unsupported(&self) -> bool {
        use io::ErrorKind::{InvalidInput, Unsupported};
        matches!(
            self,
            Error::Project { source: ProjectError::Io { source, .. }, .. }
                if matches!(source.kind(), Unsupported | InvalidInput)
        )
    }
}

/// An export that stopped. `written` lists the files published before `source` stopped it;
/// empty, nothing was published.
#[derive(Debug)]
pub struct RunError {
    /// Boxed: a large `Err` variant (paths are wider on Windows) trips clippy's `result_large_err`.
    pub source: Box<Error>,
    pub written: Vec<WrittenPath>,
    /// The mix file whose publish failed (its target path); `None` for a failure before the
    /// publish and for a stem set.
    pub failed: Option<PathBuf>,
}

impl From<Error> for RunError {
    fn from(source: Error) -> Self {
        RunError {
            source: Box::new(source),
            written: Vec::new(),
            failed: None,
        }
    }
}

/// A published file: the path as resolved, and as the CLI prints it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenPath {
    pub path: PathBuf,
    pub absolute: PathBuf,
}

/// The refusal of [`Error::OverSource`], the same for the CLI and the dialog.
pub fn over_source(path: &Path, source: SourceFile) -> String {
    format!(
        "{} is {}; choose another output file",
        path.display(),
        source.describe()
    )
}

/// The pipeline's wording, which the CLI prints.
impl From<Error> for RenderError {
    fn from(error: Error) -> Self {
        match error {
            Error::Render(e) => e,
            Error::Project { at, source } => io_error(&at, source),
            Error::OverSource { path, source } => RenderError::Usage {
                flag: "--out",
                message: over_source(&path, source),
            },
            Error::FolderChanged { path } => RenderError::Io {
                path,
                source: io::Error::other("the chosen output folder changed"),
            },
            Error::FolderUnreadable { path, source } => RenderError::Io { path, source },
            Error::InvalidSongName => RenderError::Render("invalid song filename".into()),
            Error::RolesMismatch { .. } => {
                RenderError::Render("the rendered files do not match the destinations".into())
            }
            Error::PreviewMismatch => {
                RenderError::Render("the approved preview does not match the destinations".into())
            }
            Error::ReplacementNotApproved => {
                RenderError::Render("replacement requires confirmation".into())
            }
            Error::PreviewRequired => RenderError::Render("the export has no preview".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_word_as_the_pipeline_did() {
        let cases: Vec<(Error, &str)> = vec![
            (
                Error::Render(RenderError::Encode("boom".into())),
                "encode failed: boom",
            ),
            (
                Error::Project {
                    at: "/p/renders".into(),
                    source: ProjectError::InvalidRenderName("!!".into()),
                },
                "/p/renders: invalid render name \"!!\"",
            ),
            (
                Error::Project {
                    at: "/p/renders".into(),
                    source: ProjectError::Io {
                        path: "/p/renders/a.wav".into(),
                        source: io::Error::other("denied"),
                    },
                },
                "/p/renders/a.wav: denied",
            ),
            (
                Error::OverSource {
                    path: "/p/recordings/take.wav".into(),
                    source: SourceFile::Recording,
                },
                "/p/recordings/take.wav is a recording of a project; choose another output file",
            ),
            (
                Error::FolderChanged {
                    path: "/out".into(),
                },
                "/out: the chosen output folder changed",
            ),
            (
                Error::FolderUnreadable {
                    path: "/out".into(),
                    source: io::Error::other("gone"),
                },
                "/out: gone",
            ),
            (
                Error::InvalidSongName,
                "render failed: invalid song filename",
            ),
            (
                Error::RolesMismatch { extra_intro: false },
                "render failed: the rendered files do not match the destinations",
            ),
            (
                Error::PreviewMismatch,
                "render failed: the approved preview does not match the destinations",
            ),
            (
                Error::ReplacementNotApproved,
                "render failed: replacement requires confirmation",
            ),
            (
                Error::PreviewRequired,
                "render failed: the export has no preview",
            ),
        ];
        for (error, text) in cases {
            let label = format!("{error:?}");
            let e = RenderError::from(error);
            assert_eq!(e.to_string(), text, "{label}");
        }
        assert!(matches!(
            RenderError::from(Error::Render(RenderError::Usage {
                flag: "--out",
                message: "m".into()
            })),
            RenderError::Usage { flag: "--out", .. }
        ));
    }
}

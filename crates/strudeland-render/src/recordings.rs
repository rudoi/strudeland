//! The project recordings a render plays: what the planner is told about them, and their audio.

use std::collections::BTreeSet;

use strudeland_engine::{EngineJob, SampleBank, SampleBuffer};
use strudeland_host::{ProjectRecordings, RecordingInfo};
use strudeland_project::RecordingSnapshot;

use crate::RenderError;

/// The snapshot as the planning request carries it, without the folder, sizes and times.
pub(crate) fn for_planner(snapshot: &Result<RecordingSnapshot, String>) -> ProjectRecordings {
    let snapshot = match snapshot {
        Ok(snapshot) => snapshot,
        Err(reason) => return ProjectRecordings::Unreadable(reason.clone()),
    };
    let infos = snapshot
        .entries
        .iter()
        .map(|(stem, entry)| {
            let info = match entry {
                Ok(header) => RecordingInfo::Header {
                    frames: header.frames,
                    sample_rate: header.sample_rate,
                    channels: header.channels,
                },
                Err(error) => RecordingInfo::Unreadable {
                    error: error.clone(),
                },
            };
            (stem.clone(), info)
        })
        .collect();
    ProjectRecordings::Listed(infos)
}

/// Reads and decodes every recording that `jobs` name, each one once. Fails when a file is not
/// the one the song was planned with.
pub(crate) fn load<'a>(
    snapshot: Option<&Result<RecordingSnapshot, String>>,
    jobs: impl IntoIterator<Item = &'a EngineJob>,
) -> Result<SampleBank, RenderError> {
    let stems: BTreeSet<&String> = jobs
        .into_iter()
        .flat_map(|job| job.samples.values())
        .flat_map(|stems| stems.lists())
        .flatten()
        .collect();
    let mut bank = SampleBank::new();
    for stem in stems {
        // The planner refuses such a song, so no plan gets here without the listing.
        let Some(Ok(snapshot)) = snapshot else {
            return Err(RenderError::render(format!(
                "the plan names the recording '{stem}', but the render has no recordings"
            )));
        };
        let unreadable = |reason: String| {
            RenderError::Recording(format!("recording '{stem}' cannot be read: {reason}"))
        };
        let bytes = snapshot
            .read(stem)
            .map_err(|e| unreadable(e.to_string()))?
            .ok_or_else(|| {
                RenderError::Recording(format!(
                    "recording '{stem}' changed while rendering, render again"
                ))
            })?;
        let buffer = SampleBuffer::from_wav(&bytes).map_err(|e| unreadable(e.to_string()))?;
        bank.insert(stem, buffer);
    }
    Ok(bank)
}

#[cfg(test)]
mod tests {
    use strudeland_project::RecordingHeader;

    use super::*;

    #[test]
    fn the_planner_is_told_headers_and_reasons() {
        let header = RecordingHeader {
            frames: 480,
            sample_rate: 48_000,
            channels: 2,
            size: 3_884,
            modified: std::time::UNIX_EPOCH,
        };
        let snapshot = RecordingSnapshot {
            dir: "/p/recordings".into(),
            entries: [
                ("a take".to_string(), Ok(header)),
                ("bad".to_string(), Err("no audio in the file".to_string())),
            ]
            .into(),
        };
        let want = [
            (
                "a take".to_string(),
                RecordingInfo::Header {
                    frames: 480,
                    sample_rate: 48_000,
                    channels: 2,
                },
            ),
            (
                "bad".to_string(),
                RecordingInfo::Unreadable {
                    error: "no audio in the file".into(),
                },
            ),
        ]
        .into();
        assert_eq!(for_planner(&Ok(snapshot)), ProjectRecordings::Listed(want));
        assert_eq!(
            for_planner(&Err("denied".into())),
            ProjectRecordings::Unreadable("denied".into())
        );
    }
}

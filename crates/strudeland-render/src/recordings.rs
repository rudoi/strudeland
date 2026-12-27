//! The project recordings a render plays: what the planner is told about them, and their audio.

use std::collections::BTreeSet;

use strudeland_engine::{EngineJob, SampleBank, SampleBuffer};
use strudeland_host::{ProjectRecordings, RecordingInfo};
use strudeland_project::{RecordingHeader, RecordingSnapshot};

use crate::RenderError;
use crate::stems::AUDIO_BUDGET_BYTES;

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
                Ok(header) => match header.cut_off() {
                    None => RecordingInfo::Header {
                        frames: header.frames,
                        sample_rate: header.sample_rate,
                        channels: header.channels,
                    },
                    // The app plays what is there; an export would be silently short.
                    Some(error) => RecordingInfo::Unreadable { error },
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

/// The bytes the recordings that `jobs` name take once decoded, known from their headers. Refuses
/// them by name, before anything is read, when decoding them would take more than the audio budget
/// of a render: a small file at a low sample rate can grow to gigabytes.
pub(crate) fn decoded_bytes<'a>(
    snapshot: Option<&Result<RecordingSnapshot, String>>,
    jobs: impl IntoIterator<Item = &'a EngineJob>,
) -> Result<u64, RenderError> {
    let Some(Ok(snapshot)) = snapshot else {
        return Ok(0);
    };
    let mut stems = BTreeSet::new();
    let mut copies = 1;
    for job in jobs {
        stems.extend(job.stems());
        copies = copies.max(1 + u64::from(job.plays_backwards()));
    }
    let headers: Vec<(&str, &RecordingHeader)> = stems
        .into_iter()
        .filter_map(|stem| Some((stem, snapshot.entries.get(stem)?.as_ref().ok()?)))
        .collect();
    let mut held = 0u64;
    // While one is decoded, its file and one channel at its own rate are in memory too.
    let mut working = 0;
    for (_, h) in &headers {
        let bytes = SampleBuffer::decoded_bytes(h.frames, h.sample_rate, h.channels);
        held = held.saturating_add(bytes.saturating_mul(copies));
        working = working.max(h.size.saturating_add(h.frames.saturating_mul(4)));
    }
    let needed = held.saturating_add(working);
    if needed <= AUDIO_BUDGET_BYTES {
        return Ok(held);
    }
    let names: Vec<String> = headers.iter().map(|(s, _)| format!("'{s}'")).collect();
    let (what, are, they) = match names.len() {
        1 => ("recording", "is", "it needs"),
        _ => ("recordings", "are", "together they need"),
    };
    Err(RenderError::Recording(format!(
        "{what} {} {are} too long to render: decoded {they} {} MiB, above the {} MiB limit for audio \
         buffers",
        names.join(", "),
        needed.div_ceil(1 << 20),
        AUDIO_BUDGET_BYTES >> 20
    )))
}

/// Reads and decodes every recording that `jobs` name, each one once. Fails when a file is not
/// the one the song was planned with. [`decoded_bytes`] has checked that they fit.
pub(crate) fn load<'a>(
    snapshot: Option<&Result<RecordingSnapshot, String>>,
    jobs: impl IntoIterator<Item = &'a EngineJob>,
) -> Result<SampleBank, RenderError> {
    let stems: BTreeSet<&str> = jobs.into_iter().flat_map(EngineJob::stems).collect();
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
    use super::*;

    #[test]
    fn the_planner_is_told_headers_and_reasons() {
        let header = RecordingHeader {
            frames: 480,
            sample_rate: 48_000,
            channels: 2,
            missing: 0,
            size: 3_884,
            stamp: "a".into(),
        };
        let cut = RecordingHeader {
            missing: 20,
            ..header.clone()
        };
        let snapshot = RecordingSnapshot {
            dir: "/p/recordings".into(),
            entries: [
                ("a take".to_string(), Ok(header)),
                ("bad".to_string(), Err("no audio in the file".to_string())),
                ("cut".to_string(), Ok(cut)),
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
            (
                "cut".to_string(),
                RecordingInfo::Unreadable {
                    error: "the file is cut off: 480 of 500 frames are there".into(),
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

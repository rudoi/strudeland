//! What an export must never write over: the files a project is made of.

use std::fs;
use std::io;
use std::path::Path;

use same_file::Handle;

use crate::instruments::INSTRUMENTS_DIR;
use crate::project::{MANIFEST_FILE, Project, SONG_EXT, SONGS_DIR};
use crate::recordings::RECORDINGS_DIR;
use crate::{ProjectError, recording_dir_entries};

/// A file that audio must not replace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceFile {
    /// Any file in a project's `recordings/`.
    Recording,
    /// The song that is rendered, or a `.js` file in a project's `songs/`.
    Song,
    /// Any file in a project's `instruments/`.
    Instrument,
    /// A project's `project.json`.
    Manifest,
}

impl SourceFile {
    /// Words that follow the path and "is".
    pub fn describe(self) -> &'static str {
        match self {
            SourceFile::Recording => "a recording of a project",
            SourceFile::Song => "a song",
            SourceFile::Instrument => "an instrument of a project",
            SourceFile::Manifest => "the settings file of a project",
        }
    }

    /// The source file that writing to `target` would replace, for a render of `song`. Files are
    /// compared by identity, so a symlink, a hard link, another case or `..` in the path makes no
    /// difference. `None` when nothing is at `target`: a new file replaces nothing, wherever it is.
    pub fn at(target: &Path, song: &Path) -> Result<Option<SourceFile>, ProjectError> {
        SourceFile::among(target, song, None)
    }

    /// [`SourceFile::at`] for a song that takes its recordings from the folder `recordings`, in
    /// no project: every file in it is one, too.
    pub fn among(
        target: &Path,
        song: &Path,
        recordings: Option<&Path>,
    ) -> Result<Option<SourceFile>, ProjectError> {
        let folder = recordings
            .map(|dir| dir.canonicalize().map_err(|e| ProjectError::io(dir, e)))
            .transpose()?;
        let in_folder = |path: &Path| folder.as_ref().is_some_and(|dir| path.starts_with(dir));
        let failed = |e| ProjectError::io(target, e);
        // The name itself, and what it leads to when it is a link. Both must be free of sources.
        match fs::symlink_metadata(target) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failed(e)),
        }
        let (Some(name), parent) = (target.file_name(), parent_of(target)) else {
            return Ok(None);
        };
        let named = parent.canonicalize().map_err(failed)?.join(name);
        if in_folder(&named) {
            return Ok(Some(SourceFile::Recording));
        }
        if let Some(source) = source_by_place(&named)? {
            return Ok(Some(source));
        }
        // A link that leads nowhere, or something that is no file and that no write replaces.
        match fs::metadata(target) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Ok(None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failed(e)),
        }
        let real = target.canonicalize().map_err(failed)?;
        if in_folder(&real) {
            return Ok(Some(SourceFile::Recording));
        }
        if let Some(source) = source_by_place(&real)? {
            return Ok(Some(source));
        }
        let file = Handle::from_path(target).map_err(failed)?;
        if is_file(&file, song) {
            return Ok(Some(SourceFile::Song));
        }
        // A hard link elsewhere to a recording of the song's own project, or of the folder.
        let holds = |entries: fs::ReadDir| {
            entries.flatten().any(|entry| {
                entry.file_type().is_ok_and(|kind| kind.is_file()) && is_file(&file, &entry.path())
            })
        };
        if let Some((project, _)) = Project::find(song)
            && let Some(entries) = recording_dir_entries(project.root())?
            && holds(entries)
        {
            return Ok(Some(SourceFile::Recording));
        }
        if let Some(dir) = &folder
            && holds(fs::read_dir(dir).map_err(|e| ProjectError::io(dir, e))?)
        {
            return Ok(Some(SourceFile::Recording));
        }
        Ok(None)
    }
}

fn parent_of(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if parent != Path::new("") => parent,
        _ => Path::new("."),
    }
}

/// Whether `path` is the file (or folder) behind `file`. What cannot be opened is not.
fn is_file(file: &Handle, path: &Path) -> bool {
    Handle::from_path(path).is_ok_and(|other| other == *file)
}

/// The kind of source a file at `path`, whose folder is canonical, is because of where it lies.
fn source_by_place(path: &Path) -> Result<Option<SourceFile>, ProjectError> {
    let Some(folder) = path.parent() else {
        return Ok(None);
    };
    let is_project = |root: &Path| root.join(MANIFEST_FILE).is_file();
    if is_project(folder) {
        let manifest = Handle::from_path(folder.join(MANIFEST_FILE))
            .map_err(|e| ProjectError::io(folder.join(MANIFEST_FILE), e))?;
        if is_file(&manifest, path) {
            return Ok(Some(SourceFile::Manifest));
        }
    }
    let is_song = || {
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(&SONG_EXT[1..]))
    };
    for dir in folder.ancestors() {
        let Some(root) = dir.parent().filter(|root| is_project(root)) else {
            continue;
        };
        let here = Handle::from_path(dir).map_err(|e| ProjectError::io(dir, e))?;
        let is = |name: &str| is_file(&here, &root.join(name));
        if is(RECORDINGS_DIR) {
            return Ok(Some(SourceFile::Recording));
        }
        if is(INSTRUMENTS_DIR) {
            return Ok(Some(SourceFile::Instrument));
        }
        if is(SONGS_DIR) && is_song() {
            return Ok(Some(SourceFile::Song));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    struct Fixture {
        dir: tempfile::TempDir,
        root: PathBuf,
        song: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::create(&dir.path().join("p"), "p").unwrap();
        let root = project.root().to_owned();
        fs::write(root.join("recordings/take.wav"), b"audio").unwrap();
        fs::write(root.join("instruments/pad.json"), b"{}").unwrap();
        fs::create_dir_all(root.join("renders")).unwrap();
        fs::write(root.join("renders/main.wav"), b"old").unwrap();
        let song = root.join("songs/main.js");
        Fixture { dir, root, song }
    }

    impl Fixture {
        fn at(&self, target: impl AsRef<Path>) -> Option<SourceFile> {
            SourceFile::at(&self.root.join(target), &self.song).unwrap()
        }
    }

    #[test]
    fn the_files_of_a_project_are_sources() {
        let f = fixture();
        fs::write(f.root.join("recordings/notes.txt"), b"any file").unwrap();
        fs::create_dir(f.root.join("recordings/old")).unwrap();
        fs::write(f.root.join("recordings/old/a.wav"), b"kept").unwrap();
        for (path, source) in [
            ("recordings/take.wav", SourceFile::Recording),
            ("recordings/notes.txt", SourceFile::Recording),
            ("recordings/old/a.wav", SourceFile::Recording),
            ("songs/main.js", SourceFile::Song),
            ("instruments/pad.json", SourceFile::Instrument),
            ("project.json", SourceFile::Manifest),
        ] {
            assert_eq!(f.at(path), Some(source), "{path}");
        }
    }

    #[test]
    fn renders_and_new_files_are_not() {
        let f = fixture();
        for path in [
            "renders/main.wav",
            "renders/new.wav",
            "recordings/new.wav",
            "songs/new.js",
            "missing/new.wav",
        ] {
            assert_eq!(f.at(path), None, "{path}");
        }
        // A bounce kept beside the songs may be written again.
        fs::write(f.root.join("songs/main.wav"), b"bounce").unwrap();
        assert_eq!(f.at("songs/main.wav"), None);
        // A folder of this name outside a project is only a folder.
        let plain = f.dir.path().join("recordings");
        fs::create_dir(&plain).unwrap();
        fs::write(plain.join("a.wav"), b"x").unwrap();
        assert_eq!(f.at(plain.join("a.wav")), None);
    }

    #[test]
    fn another_project_and_a_song_outside_one_count_too() {
        let f = fixture();
        let other = Project::create(&f.dir.path().join("q"), "q").unwrap();
        let take = other.root().join("recordings/b.wav");
        fs::write(&take, b"b").unwrap();
        assert_eq!(f.at(&take), Some(SourceFile::Recording));
        let loose = f.dir.path().join("loose.wav");
        fs::write(&loose, b"note('c')").unwrap();
        assert_eq!(
            SourceFile::at(&loose, &loose).unwrap(),
            Some(SourceFile::Song)
        );
    }

    #[test]
    fn every_spelling_of_a_file_is_the_same_file() {
        let f = fixture();
        let take = f.root.join("recordings/take.wav");
        assert_eq!(
            f.at("renders/../recordings/./take.wav"),
            Some(SourceFile::Recording)
        );
        let hard = f.dir.path().join("hard.wav");
        fs::hard_link(&take, &hard).unwrap();
        assert_eq!(f.at(&hard), Some(SourceFile::Recording));
        // Where the file system ignores case, another case names the same file.
        let upper = f.root.join("RECORDINGS/TAKE.WAV");
        let same = upper.exists().then_some(SourceFile::Recording);
        assert_eq!(f.at(&upper), same);
    }

    #[test]
    fn links_lead_to_the_file() {
        let f = fixture();
        let link = f.dir.path().join("link.wav");
        crate::test_symlink!(f.root.join("recordings/take.wav"), &link).unwrap();
        assert_eq!(f.at(&link), Some(SourceFile::Recording));
        let folder = f.dir.path().join("folder");
        crate::test_symlink!(f.root.join("recordings"), &folder).unwrap();
        assert_eq!(f.at(folder.join("take.wav")), Some(SourceFile::Recording));
        // The link in the folder is a file of the folder, wherever it leads.
        let inside = f.root.join("recordings/linked.wav");
        crate::test_symlink!(f.root.join("renders/main.wav"), &inside).unwrap();
        assert_eq!(f.at(&inside), Some(SourceFile::Recording));
        let render = f.dir.path().join("render.wav");
        crate::test_symlink!(f.root.join("renders/main.wav"), &render).unwrap();
        assert_eq!(f.at(&render), None);
        let nowhere = f.dir.path().join("nowhere.wav");
        crate::test_symlink!(f.root.join("gone.wav"), &nowhere).unwrap();
        assert_eq!(f.at(&nowhere), None);
    }
}

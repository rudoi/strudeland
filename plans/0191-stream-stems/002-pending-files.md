# Stage 2: pending files and discard for render sets

## Goal

A render set can create a file that is written to over time at chosen offsets, publish it
without replacing anything, and remove it and the set when a render fails. This is the
proposal's "Pending files in the set" and the discard half of "Reserving, publishing and
discarding the set".

## Prerequisites

None (independent of stage 1).

## Implementation

In `crates/strudeland-project/src/project.rs` and its tests:

- `RenderSet` becomes `RenderSet(Arc<ScopedDirectory>)`. Existing methods keep their behavior.
- `RenderSet::create_pending(name, header, data_len)` returns a `PendingFile`: it creates the
  temporary file (`.strudeland.tmp-<pid>-<n>`, `EXCL`), writes `header`, sets the file's length
  to `header.len() + data_len`, and keeps no open handle. Validate `name` as `create_file` does.
- `PendingFile::write_at(offset, bytes)` reopens the temporary file by name and writes all of
  `bytes` at `header_len + offset`: on Linux and macOS `openat` on the held directory handle then
  `write_all_at`, on Windows the canonical path and a `seek_write` loop that handles a short
  write. It checks the directory identity as `publish` does. Refuse a write past the sized length
  with an error before touching the file.
- `PendingFile::publish(self)` renames the temporary file to its name without replacing (the
  same `renameat` `NOREPLACE` and `move_noreplace` as `create_file`), after the identity check.
  An occupied name is refused and the temporary file is removed.
- Dropping a `PendingFile` that was not published unlinks its temporary file (`unlinkat` on the
  held handle on Linux and macOS, `remove_file` on Windows), ignoring errors.
- `RenderSet::discard(self)` removes the directory with `remove_dir`, never `remove_dir_all`,
  ignoring errors. On Windows the directory handle must be released first (its share mode does
  not allow delete), so `discard` takes the set by value and drops the handle before removing.
  Pending files hold a clone of the `Arc`, so document that callers drop them first.
- `Project::create_render_set` also reports whether it created the project's `renders/` folder.
  Return it in a way that keeps existing callers compiling with the smallest change: a new method
  that returns `(RenderSet, bool)` and have the old name call it, or a field on a returned
  struct. Also discard the set when a step after creating its directory fails (the
  `canonical_path` check at the end).
- Add a small helper on `Project` or the set that removes an empty `renders/` folder with
  `remove_dir`, ignoring errors, for the caller to use after a discard when it created the folder.

## Validation

Tests in `strudeland-project`:

- Write a pending file in a shuffled order of offsets, publish it, and read back the expected
  bytes (header, then data), with the length unchanged.
- A write past the end is refused and leaves the file untouched.
- Publishing over an existing name is refused and leaves no temporary file.
- A second pending file with the same name is refused.
- Dropping a pending file removes its temporary file; the set directory is empty afterwards.
- `discard` removes an empty set directory; with a leftover file it leaves the directory and
  returns without error.
- A set directory moved after reservation fails `write_at` and `publish` with the existing
  "reserved render directory changed" message, and leaves no temporary file in either place.
- The created-`renders/` flag is true when the folder was created and false when it existed.
- `cargo test -p strudeland-project`.
- Check the Windows code by reading it against `cargo check --target x86_64-pc-windows-msvc` if
  that target is installed; otherwise state in the commit's review notes that CI covers it.

## Commit message

`feat(project): pending files and discard for render sets`

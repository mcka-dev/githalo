use super::*;
use std::{
    sync::{Mutex, RwLock},
    thread,
};

const CHUNK: usize = 128;
pub(crate) const BATCH_PROGRESS_THRESHOLD: usize = 2 * CHUNK;

impl Repo<'_> {
    // Each Git process owns its index. Only the caller publishes the verified result.
    pub(super) fn stage_batch(
        &self,
        index: &Path,
        files: &[&FileChange],
        progress: &mut (dyn FnMut(usize, usize) + Send),
    ) -> Result<(), String> {
        progress(0, files.len());
        // Keep both sides of renames in the same Git operation.
        if files.iter().any(|f| f.kind == ChangeKind::Renamed) {
            self.stage_files(index, None, files)?;
            progress(files.len(), files.len());
            return Ok(());
        }
        let mut paths = Vec::with_capacity(files.len());
        let mut deleted = Vec::new();
        for &file in files {
            if file.kind == ChangeKind::Deleted {
                deleted.push(file);
            } else {
                paths.push(file.path.as_path());
            }
        }
        // A deleted file may have become a directory. Never pass it to recursive git add.
        let before = if deleted.is_empty() {
            self.entries(Some(index))?
        } else {
            self.stage_files(index, None, &deleted)?
        };
        if !deleted.is_empty() {
            progress(deleted.len(), files.len());
        }
        if paths.is_empty() {
            return Ok(());
        }

        let exists = index.try_exists().map_err(io_error)?;
        let workers = if crate::wsl::is_wsl_path(&self.worktree.root) {
            1
        } else {
            let bytes = if exists {
                index.metadata().map_err(io_error)?.len()
            } else {
                0
            };
            let copies = (64 * 1024 * 1024 / bytes.max(1)).clamp(1, 8) as usize;
            thread::available_parallelism()
                .map_or(1, usize::from)
                .min(copies)
                .min(paths.len().div_ceil(CHUNK))
        };
        let writers = RwLock::new(());
        let state = Mutex::new((deleted.len(), progress, None::<String>));
        let stage_part = |temp: &Path, part: &[&Path]| -> Result<(), String> {
            for chunk in part.chunks(CHUNK) {
                let result = if cfg!(windows) && workers > 1 {
                    add_concurrently(&writers, || {
                        let mut command = self.command(Some(temp));
                        command.env("LC_ALL", "C");
                        Self::add_paths(command, chunk)
                    })
                } else {
                    Self::add_paths(self.command(Some(temp)), chunk)
                };
                let (done, report, failed) = &mut *state.lock().unwrap();
                if let Some(error) = failed {
                    return Err(error.clone());
                }
                result.inspect_err(|error| *failed = Some(error.clone()))?;
                *done += chunk.len();
                report(*done, files.len());
            }
            Ok(())
        };
        if workers == 1 {
            stage_part(index, &paths)?;
            return check_changed_paths(&before, &self.entries(Some(index))?, paths);
        }
        let parts = paths.chunks(paths.len().div_ceil(workers));
        thread::scope(|scope| {
            let mut jobs = Vec::with_capacity(workers);
            for (i, part) in parts.clone().enumerate() {
                let temp = index.with_file_name(format!("part-{i}"));
                jobs.push(
                    thread::Builder::new()
                        .spawn_scoped(scope, move || {
                            if exists {
                                copy_index_file(index, &temp)?;
                            }
                            stage_part(&temp, part)?;
                            Ok::<_, String>(temp)
                        })
                        .map_err(io_error)?,
                );
            }

            let mut combined = Entries::new();
            for (job, part) in jobs.into_iter().zip(parts) {
                let temp = job.join().expect("stage worker")?;
                let mut after = self.entries(Some(&temp))?;
                check_changed_paths(&before, &after, part.iter().copied())?;
                for &path in part {
                    let (key, entries) = after
                        .files
                        .remove_entry(path)
                        .ok_or_else(|| STALE_DIFF.get().to_owned())?;
                    combined.files.insert(key, entries);
                }
            }
            self.set_paths_from(index, &combined, &paths.iter().copied().collect(), before)?;
            Ok(())
        })
    }
}

// Git for Windows can lose a race publishing identical loose objects. Let all
// current writers finish, then retry only this chunk once with exclusive access.
fn add_concurrently(
    writers: &RwLock<()>,
    mut add: impl FnMut() -> Result<(), String>,
) -> Result<(), String> {
    let result = {
        let _shared = writers.read().unwrap();
        add()
    };
    if let Err(error) = &result
        && error.lines().any(|line| {
            line.contains("unable to write file ")
                && line.contains("/objects/")
                && line.contains(": Permission denied")
        })
    {
        let _exclusive = writers.write().unwrap();
        return add();
    }
    result
}

#[test]
fn retry_only_concurrent_object_writes_once() {
    let lock = RwLock::new(());
    for (error, attempts) in [
        (
            "error: unable to write file .git/objects/fa/123: Permission denied",
            2,
        ),
        (
            "error: unable to write file .git/index: Permission denied",
            1,
        ),
        ("error: clean filter failed", 1),
    ] {
        let mut count = 0;
        let result = add_concurrently(&lock, || {
            count += 1;
            Err(error.to_owned())
        });
        assert_eq!(count, attempts);
        assert_eq!(result.unwrap_err(), error);
    }
}

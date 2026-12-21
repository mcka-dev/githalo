use super::*;
use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const STEP: usize = 1000;
const WINDOW: usize = STEP * 2;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HistoryMove {
    Older,
    Newer,
    First,
    Last,
}

#[derive(Clone, Default)]
pub struct HistoryWindow {
    pub start: usize,
    pub more: bool,
    index: Option<Arc<HistoryIndex>>,
}

impl HistoryWindow {
    pub fn total(&self) -> Option<usize> {
        self.index.as_ref().map(|index| index.count)
    }

    pub fn first(
        root: &Path,
        branch: Option<&str>,
        limit: usize,
    ) -> Result<(Self, Vec<Commit>), String> {
        let limit = limit.clamp(1, WINDOW);
        let mut commits = read_range(root, 0, limit + 1, branch)?;
        let more = commits.len() > limit;
        commits.truncate(limit);
        Ok((
            Self {
                more,
                ..Self::default()
            },
            commits,
        ))
    }

    pub fn can_move(&self, direction: HistoryMove) -> bool {
        match direction {
            HistoryMove::Older | HistoryMove::Last => self.more,
            HistoryMove::Newer | HistoryMove::First => self.start > 0,
        }
    }

    pub fn load(
        &self,
        root: &Path,
        branch: Option<&str>,
        current: &[Commit],
        direction: HistoryMove,
        cancelled: impl Fn() -> bool,
    ) -> Result<(Self, Vec<Commit>), String> {
        use HistoryMove::*;
        if cancelled() {
            return Err(tr!(GIT_HISTORY_READ_FAILED).into());
        }
        // Ordinary scrolling near the tip only needs one more batch, even in a huge repo.
        if direction == Older
            && self.index.is_none()
            && !current.is_empty()
            && current.len() < WINDOW
        {
            let count = STEP.min(WINDOW - current.len());
            let rows = read_range(root, current.len() - 1, count + 2, branch)?;
            if rows.first().map(|c| &c.oid) != current.last().map(|c| &c.oid) {
                // A concurrent ref change moved the boundary. Never stitch unrelated pages.
                return Self::first(root, branch, current.len() + count);
            }
            let more = rows.len() > count + 1;
            let mut commits = current.to_vec();
            commits.extend(rows.into_iter().skip(1).take(count));
            return Ok((
                Self {
                    more,
                    ..Self::default()
                },
                commits,
            ));
        }

        let index = match self.index.clone() {
            Some(index) => index,
            None => Arc::new(HistoryIndex::build(root, branch, &cancelled)?),
        };
        if cancelled() {
            return Err(tr!(GIT_HISTORY_READ_FAILED).into());
        }
        let last = index.count.saturating_sub(WINDOW);
        let start = match direction {
            First => 0,
            Last => last,
            Older => self.start.saturating_add(STEP).min(last),
            Newer => self.start.saturating_sub(STEP),
        };
        let commits = index.read(root, start)?;
        let more = start + commits.len() < index.count;
        Ok((
            Self {
                start,
                more,
                index: Some(index),
            },
            commits,
        ))
    }
}

// Git writes fixed-width hexadecimal OIDs in graph order directly to an anonymous
// temporary file. No Vec of all OIDs, commit objects or graph lanes is necessary.
struct HistoryIndex {
    file: Mutex<File>,
    stride: usize,
    count: usize,
}

impl HistoryIndex {
    fn build(
        root: &Path,
        branch: Option<&str>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self, String> {
        let mut cmd = read_command(root);
        cmd.args(["rev-list", "--topo-order"]);
        let input = log_endpoints(root, branch, &mut cmd)?
            .ok_or_else(|| tr!(GIT_HISTORY_READ_FAILED).to_owned())?;
        let mut file = tempfile::tempfile().map_err(|e| e.to_string())?;
        cmd.stdout(file.try_clone().map_err(|e| e.to_string())?)
            .stdin(Stdio::piped())
            .stderr(Stdio::piped());
        let mut process =
            crate::git::read_process::ReadProcess::spawn(&mut cmd).map_err(|e| e.to_string())?;
        let mut stdin = process.child.stdin.take().unwrap();
        let stderr = process.child.stderr.take().unwrap();
        let (status, err) = std::thread::scope(|scope| {
            let reader = scope.spawn(move || crate::git::diagnostics::drain(stderr));
            let writer = scope.spawn(move || stdin.write_all(&input));
            let status = loop {
                match process.child.try_wait() {
                    Ok(Some(status)) => break status,
                    Ok(None) if !cancelled() => std::thread::sleep(Duration::from_millis(25)),
                    _ => {
                        process.stop();
                        return Err(tr!(GIT_HISTORY_READ_FAILED).to_owned());
                    }
                }
            };
            writer.join().unwrap().map_err(|e| e.to_string())?;
            Ok((status, reader.join().unwrap_or_default()))
        })?;
        if !status.success() {
            return Err(crate::git::failure_detail(
                tr!(GIT_HISTORY_READ_FAILED),
                status,
                &err,
            ));
        }
        crate::git::diagnostics::report(&cmd, &err);
        let bytes = file.metadata().map_err(|e| e.to_string())?.len();
        file.rewind().map_err(|e| e.to_string())?;
        let mut first = String::new();
        let stride = BufReader::new(&file)
            .read_line(&mut first)
            .map_err(|e| e.to_string())?;
        if !is_oid(first.trim_end().as_bytes()) || !bytes.is_multiple_of(stride as u64) {
            return Err(tr!(REVISION_INVALID_COMMIT_ID).into());
        }
        let count =
            usize::try_from(bytes / stride as u64).map_err(|_| tr!(GIT_HISTORY_READ_FAILED))?;
        Ok(Self {
            file: Mutex::new(file),
            stride,
            count,
        })
    }

    fn read(&self, root: &Path, start: usize) -> Result<Vec<Commit>, String> {
        let count = WINDOW.min(self.count - start);
        let mut input = vec![0; count * self.stride];
        {
            let mut file = self.file.lock().map_err(|_| tr!(GIT_HISTORY_READ_FAILED))?;
            file.seek(SeekFrom::Start(start as u64 * self.stride as u64))
                .and_then(|_| file.read_exact(&mut input))
                .map_err(|e| e.to_string())?;
        }
        let mut cmd = read_command(root);
        cmd.args([
            "log",
            "--no-walk=unsorted",
            "--no-show-signature",
            "--no-color",
            "-z",
            COMMIT_LOG_FORMAT,
            "--stdin",
        ]);
        let commits = read_log(root, cmd, input)?;
        if commits.len() != count {
            return Err(tr!(REVISION_GIT_RETURNED_INCOMPLETE_COMMIT_RECORD).into());
        }
        Ok(commits)
    }
}

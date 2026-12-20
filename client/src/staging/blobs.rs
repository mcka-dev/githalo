//! Read and validate selected hunks with a single Git object reader.
use super::{Repo, io_error};
use crate::{tr, tr_format, wsl::GitCommandExt as _};
use std::{
    io::{BufRead, BufReader, Read, Take, Write},
    path::Path,
    process::{ChildStdin, ChildStdout, Stdio},
};

pub(super) struct Blobs {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Repo<'_> {
    pub(super) fn with_blobs<T>(
        &self,
        index: &Path,
        f: impl FnOnce(&mut Blobs) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut command = self.command(Some(index));
        let mut child = command
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .git_spawn()
            .map_err(|error| tr_format!(StagingFailedRunGit, error))?;
        let mut blobs = Blobs {
            input: child.stdin.take().expect("piped Git stdin"),
            output: BufReader::new(child.stdout.take().expect("piped Git stdout")),
        };
        let stderr = child.stderr.take().expect("piped Git stderr");
        std::thread::scope(|scope| {
            let reader = scope.spawn(move || crate::git::diagnostics::drain(stderr));
            let result = f(&mut blobs);
            drop(blobs);
            if result.is_err() {
                let _ = child.kill();
            }
            let status = child.wait().map_err(io_error)?;
            let stderr = reader.join().unwrap_or_default();
            crate::git::diagnostics::report(&command, &stderr);
            let value = result?;
            if !status.success() {
                return Err(tr!(STAGING_FAILED_READ_FILE_AFTER_APPLYING_HUNK).into());
            }
            Ok(value)
        })
    }
}

impl Blobs {
    pub(super) fn read<T>(
        &mut self,
        oid: &str,
        task: &str,
        consume: impl FnOnce(&mut Take<&mut BufReader<ChildStdout>>) -> Result<T, String>,
    ) -> Result<T, String> {
        writeln!(self.input, "{oid}").map_err(io_error)?;
        self.input.flush().map_err(io_error)?;
        let mut header = String::new();
        self.output
            .by_ref()
            .take(128)
            .read_line(&mut header)
            .map_err(io_error)?;
        let size = header
            .strip_prefix(oid)
            .and_then(|s| s.strip_prefix(" blob "))
            .and_then(|s| s.strip_suffix('\n'))
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or(task)?;
        let mut body = self.output.by_ref().take(size);
        let result = consume(&mut body)?;
        if body.limit() != 0 {
            return Err(task.into());
        }
        let mut end = [0];
        self.output.read_exact(&mut end).map_err(io_error)?;
        if end != [b'\n'] {
            return Err(task.into());
        }
        Ok(result)
    }
}

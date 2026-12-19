//! Git diagnostics for the desktop. Exit codes and command-specific errors remain
//! with the caller: a nonzero exit is also used for ordinary queries and diffs.
use super::redact_urls_in_text;
use async_channel::{Receiver, Sender};
use std::{io::Read, path::Path, process::Command, sync::Mutex};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub error: bool,
    pub detail: String,
}

// The desktop has one main status bar. Git workers must never block on it.
static STATUS: Mutex<Option<Sender<Diagnostic>>> = Mutex::new(None);

pub fn subscribe() -> Receiver<Diagnostic> {
    let (send, receive) = async_channel::bounded(32);
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Some(send);
    receive
}

pub(crate) fn report(command: &Command, stderr: &[u8]) {
    if stderr.is_empty() {
        return;
    }
    let Some(message) = diagnostic(command, stderr) else {
        return;
    };
    send(message);
}

// Optional decorations have no error surface of their own.
pub(crate) fn background_error(root: &Path, detail: &str) {
    send(Diagnostic {
        error: true,
        detail: format!(
            "{}\n{}",
            root.display(),
            redact_urls_in_text(detail)
                .chars()
                .take(2048)
                .collect::<String>()
        ),
    });
}

pub(crate) fn drain(mut pipe: impl Read) -> Vec<u8> {
    let mut bytes = Vec::new();
    let _ = pipe.by_ref().take(64 * 1024).read_to_end(&mut bytes);
    // Closing stderr at the limit can interrupt an otherwise successful Git command.
    let _ = std::io::copy(&mut pipe, &mut std::io::sink());
    bytes
}

fn send(message: Diagnostic) {
    if let Some(tx) = STATUS.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = tx.try_send(message);
    }
}

pub(crate) fn worktree(command: &Command) -> Option<&Path> {
    let mut args = command.get_args();
    args.find(|arg| *arg == "-C")?;
    args.next().map(Path::new)
}

fn diagnostic(command: &Command, bytes: &[u8]) -> Option<Diagnostic> {
    let mut errors = 0;
    let mut lines = Vec::new();
    for line in bytes.split(|&c| c == b'\r' || c == b'\n') {
        let line = String::from_utf8_lossy(line);
        let line = line.trim();
        let text = line.strip_prefix("remote:").unwrap_or(line).trim_start();
        let Some((prefix, _)) = text.split_once(':') else {
            continue;
        };
        let is_error = match prefix.to_ascii_lowercase().as_str() {
            "warning" | "warn" | "предупреждение" => false,
            "error" | "fatal" | "ошибка" => true,
            _ => continue,
        };
        if lines.len() == 8 && !is_error {
            continue;
        }
        let safe = redact_urls_in_text(line);
        let text: String = safe.chars().filter(|c| !c.is_control()).take(512).collect();
        if lines.contains(&text) {
            continue;
        }
        if is_error {
            lines.insert(errors, text);
            lines.truncate(8);
            errors += 1;
            if errors == 8 {
                break;
            }
        } else {
            lines.push(text);
        }
    }
    if lines.is_empty() {
        return None;
    }
    // Never log arguments, environment variables, credentials or file contents.
    if let Some(root) = worktree(command) {
        lines.insert(0, redact_urls_in_text(&root.to_string_lossy()));
    }
    Some(Diagnostic {
        error: errors > 0,
        detail: lines.join("\n"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_repository_reports_a_status_failure_instead_of_appearing_clean() {
        let root = tempfile::tempdir().unwrap();
        let messages = subscribe();
        assert!(crate::project_files::git_status_map(root.path()).is_empty());
        let error = std::iter::from_fn(|| messages.try_recv().ok())
            .find(|message| message.detail.contains(&root.path().display().to_string()))
            .expect("missing repository diagnostic");
        assert!(error.error);
        assert!(
            error.detail.contains("Could not read working tree changes"),
            "{error:?}"
        );
    }

    #[test]
    fn oversized_stderr_is_consumed_to_eof_with_bounded_storage() {
        let bytes = vec![b'w'; 128 * 1024];
        let mut reader = bytes.as_slice();
        assert_eq!(drain(&mut reader).len(), 64 * 1024);
        assert!(reader.is_empty());
    }

    #[test]
    fn errors_remain_visible_after_many_warnings() {
        let mut log = (0..15)
            .map(|i| format!("warning: {i}\n"))
            .collect::<String>();
        log.push_str("remote: fatal: rejected");
        let d = diagnostic(&Command::new("git"), log.as_bytes()).unwrap();
        assert!(d.error && d.detail.starts_with("remote: fatal: rejected"));
        assert_eq!(d.detail.lines().count(), 8);
    }

    #[test]
    fn normal_output_is_silent_and_warnings_are_scoped_and_redacted() {
        let mut git = Command::new("git");
        git.args(["-C", "repo", "push", "--secret"]);
        assert!(diagnostic(&git, b"Receiving objects: 10%\rremote: done\n").is_none());
        let d = diagnostic(&git, b"remote: warning: https://user:secret@example.com/path?token=hidden\nwarning: extra\nwarning: extra").unwrap();
        assert!(!d.error);
        assert_eq!(
            d.detail,
            "repo\nremote: warning: https://***@example.com/path\nwarning: extra"
        );
        assert!(
            diagnostic(&git, b"remote: error: hook failed")
                .unwrap()
                .error
        );
    }
}

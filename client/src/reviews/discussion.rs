use super::{
    Details, Provider, ResultView, Review,
    actions::{checks, mismatch},
};
use crate::{git, tr};
use serde_json::{Value, json};
use std::{collections::BTreeMap, num::NonZeroU32, path::PathBuf, sync::Arc};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    pub old_path: Arc<str>,
    pub new_path: Arc<str>,
    pub line: NonZeroU32,
    pub removed: bool,
}
impl Position {
    pub fn path(&self) -> &str {
        if self.removed {
            &self.old_path
        } else {
            &self.new_path
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub id: u64,
    pub thread: String,
    pub author: String,
    pub body: String,
    pub position: Option<Position>,
    pub own: bool,
    pub file: Option<Arc<str>>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteAction {
    Post(Position, String),
    Reply(Note, String),
    Edit(Note, String),
    Delete(Note),
}
#[derive(Debug)]
pub struct ReviewRow {
    pub text: String,
    pub position: Option<Position>,
}
#[derive(Clone, Debug, Default)]
pub struct Indicators {
    pub(crate) owner: String,
    pub preview: Option<String>,
    pub total: usize,
    pub files: Arc<BTreeMap<PathBuf, usize>>,
}

#[derive(Debug, Default)]
pub struct Discussion {
    pub marks: Indicators,
    pub row_counts: BTreeMap<usize, usize>,
    pub headers: BTreeMap<usize, (Arc<str>, Arc<str>)>,
    pub rows: Vec<ReviewRow>,
    pub notes: Vec<Note>,
}
impl Discussion {
    pub fn jump(&self, note: &Note) -> Option<usize> {
        let Some(target) = note.position.as_ref() else {
            let path = note.file.as_ref()?;
            return self
                .headers
                .iter()
                .find(|(_, (_, new))| new == path)
                .map(|(i, _)| *i);
        };
        self.rows.iter().position(|row| {
            row.position.as_ref().is_some_and(|p| {
                p.line == target.line
                    && p.removed == target.removed
                    && (p.path() == target.path() || (p.removed && p.new_path == target.new_path))
            })
        })
    }
    // Build the sparse index once in the worker, never while painting the graph.
    fn index_notes(&mut self) {
        self.row_counts.clear();
        let files = Arc::make_mut(&mut self.marks.files);
        files.clear();
        self.marks.total = self.notes.len();
        let mut lines = BTreeMap::new();
        let mut counts = BTreeMap::new();
        for n in &self.notes {
            if let Some(p) = &n.position {
                *lines
                    .entry((&*p.new_path, p.removed, p.line))
                    .or_insert(0usize) += 1;
                *counts.entry(&*p.new_path).or_insert(0usize) += 1;
            } else if let Some(path) = &n.file {
                *counts.entry(&**path).or_insert(0usize) += 1;
            }
        }
        for (&idx, (old, new)) in &self.headers {
            if let Some(&count) = counts.get(&**new) {
                self.row_counts.insert(idx, count);
                for path in [old, new] {
                    files.insert(PathBuf::from(&**path), count);
                }
            }
        }
        for (i, row) in self.rows.iter().enumerate() {
            if let Some(p) = &row.position
                && let Some(&count) = lines.get(&(&*p.new_path, p.removed, p.line))
            {
                self.row_counts.insert(i, count);
            }
        }
    }

    fn file(&mut self, provider: Provider, file: &Value) -> Result<(), String> {
        let gh = provider == Provider::GitHub;
        let new: Arc<str> = file[if gh { "filename" } else { "new_path" }]
            .as_str()
            .ok_or_else(mismatch)?
            .into();
        let old: Arc<str> = file[if gh { "previous_filename" } else { "old_path" }]
            .as_str()
            .map(Into::into)
            .unwrap_or_else(|| new.clone());
        self.headers
            .insert(self.rows.len(), (old.clone(), new.clone()));
        let title = if old == new {
            new.to_string()
        } else {
            format!("{old} → {new}")
        };
        self.rows.push(ReviewRow {
            text: title,
            position: None,
        });
        let Some(patch) = file[if gh { "patch" } else { "diff" }]
            .as_str()
            .filter(|s| !s.is_empty())
        else {
            self.rows.push(ReviewRow {
                text: tr!(TOOLS_PATCH_MISSING).into(),
                position: None,
            });
            return Ok(());
        };
        let mut counters = None;
        for text in patch.lines() {
            let mut position = None;
            if text.starts_with("@@ ") {
                counters = crate::diff_apply::parse_hunk_header(text);
            } else if let Some((a, b, left, right)) = &mut counters {
                let side = match text.as_bytes().first() {
                    Some(b'-') if *left > 0 => Some(true),
                    Some(b'+') if *right > 0 => Some(false),
                    Some(b' ') if *left > 0 && *right > 0 => {
                        *a = a.saturating_add(1);
                        *b = b.saturating_add(1);
                        *left -= 1;
                        *right -= 1;
                        None
                    }
                    Some(b'\\') => None,
                    _ => {
                        *left = 0;
                        *right = 0;
                        None
                    }
                };
                if let Some(removed) = side {
                    let (current, len) = if removed { (a, left) } else { (b, right) };
                    let line = (*current)
                        .try_into()
                        .ok()
                        .and_then(NonZeroU32::new)
                        .ok_or_else(mismatch)?;
                    position = Some(Position {
                        old_path: old.clone(),
                        new_path: new.clone(),
                        line,
                        removed,
                    });
                    *current = current.saturating_add(1);
                    *len -= 1;
                }
            }
            self.rows.push(ReviewRow {
                text: text.to_owned(),
                position,
            });
        }
        Ok(())
    }
    fn add_notes(&mut self, provider: Provider, item: &Value, user: u64) {
        let gh = provider == Provider::GitHub;
        let notes = if gh {
            std::slice::from_ref(item)
        } else {
            item["notes"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
        };
        let mut parent = None;
        for n in notes {
            if n["system"] == true {
                continue;
            }
            let Some(id) = n["id"].as_u64() else { continue };
            let author = &n[if gh { "user" } else { "author" }];
            let (path, old, removed, line) = if gh {
                (&n["path"], &n["path"], n["side"] == "LEFT", &n["line"])
            } else {
                let p = &n["position"];
                let removed = p["new_line"].is_null();
                (
                    &p["new_path"],
                    &p["old_path"],
                    removed,
                    &p[if removed { "old_line" } else { "new_line" }],
                )
            };
            let position = (|| {
                Some(Position {
                    old_path: old.as_str()?.into(),
                    new_path: path.as_str()?.into(),
                    removed,
                    line: NonZeroU32::new(line.as_u64()?.try_into().ok()?)?,
                })
            })()
            .or_else(|| parent.clone());
            if !gh && parent.is_none() {
                parent = position.clone()
            }
            self.notes.push(Note {
                id,
                thread: if gh {
                    n["in_reply_to_id"].as_u64().unwrap_or(id).to_string()
                } else {
                    item["id"].as_str().unwrap_or_default().into()
                },
                author: author[if gh { "login" } else { "username" }]
                    .as_str()
                    .unwrap_or_default()
                    .into(),
                body: n["body"].as_str().unwrap_or_default().into(),
                position,
                file: path.as_str().map(Into::into),
                own: author["id"].as_u64() == Some(user),
            });
        }
    }
}

impl Review {
    pub(super) fn discussion(&self, d: &Details) -> Result<Discussion, String> {
        let gh = self.provider == Provider::GitHub;
        let endpoint = self.endpoint(d.number);
        let user = self.api("GET", "user", None)?["id"]
            .as_u64()
            .ok_or_else(mismatch)?;
        let mut result = Discussion::default();
        for (resource, files) in [
            (if gh { "files" } else { "diffs" }, true),
            (if gh { "comments" } else { "discussions" }, false),
        ] {
            for page in 1..=100 {
                let data = self.api(
                    "GET",
                    &format!("{endpoint}/{resource}?per_page=100&page={page}"),
                    None,
                )?;
                let rows = data.as_array().ok_or_else(mismatch)?;
                for item in rows {
                    if files {
                        result.file(self.provider, item)?
                    } else {
                        result.add_notes(self.provider, item, user)
                    }
                }
                if rows.len() < 100 {
                    break;
                }
                if page == 100 {
                    return Err(tr!(TOOLS_PATCH_MISSING).into());
                }
            }
        }
        result.index_notes();
        Ok(result)
    }
    pub(super) fn discussion_command(
        &self,
        d: &Details,
        action: &NoteAction,
    ) -> Result<(&'static str, String, Option<Value>), String> {
        let url = self.endpoint(d.number);
        let gh = self.provider == Provider::GitHub;
        let body = |text: &str| {
            if text.trim().is_empty() {
                Err(mismatch())
            } else {
                Ok(Some(json!({"body":text})))
            }
        };
        if let NoteAction::Post(p, message) = action {
            if message.trim().is_empty() || p.new_path.is_empty() || p.old_path.is_empty() {
                return Err(mismatch());
            }
            if gh {
                return Ok((
                    "POST",
                    format!("{url}/comments"),
                    Some(
                        json!({"body":message,"commit_id":d.head,"path":p.new_path.as_ref(),"line":p.line.get(),"side":if p.removed{"LEFT"}else{"RIGHT"}}),
                    ),
                ));
            }
            let mut position = json!({"position_type":"text","base_sha":d.base,"head_sha":d.head,"start_sha":d.start,"old_path":p.old_path.as_ref(),"new_path":p.new_path.as_ref()});
            position[if p.removed { "old_line" } else { "new_line" }] = json!(p.line.get());
            return Ok((
                "POST",
                format!("{url}/discussions"),
                Some(json!({"body":message,"position":position})),
            ));
        }
        let note = match action {
            NoteAction::Reply(n, _) | NoteAction::Edit(n, _) | NoteAction::Delete(n) => n,
            _ => unreachable!(),
        };
        if note.thread.is_empty()
            || !note.thread.bytes().all(|b| {
                if gh {
                    b.is_ascii_digit()
                } else {
                    b.is_ascii_hexdigit()
                }
            })
        {
            return Err(mismatch());
        }
        let thread = if gh {
            format!("{url}/comments/{}/replies", note.thread)
        } else {
            format!("{url}/discussions/{}/notes", note.thread)
        };
        if let NoteAction::Reply(_, message) = action {
            return Ok(("POST", thread, body(message)?));
        }
        if !note.own {
            return Err(mismatch());
        }
        let endpoint = if gh {
            format!("repos/{}/pulls/comments/{}", self.project, note.id)
        } else {
            format!("{thread}/{}", note.id)
        };
        match action {
            NoteAction::Edit(_, message) => {
                Ok((if gh { "PATCH" } else { "PUT" }, endpoint, body(message)?))
            }
            NoteAction::Delete(_) => Ok(("DELETE", endpoint, None)),
            _ => Err(mismatch()),
        }
    }
    pub(super) fn branch_url(&self, branch: &str) -> Result<String, String> {
        if branch.is_empty()
            || branch.starts_with('-')
            || branch.contains("..")
            || branch.contains("@{")
            || branch
                .chars()
                .any(|c| c.is_control() || " ~^:?*[\\".contains(c))
        {
            return Err(mismatch());
        }
        let mut encoded = String::new();
        for b in branch.bytes() {
            if b.is_ascii_alphanumeric() || b"-._".contains(&b) {
                encoded.push(b as char)
            } else {
                use std::fmt::Write;
                write!(encoded, "%{b:02X}").unwrap()
            }
        }
        Ok(match self.provider {
            Provider::GitHub => format!("repos/{}/branches/{encoded}", self.project),
            Provider::GitLab => format!(
                "projects/{}/repository/branches/{encoded}",
                self.project.replace('/', "%2F")
            ),
        })
    }
    pub(super) fn branch_checks(
        &self,
        branch: &str,
        target: Option<&crate::worktree::WorktreeTarget>,
    ) -> Result<ResultView, String> {
        let branch_url = self.branch_url(branch)?;
        let data = self.api("GET", &branch_url, None)?;
        let gh = self.provider == Provider::GitHub;
        let oid = data["commit"][if gh { "sha" } else { "id" }]
            .as_str()
            .filter(|v| git::is_oid(v.as_bytes()))
            .ok_or_else(mismatch)?;
        let url = if gh {
            format!(
                "repos/{}/commits/{oid}/check-runs?per_page=100",
                self.project
            )
        } else {
            format!(
                "projects/{}/pipelines?sha={oid}&ref={}&order_by=id&sort=desc",
                self.project.replace('/', "%2F"),
                branch_url.rsplit('/').next().ok_or_else(mismatch)?
            )
        };
        let (ci, mut text) = match self.workflow_checks(target, oid)? {
            Some(result) => result,
            None if !gh => super::ci::pipeline(branch, oid, self.api("GET", &url, None)?)?,
            None => checks(self.provider, oid, &self.api("GET", &url, None)?)?,
        };
        let mut comparisons = Vec::new();
        if !gh && let Some(target) = target {
            comparisons =
                self.compare_remotes(target, branch, oid, |url| self.api("GET", url, None))?;
            for other in &comparisons {
                use std::fmt::Write;
                let _ = write!(
                    text,
                    "\n{} · {} · {} · {}\n{}",
                    other.remote, other.project, other.oid, other.summary, other.text
                );
            }
        }
        Ok(ResultView {
            comparisons: comparisons.into(),
            branch: Some((branch.to_owned(), oid.to_owned())),
            ci: Some(ci),
            text,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reviews::Request;
    #[test]
    fn inline_discussion_links_both_sides_of_renames_and_preserves_thread_identity() {
        let patch = "@@ -9,2 +18,2 @@\n before\n-deleted\n+added\n@@ -49 +58 @@\n-old\n+new";
        let d = Details {
            head: "a".repeat(40),
            base: "b".repeat(40),
            start: "c".repeat(40),
            number: NonZeroU32::new(18).unwrap(),
            branch: "main".into(),
        };
        for provider in [Provider::GitHub, Provider::GitLab] {
            let gh = provider == Provider::GitHub;
            let review = Review {
                provider,
                project: "owner/name".into(),
                request: Request::Diff(d.number),
            };
            let mut view = Discussion::default();
            view.file(provider,&json!({"old_path":"old name","new_path":"new name","filename":"new name","previous_filename":"old name","patch":patch,"diff":patch})).unwrap();
            assert!(view.rows[2].position.is_none());
            for (index, line, removed) in
                [(3, 10, true), (4, 19, false), (6, 49, true), (7, 58, false)]
            {
                let p = view.rows[index].position.clone().unwrap();
                assert_eq!((p.line.get(), p.removed), (line, removed));
                let (_, _, data) = review
                    .discussion_command(&d, &NoteAction::Post(p, "message".into()))
                    .unwrap();
                let data = data.unwrap();
                if gh {
                    assert_eq!(data["side"], if removed { "LEFT" } else { "RIGHT" });
                    assert_eq!(data["path"], "new name");
                    assert_eq!(data["line"], line);
                } else {
                    assert_eq!(data["position"]["old_path"], "old name");
                    assert_eq!(data["position"]["new_path"], "new name");
                    assert_eq!(
                        data["position"][if removed { "old_line" } else { "new_line" }],
                        line
                    );
                }
            }
            let note = json!({"id":15,"body":"review","path":"new name","line":19,"side":"RIGHT","in_reply_to_id":7,"user":{"id":8,"login":"user"},"author":{"id":8,"username":"user"},"position":{"old_path":"old name","new_path":"new name","new_line":19}});
            let response = if gh {
                note
            } else {
                json!({"id":"abc","notes":[note]})
            };
            view.add_notes(provider, &response, 8);
            let mut n = view.notes[0].clone();
            assert_eq!(view.jump(&n), Some(4));
            let mut deleted = n.clone();
            let p = deleted.position.as_mut().unwrap();
            p.removed = true;
            p.line = NonZeroU32::new(10).unwrap();
            assert_eq!(view.jump(&deleted), Some(3));
            view.notes.push(deleted);
            view.notes.push(n.clone());
            view.index_notes();
            assert_eq!(view.row_counts, BTreeMap::from([(0, 3), (3, 1), (4, 2)]));
            for name in ["old name", "new name"] {
                assert_eq!(view.marks.files[std::path::Path::new(name)], 3);
            }
            let file = Note {
                position: None,
                file: Some("new name".into()),
                ..n.clone()
            };
            assert_eq!(view.jump(&file), Some(0));
            view.notes.push(file);
            view.index_notes();
            assert_eq!(view.row_counts, BTreeMap::from([(0, 4), (3, 1), (4, 2)]));
            view.notes.clear();
            view.index_notes();
            assert!(
                view.row_counts.is_empty() && view.marks.files.is_empty() && view.marks.total == 0
            );
            let (method, url, _) = review
                .discussion_command(&d, &NoteAction::Reply(n.clone(), "reply".into()))
                .unwrap();
            assert_eq!(method, "POST");
            assert!(url.ends_with(if gh {
                "/comments/7/replies"
            } else {
                "/discussions/abc/notes"
            }));
            let (method, url, body) = review
                .discussion_command(&d, &NoteAction::Edit(n.clone(), "edited".into()))
                .unwrap();
            assert_eq!(method, if gh { "PATCH" } else { "PUT" });
            assert_eq!(body.unwrap()["body"], "edited");
            assert_eq!(
                review
                    .discussion_command(&d, &NoteAction::Delete(n.clone()))
                    .unwrap(),
                ("DELETE", url, None)
            );
            n.own = false;
            assert!(
                review
                    .discussion_command(&d, &NoteAction::Delete(n.clone()))
                    .is_err()
            );
            assert!(
                review
                    .discussion_command(&d, &NoteAction::Edit(n.clone(), "other".into()))
                    .is_err()
            );
            n.thread = "../other".into();
            assert!(
                review
                    .discussion_command(&d, &NoteAction::Reply(n, "reply".into()))
                    .is_err()
            );
        }
    }
    #[test]
    fn branch_ci_encodes_slashes_and_rejects_empty_or_invalid_refs() {
        for provider in [Provider::GitHub, Provider::GitLab] {
            let r = Review {
                provider,
                project: "a/b".into(),
                request: Request::List,
            };
            assert!(
                r.branch_url("feature/тест")
                    .unwrap()
                    .ends_with("feature%2F%D1%82%D0%B5%D1%81%D1%82")
            );
            for invalid in ["", "../other", "a?b", "--help", "bad ref"] {
                assert!(r.branch_url(invalid).is_err())
            }
        }
    }
}

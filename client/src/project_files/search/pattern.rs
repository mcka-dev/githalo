use super::{FileHighlights, SearchMode};
use crate::project_files::filters::{Flags, SearchFilter};
use regex_automata::meta::Regex;

pub(super) struct Pattern {
    include: Regex,
    exclude: Option<Regex>,
}

impl Pattern {
    pub(super) fn compile(query: &str, mode: SearchMode) -> Result<Option<Self>, String> {
        if query.is_empty() || mode == SearchMode::Quick {
            return Ok(None);
        }
        let (include, exclude) = if mode == SearchMode::Wildcard {
            let (yes, no) = query.split_once('|').unwrap_or((query, ""));
            let include = masks(yes).unwrap_or_else(|| r"[^/]+\z".to_owned());
            (include, masks(no).map(compile).transpose()?)
        } else {
            (query.to_owned(), None)
        };
        Ok(Some(Self {
            include: compile(include)?,
            exclude,
        }))
    }

    pub(super) fn matches(&self, path: &[u8]) -> bool {
        self.include.is_match(path) && !self.exclude.as_ref().is_some_and(|re| re.is_match(path))
    }

    pub(super) fn highlights(&self, path: &[u8]) -> FileHighlights {
        let path = String::from_utf8_lossy(path);
        let start = path.rfind('/').map_or(0, |i| i + 1);
        let mut hits = FileHighlights::default();
        for m in self.include.find_iter(path.as_bytes()).take(8) {
            let end = m.end().min(start.saturating_sub(1));
            if m.start() < end {
                hits.parent.push(m.start()..end);
            }
            if m.start().max(start) < m.end() {
                hits.name
                    .push(m.start().saturating_sub(start)..m.end() - start);
            }
        }
        hits
    }
}

fn compile(value: String) -> Result<Regex, String> {
    SearchFilter {
        value,
        flags: Flags {
            regex: true,
            ..Default::default()
        },
    }
    .compile()
}

// Bare masks match the final component at any depth. A slash anchors the
// mask at the repository root. Git always supplies slash-separated paths.
fn masks(list: &str) -> Option<String> {
    let mut out = String::new();
    for mask in list.split(';').map(str::trim).filter(|m| !m.is_empty()) {
        if !out.is_empty() {
            out.push('|');
        }
        let mask = mask.replace('\\', "/");
        out.push_str(if mask.contains('/') {
            r"\A"
        } else {
            r"(?:\A|/)"
        });
        let mut chars = mask.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '*' if chars.next_if_eq(&'*').is_some() => {
                    out.push_str(if chars.next_if_eq(&'/').is_some() {
                        "(?:[^/]+/)*"
                    } else {
                        "(?s:.*)"
                    });
                }
                '*' => out.push_str("[^/]*"),
                '?' => out.push_str("[^/]"),
                _ => regex_syntax::escape_into(c.encode_utf8(&mut [0; 4]), &mut out),
            }
        }
        out.push_str(r"\z");
    }
    (!out.is_empty()).then_some(out)
}

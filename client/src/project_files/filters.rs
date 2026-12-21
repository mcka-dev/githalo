//! Line filters for Files. SearchFilter and pattern construction adapted from
//! esrlabs/chipmunk crates/core/processor/src/search/filter.rs (Apache-2.0).
//! Modified to use regex-automata, group alternatives and bound compilation.
use regex_automata::meta::Regex;
use sha2::{Digest, Sha256};
use std::ops::Range;
use std::path::Path;

mod scan;
#[cfg(test)]
mod tests;
pub use scan::{Results, Row, Source, scan};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub case: bool,
    pub word: bool,
    pub regex: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchFilter {
    pub value: String,
    pub flags: Flags,
}

impl SearchFilter {
    pub fn compile(&self) -> Result<Regex, String> {
        let subject = if self.flags.regex {
            self.value.clone()
        } else {
            regex_syntax::escape(&self.value)
        };
        // One-sided boundaries also allow punctuation in terms such as "crit:".
        let pattern = if self.flags.word {
            format!(r"\b{{start-half}}(?:{subject})\b{{end-half}}")
        } else {
            subject
        };
        Regex::builder()
            .configure(Regex::config().nfa_size_limit(Some(4 * 1024 * 1024)))
            .syntax(regex_automata::util::syntax::Config::new().case_insensitive(!self.flags.case))
            .build(&pattern)
            .map_err(|error| {
                error
                    .syntax_error()
                    .map_or_else(|| error.to_string(), |e| e.to_string())
            })
    }

    pub fn ranges(&self, text: &str, limit: usize) -> Result<Vec<Range<usize>>, String> {
        let re = self.compile()?;
        let mut offset = 0;
        let mut result = Vec::new();
        for line in text.split('\n') {
            for m in re.find_iter(line) {
                if m.is_empty() {
                    continue;
                }
                result.push(offset + m.start()..offset + m.end());
                if result.len() > limit {
                    return Ok(result);
                }
            }
            offset += line.len() + 1;
        }
        Ok(result)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colors {
    pub foreground: u32,
    pub background: u32,
}

pub const PALETTE: [u32; 10] = [
    0x94b9ed, 0x78cd9a, 0xf0a09c, 0xeec47b, 0xc3a3ea, 0x78cfd2, 0xf5f7fb, 0x132038, 0x235b44,
    0x822d3d,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub search: SearchFilter,
    pub enabled: bool,
    pub colors: Colors,
}

impl Rule {
    pub fn new(search: SearchFilter, index: usize) -> Self {
        Self {
            search,
            enabled: true,
            colors: Colors {
                foreground: PALETTE[7],
                background: PALETTE[index % 6],
            },
        }
    }

    // A length-independent hex field preserves whitespace, "=" and newlines in the INI file.
    pub fn encode(&self) -> String {
        use std::fmt::Write;
        let f = self.search.flags;
        let mut data = format!(
            "{}{}{}{}{:06x}{:06x}",
            self.enabled as u8,
            f.case as u8,
            f.word as u8,
            f.regex as u8,
            self.colors.foreground,
            self.colors.background
        );
        for b in self.search.value.bytes() {
            let _ = write!(data, "{b:02x}");
        }
        data
    }

    pub fn decode(data: &str) -> Option<Self> {
        if data.len() <= 16
            || !data.len().is_multiple_of(2)
            || !data.is_ascii()
            || !data[..4].bytes().all(|b| matches!(b, b'0' | b'1'))
        {
            return None;
        }
        let bit = |i: usize| data.as_bytes()[i] == b'1';
        let bytes = (16..data.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&data[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        Some(Self {
            enabled: bit(0),
            colors: Colors {
                foreground: u32::from_str_radix(&data[4..10], 16).ok()?,
                background: u32::from_str_radix(&data[10..16], 16).ok()?,
            },
            search: SearchFilter {
                value: String::from_utf8(bytes).ok()?,
                flags: Flags {
                    case: bit(1),
                    word: bit(2),
                    regex: bit(3),
                },
            },
        })
    }
}

pub fn file_key(root: &Path, path: &Path) -> String {
    format!(
        "{:x}",
        Sha256::digest(root.join(path).as_os_str().as_encoded_bytes())
    )
}

pub struct Matcher(Vec<(usize, Regex)>);
impl Matcher {
    pub fn new(rules: &[Rule]) -> Result<Self, String> {
        rules
            .iter()
            .enumerate()
            .filter(|(_, r)| r.enabled && !r.search.value.is_empty())
            .map(|(i, r)| r.search.compile().map(|re| (i, re)))
            .collect::<Result<_, _>>()
            .map(Self)
    }

    // First enabled rule wins. A line occurs only once, regardless of the number of matches.
    pub fn first(&self, text: &str) -> Option<(usize, Range<usize>)> {
        self.0
            .iter()
            .find_map(|(i, re)| re.find(text).map(|m| (*i, m.start()..m.end())))
    }

    pub fn visible_marks(
        &self,
        rule: usize,
        text: &str,
        visible: Range<usize>,
    ) -> Vec<Range<usize>> {
        self.0
            .iter()
            .find(|(i, _)| *i == rule)
            .map(|(_, re)| {
                re.find_iter(text)
                    .take_while(|m| m.start() < visible.end)
                    .filter(|m| !m.is_empty() && m.end() > visible.start)
                    .map(|m| {
                        m.start().saturating_sub(visible.start)
                            ..m.end().min(visible.end) - visible.start
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

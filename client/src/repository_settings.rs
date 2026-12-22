//! Repository settings are read and written by the Git executable for this worktree.
use crate::{branch_ops::PullStrategy, git, tr};
use regex_automata::meta::Regex;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Key {
    Name,
    Email,
    Encoding,
    Rebase,
    FastForward,
    Prune,
    FetchModules,
    UpdateModules,
    PushModules,
    Format,
    Program,
    SigningKey,
    SignCommits,
    SignTags,
    Groups,
    Singles,
    CheckoutAutoStash,
    AutoStash,
    AutoStashUntracked,
    AutoFixup,
}
use Key::*;

impl Key {
    pub fn name(self) -> &'static str {
        match self {
            Name => "user.name",
            Email => "user.email",
            Encoding => "githalo.textencoding",
            Rebase => "pull.rebase",
            FastForward => "pull.ff",
            Prune => "fetch.prune",
            FetchModules => "fetch.recursesubmodules",
            UpdateModules => "githalo.submoduleupdate",
            PushModules => "push.recursesubmodules",
            Format => "gpg.format",
            Program => "gpg.program",
            SigningKey => "user.signingkey",
            SignCommits => "commit.gpgsign",
            SignTags => "tag.gpgsign",
            Groups => "githalo.taggroups",
            Singles => "githalo.tagsingles",
            CheckoutAutoStash => "githalo.checkoutautostash",
            AutoStash => "githalo.autostash",
            AutoStashUntracked => "githalo.autostashuntracked",
            AutoFixup => "githalo.autofixup",
        }
    }

    fn validate(self, value: &str) -> Result<(), String> {
        let valid = !value.chars().any(char::is_control)
            && match self {
                Name => !value.contains(['<', '>']),
                Email => {
                    value.split_once('@').is_some_and(|(user, domain)| {
                        !user.is_empty() && !domain.is_empty() && !domain.contains('@')
                    }) && !value.contains(['<', '>'])
                        && !value.contains(char::is_whitespace)
                }
                Encoding => crate::text_encoding::choices()
                    .iter()
                    .any(|(id, _)| *id == value),
                Rebase | Prune | SignCommits | SignTags | CheckoutAutoStash | AutoStash
                | AutoStashUntracked | AutoFixup => {
                    matches!(value, "true" | "false")
                }
                FastForward => matches!(value, "only" | "true"),
                FetchModules => matches!(value, "true" | "false" | "on-demand"),
                UpdateModules => matches!(value, "no" | "update" | "init"),
                PushModules => matches!(value, "no" | "check" | "on-demand"),
                Format => matches!(value, "openpgp" | "ssh" | "x509"),
                Program | SigningKey => !value.starts_with('-'),
                Groups | Singles => {
                    patterns(value)?;
                    true
                }
            };
        if !valid {
            return Err(format!("{} · {}", self.name(), tr!(REPO_CONFIG_INVALID)));
        }
        Ok(())
    }
}

pub use crate::text_encoding::choices as encoding_choices;
const KEYS: &[Key] = &[
    Name,
    Email,
    Encoding,
    Rebase,
    FastForward,
    Prune,
    FetchModules,
    UpdateModules,
    PushModules,
    Format,
    Program,
    SigningKey,
    SignCommits,
    SignTags,
    Groups,
    Singles,
    CheckoutAutoStash,
    AutoStash,
    AutoStashUntracked,
    AutoFixup,
];
pub type Changes = BTreeMap<Key, String>;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Values {
    effective: Changes,
    local: Changes,
    global: Changes,
    worktree: Changes,
}

impl Values {
    pub(crate) fn read(root: &Path) -> Result<Self, String> {
        Self::read_keys(root, KEYS)
    }

    pub(crate) fn for_fetch(root: &Path) -> Result<Self, String> {
        Self::read_keys(root, &[Prune, FetchModules, UpdateModules])
    }

    pub(crate) fn for_branches(root: &Path) -> Result<Self, String> {
        Self::read_keys(root, &[Rebase, FastForward, Groups, Singles])
    }

    // Only an explicit local opt-in may move working files without a prompt.
    pub(crate) fn auto_stash(root: &Path) -> Option<bool> {
        let values = Self::read_keys(root, &[AutoStash, AutoStashUntracked]).ok()?;
        values
            .enabled(AutoStash)
            .then(|| values.enabled(AutoStashUntracked))
    }

    pub(crate) fn auto_fixup(root: &Path) -> bool {
        let Ok(values) = Self::read_keys(root, &[AutoFixup]) else {
            return false;
        };
        if values.get(AutoFixup).is_some() {
            return values.enabled(AutoFixup);
        }
        for key in ["git.rebaseInteractive.autoSquash", "rebase.autoSquash"] {
            let Ok(out) =
                git::run(git::read_command(root).args(["config", "--bool", "--get", key]))
            else {
                return false;
            };
            if out.status.code() != Some(1) {
                return out.status.success() && out.stdout.starts_with(b"true");
            }
        }
        false
    }
    pub(crate) fn checkout_auto_stash(root: &Path) -> bool {
        Self::read_keys(root, &[CheckoutAutoStash]).is_ok_and(|v| v.enabled(CheckoutAutoStash))
    }

    fn enabled(&self, key: Key) -> bool {
        matches!(
            self.get(key).map(str::to_ascii_lowercase).as_deref(),
            Some("true" | "yes" | "on" | "1")
        )
    }

    fn read_keys(root: &Path, keys: &[Key]) -> Result<Self, String> {
        let mut filter = String::from("^(");
        for (i, key) in keys.iter().enumerate() {
            if i > 0 {
                filter.push('|');
            }
            let (section, variable) = key.name().split_once('.').unwrap();
            filter.push_str(section);
            filter.push_str(r"\.");
            filter.push_str(variable);
        }
        filter.push_str(")$");
        let result = git::run(git::read_command(root).args([
            "config",
            "--includes",
            "--null",
            "--show-scope",
            "--get-regexp",
            &filter,
        ]))?;
        let mut values = Self::default();
        if result.status.code() == Some(1) && result.stdout.is_empty() && result.stderr.is_empty() {
            return Ok(values);
        }
        if !result.status.success() {
            return Err(git::failure(tr!(REPO_CONFIG_READ), &result));
        }
        let data = std::str::from_utf8(&result.stdout).map_err(|_| tr!(REPO_CONFIG_READ))?;
        let mut parts = data.split_terminator('\0');
        while let Some(scope) = parts.next() {
            let item = parts.next().ok_or_else(|| tr!(REPO_CONFIG_READ))?;
            let (name, value) = item.split_once('\n').unwrap_or((item, "true"));
            let Some(&key) = KEYS.iter().find(|k| k.name() == name) else {
                continue;
            };
            // Only a repository-local opt-in may bypass the checkout prompt.
            if matches!(key, CheckoutAutoStash | AutoStash | AutoStashUntracked) && scope != "local"
            {
                continue;
            }
            values.effective.insert(key, value.into());
            match scope {
                "local" => &mut values.local,
                "global" => &mut values.global,
                "worktree" => &mut values.worktree,
                _ => continue,
            }
            .insert(key, value.into());
        }
        Ok(values)
    }

    pub(crate) fn get(&self, key: Key) -> Option<&str> {
        self.effective.get(&key).map(String::as_str)
    }

    pub(crate) fn strategy(&self) -> Option<PullStrategy> {
        if self.get(FastForward) == Some("only") {
            return Some(PullStrategy::FastForwardOnly);
        }
        match self.get(Rebase).map(str::to_ascii_lowercase).as_deref() {
            Some("true" | "yes" | "on" | "1") => Some(PullStrategy::Rebase),
            Some("false" | "no" | "off" | "0") => Some(PullStrategy::Merge),
            None if self.get(FastForward).is_some() => Some(PullStrategy::Merge),
            _ => None,
        }
    }

    pub(crate) fn fetch_modules(&self) -> crate::submodule::FetchMode {
        use crate::submodule::FetchMode;
        match self
            .get(FetchModules)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("true" | "yes" | "on" | "1") => FetchMode::Yes,
            Some("on-demand") => FetchMode::OnDemand,
            _ => FetchMode::No,
        }
    }

    pub(crate) fn prune_arg(&self) -> &'static str {
        match self.get(Prune).map(str::to_ascii_lowercase).as_deref() {
            Some("false" | "no" | "off" | "0") => "--no-prune",
            _ => "--prune",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Settings {
    root: PathBuf,
    identity: git::WorktreeIdentity,
    values: Values,
}

impl Settings {
    pub fn load(root: &Path) -> Result<Self, String> {
        Ok(Self {
            root: root.to_owned(),
            identity: git::worktree_identity(root)?,
            values: Values::read(root)?,
        })
    }

    pub fn value(&self, key: Key) -> &str {
        let value = self.values.get(key).unwrap_or("");
        match key {
            FetchModules
                if ["yes", "1", "on", "true"]
                    .iter()
                    .any(|s| value.eq_ignore_ascii_case(s)) =>
            {
                "true"
            }
            FetchModules
                if ["no", "0", "off", "false"]
                    .iter()
                    .any(|s| value.eq_ignore_ascii_case(s)) =>
            {
                "false"
            }
            PushModules
                if ["no", "0", "off", "false"]
                    .iter()
                    .any(|s| value.eq_ignore_ascii_case(s)) =>
            {
                "no"
            }
            _ => value,
        }
    }
    pub fn local(&self, key: Key) -> bool {
        self.values.local.contains_key(&key)
    }
    pub fn strategy(&self) -> Option<PullStrategy> {
        self.values.strategy()
    }

    pub fn save(&self, changes: Changes, remember: bool) -> Result<(), String> {
        let mut edits = Vec::new();
        for (key, value) in &changes {
            let remember =
                remember && !matches!(*key, CheckoutAutoStash | AutoStash | AutoStashUntracked);
            let value = value.trim();
            if self.values.worktree.contains_key(key) {
                return Err(format!("{} · {}", key.name(), tr!(REPO_CONFIG_WORKTREE)));
            }
            if value.is_empty() {
                if self.local(*key) {
                    edits.push(("--local", *key, None));
                }
                continue;
            }
            key.validate(value)?;
            if remember && self.values.global.get(key).map(String::as_str) != Some(value) {
                edits.push(("--global", *key, Some(value)));
            }
            if (!remember || self.local(*key))
                && self.values.local.get(key).map(String::as_str) != Some(value)
            {
                edits.push(("--local", *key, Some(value)));
            }
        }
        if &Self::load(&self.root)? != self {
            return Err(tr!(REPO_CONFIG_STALE).into());
        }
        // Git locks each file per invocation. Roll back earlier keys on a later failure.
        for (index, &(scope, key, value)) in edits.iter().enumerate() {
            if let Err(error) = write(&self.root, scope, key, value) {
                let mut errors = vec![error];
                for &(s, k, written) in edits[..index].iter().rev() {
                    let before = if s == "--local" {
                        &self.values.local
                    } else {
                        &self.values.global
                    };
                    let current = Values::read(&self.root)?;
                    let now = if s == "--local" {
                        &current.local
                    } else {
                        &current.global
                    };
                    if now.get(&k).map(String::as_str) != written {
                        errors.push(tr!(REPO_CONFIG_STALE).into());
                    } else if let Err(e) =
                        write(&self.root, s, k, before.get(&k).map(String::as_str))
                    {
                        errors.push(e);
                    }
                }
                return Err(errors.join("\n"));
            }
        }
        Ok(())
    }
}

fn write(root: &Path, scope: &str, key: Key, value: Option<&str>) -> Result<(), String> {
    let mut cmd = git::read_command(root);
    cmd.args(["config", scope]);
    match value {
        Some(text) => cmd.args(["--", key.name(), text]),
        None => cmd.args(["--unset", "--", key.name()]),
    };
    git::checked(&mut cmd, tr!(REPO_CONFIG_WRITE)).map(|_| ())
}

struct Pattern {
    label: String,
    regex: Regex,
    captures: Option<regex_automata::util::captures::Captures>,
}

fn patterns(input: &str) -> Result<Vec<Pattern>, String> {
    if input.len() > 4096 {
        return Err(tr!(REPO_CONFIG_PATTERN_ERROR).into());
    }
    let mut list = Vec::new();
    let mut escaped = false;
    let mut depth = 0usize;
    let expressions = input.split(|ch| {
        if escaped {
            escaped = false;
            return false;
        }
        match ch {
            '\\' => escaped = true,
            '[' | '{' => depth += 1,
            ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => return true,
            _ => {}
        }
        false
    });
    for pattern in expressions.map(str::trim).filter(|s| !s.is_empty()) {
        if list.len() >= 32 {
            return Err(tr!(REPO_CONFIG_PATTERN_ERROR).into());
        }
        let (label, expression) = pattern
            .split_once(':')
            .filter(|(label, _)| {
                !label.is_empty() && label.chars().all(|c| c == '_' || c.is_alphanumeric())
            })
            .unwrap_or_else(|| {
                (
                    pattern
                        .trim_start_matches('^')
                        .strip_prefix("refs/tags/")
                        .unwrap_or(pattern),
                    pattern,
                )
            });
        let regex = Regex::builder()
            .configure(Regex::config().nfa_size_limit(Some(512 * 1024)))
            .build(&format!(r"\A(?:{expression})\z"))
            .map_err(|_| format!("{} · {pattern}", tr!(REPO_CONFIG_PATTERN_ERROR)))?;
        let captures = expression
            .contains("<name>")
            .then(|| regex.create_captures());
        list.push(Pattern {
            label: label.to_owned(),
            regex,
            captures,
        });
    }
    Ok(list)
}

pub(crate) struct TagGroups {
    groups: Vec<Pattern>,
    singles: Vec<Pattern>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TagDisplay {
    pub group: Option<String>,
    pub short_name: Option<String>,
}

impl TagGroups {
    pub(crate) fn new(values: &Values) -> Option<Self> {
        if values.get(Groups).is_none() && values.get(Singles).is_none() {
            return None;
        }
        let groups = patterns(values.get(Groups).unwrap_or("")).ok()?;
        let singles = patterns(values.get(Singles).unwrap_or("")).ok()?;
        Some(Self { groups, singles })
    }

    pub(crate) fn display(&mut self, reference: &str) -> Option<TagDisplay> {
        for pattern in &mut self.groups {
            let short_name = if let Some(captures) = &mut pattern.captures {
                pattern.regex.captures(reference, captures);
                if !captures.is_match() {
                    continue;
                }
                captures
                    .get_group_by_name("name")
                    .map(|span| reference[span.range()].to_owned())
                    .filter(|s| !s.is_empty())
            } else {
                if !pattern.regex.is_match(reference) {
                    continue;
                }
                None
            };
            return Some(TagDisplay {
                group: Some(pattern.label.clone()),
                short_name,
            });
        }
        self.singles
            .iter()
            .any(|p| p.regex.is_match(reference))
            .then_some(TagDisplay {
                group: None,
                short_name: None,
            })
    }
}

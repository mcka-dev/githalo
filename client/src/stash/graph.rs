use super::{StashPart, StashSnapshot};
use crate::history::{self, Commit};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

/// Stash objects grouped by the checkout on which they were saved.
#[derive(Default)]
pub struct StashGraph {
    groups: HashMap<String, Vec<Commit>>,
    owners: HashMap<String, Vec<usize>>,
}

impl StashGraph {
    pub fn read(snapshot: &StashSnapshot) -> Result<Self, String> {
        let mut revisions = String::new();
        // A reflog can refer to the same object more than once. Keep its newest label.
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for entry in snapshot.entries() {
            if matches!(entry.parent_count, 2 | 3) && seen.insert(&entry.oid) {
                entries.push(entry);
                writeln!(revisions, "{}", entry.oid).unwrap();
                for n in 2..=entry.parent_count {
                    writeln!(revisions, "{}^{n}", entry.oid).unwrap();
                }
            }
        }
        if revisions.is_empty() {
            return Ok(Self::default());
        }
        let commits = history::snapshot_commits(&snapshot.worktree().root, revisions.as_bytes())?;
        let mut objects: HashMap<_, _> = commits.into_iter().map(|c| (c.oid.clone(), c)).collect();
        let mut graph = Self::default();
        // Keep the actual reflog positions, including all owners of a shared snapshot.
        for entry in snapshot.entries() {
            if let Some(work) = objects.get(&entry.oid)
                && matches!(work.parents.len(), 2 | 3)
                && work.parents[0] == entry.base_oid
            {
                for oid in std::iter::once(&work.oid).chain(&work.parents[1..]) {
                    graph
                        .owners
                        .entry(oid.clone())
                        .or_default()
                        .push(entry.index);
                }
            }
        }
        // Two stashes can share an index object. Emit it once, below both children.
        for entry in entries.into_iter().rev() {
            let Some(mut work) = objects.remove(&entry.oid) else {
                continue;
            };
            if !matches!(work.parents.len(), 2 | 3) || work.parents[0] != entry.base_oid {
                continue;
            }
            let group = graph.groups.entry(entry.base_oid.clone()).or_default();
            for (index, part) in [(2, StashPart::Untracked), (1, StashPart::Staged)] {
                if let Some(mut commit) = work.parents.get(index).and_then(|id| objects.remove(id))
                {
                    commit.stash = Some(part);
                    group.push(commit);
                }
            }
            work.stash = Some(StashPart::Unstaged);
            // A rename changes the reflog message, not the immutable Git object.
            if !entry.message.is_empty() {
                work.subject.clone_from(&entry.message);
            }
            group.push(work);
        }
        for group in graph.groups.values_mut() {
            group.reverse();
        }
        Ok(graph)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    /// Reflog positions in this snapshot, newest first. Only for display.
    pub fn indices_for(&self, oid: &str) -> &[usize] {
        self.owners.get(oid).map_or(&[], Vec::as_slice)
    }

    /// Returns decorated rows only when the current history page contains a stash base.
    pub fn insert_into(&self, commits: &[Commit]) -> Option<Vec<Commit>> {
        self.insert_visible_into(commits, |_| true)
    }

    /// Keep a shared index or untracked snapshot while any owning stash is visible.
    pub fn insert_visible_into(
        &self,
        commits: &[Commit],
        visible: impl Fn(usize) -> bool,
    ) -> Option<Vec<Commit>> {
        if self.groups.is_empty() || !commits.iter().any(|c| self.groups.contains_key(&c.oid)) {
            return None;
        }
        let existing: HashSet<_> = commits.iter().map(|c| c.oid.as_str()).collect();
        let mut rows = Vec::with_capacity(commits.len());
        for base in commits {
            if let Some(group) = self.groups.get(&base.oid) {
                rows.extend(
                    group
                        .iter()
                        .filter(|c| !existing.contains(c.oid.as_str()))
                        .filter(|c| self.indices_for(&c.oid).iter().copied().any(&visible))
                        .cloned(),
                );
            }
            rows.push(base.clone());
        }
        (rows.len() > commits.len()).then_some(rows)
    }
}

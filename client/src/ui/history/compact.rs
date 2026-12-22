use super::{Commit, HashMap, Rc};

const LIMIT: usize = 700;

struct Run {
    first: usize,
    last: usize,
    expanded: bool,
}

pub(super) struct Compact {
    runs: Vec<Run>,
    visible: Rc<Vec<usize>>,
    total: usize,
}

impl Compact {
    pub(super) fn new(commits: &[Commit]) -> Self {
        let page = &commits[..commits.len().min(LIMIT)];
        let mut children = HashMap::new();
        for commit in page {
            for parent in &commit.parents {
                *children.entry(parent.as_str()).or_insert(0usize) += 1;
            }
        }
        // Only skip rows that pass every other lane through unchanged. Keep both
        // ends of each run, including branch tips, forks, merges and page edges.
        let mut runs = Vec::new();
        let mut first = 0;
        for i in 1..page.len() {
            let prev = &page[i - 1];
            let next = &page[i];
            let connected = prev.stash.is_none()
                && next.stash.is_none()
                && prev.parents.len() == 1
                && prev.parents[0] == next.oid
                && children.get(next.oid.as_str()) == Some(&1)
                && prev.is_unpushed == next.is_unpushed;
            if !connected || !next.refs.is_empty() || next.parents.len() != 1 || i + 1 == page.len()
            {
                let last = if connected { i } else { i - 1 };
                if last > first + 1 {
                    runs.push(Run {
                        first,
                        last,
                        expanded: false,
                    });
                }
                first = i;
            }
        }
        let mut result = Self {
            runs,
            visible: Rc::default(),
            total: commits.len(),
        };
        result.rebuild();
        result
    }

    fn rebuild(&mut self) {
        let visible = Rc::make_mut(&mut self.visible);
        visible.clear();
        let mut start = 0;
        for run in self.runs.iter().filter(|r| !r.expanded) {
            visible.extend(start..=run.first);
            start = run.last;
        }
        visible.extend(start..self.total);
    }

    pub(super) fn visible(&self) -> Rc<Vec<usize>> {
        self.visible.clone()
    }

    pub(super) fn reveal(&mut self, source: usize) {
        if let Some(run) = self
            .runs
            .iter_mut()
            .find(|r| !r.expanded && r.first < source && source < r.last)
        {
            run.expanded = true;
            self.rebuild();
        }
    }

    // At a shared endpoint, prefer opening a folded run. Left and Right
    // explicitly choose the direction even when both actions are possible.
    pub(super) fn action(&self, source: usize, expand: Option<bool>) -> Option<(usize, bool)> {
        self.runs
            .iter()
            .enumerate()
            .filter(|(_, r)| r.first <= source && source <= r.last && expand != Some(r.expanded))
            .min_by_key(|(_, r)| r.expanded)
            .map(|(i, r)| (i, !r.expanded))
    }

    pub(super) fn change(&mut self, source: usize, expand: Option<bool>) -> Option<usize> {
        let (i, expanded) = self.action(source, expand)?;
        let run = &mut self.runs[i];
        run.expanded = expanded;
        let target = if !expanded && source != run.last {
            run.first
        } else {
            source
        };
        self.rebuild();
        Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use githalo::workspace::{CommitRef, CommitRefKind};

    fn chain(n: usize) -> Vec<Commit> {
        (0..n)
            .map(|i| Commit {
                oid: i.to_string(),
                parents: (i + 1 < n)
                    .then(|| (i + 1).to_string())
                    .into_iter()
                    .collect(),
                subject: String::new(),
                author: String::new(),
                author_email: String::new(),
                gravatar: None,
                date: String::new(),
                timestamp: None,
                refs: vec![],
                is_unpushed: false,
                stash: None,
            })
            .collect()
    }

    #[test]
    fn commit_search_can_find_a_hidden_row_and_clearing_reveals_its_selection() {
        let mut commits = chain(6);
        commits[2].author = "Alex".into();
        commits[2].subject = "update editor".into();
        commits[2].date = "2026-02-02".into();
        let mut cache = super::super::LogViewCache::default();
        assert_eq!(*cache.visible(&commits, "", true, None), [0, 5]);
        for query in ["2", "AUTHOR:alex editor", "after:2026-01 before:2026-03"] {
            assert_eq!(*cache.visible(&commits, query, true, None), [2]);
        }
        assert!(cache.visible(&commits, "unknown", true, None).is_empty());
        assert_eq!(cache.visible(&commits, "", false, None).len(), 6);
        assert_eq!(*cache.visible(&commits, "  ", true, None), [0, 5]);
        assert_eq!(cache.visible(&commits, "", true, Some(2)).len(), 6);
    }

    #[test]
    fn endpoints_expand_and_interior_collapse_keeps_selection_visible() {
        let mut c = Compact::new(&chain(6));
        let old_page = c.visible();
        assert_eq!(c.change(5, Some(true)), Some(5));
        assert_eq!(*old_page, [0, 5]);
        assert_eq!(*c.visible(), [0, 1, 2, 3, 4, 5]);
        assert_eq!(c.change(3, None), Some(0));
        assert_eq!(*c.visible(), [0, 5]);
        assert_eq!(c.change(0, Some(false)), None);
        c.reveal(2);
        assert_eq!(c.visible().len(), 6);
    }

    #[test]
    fn shared_reference_can_expand_either_side_and_collapse_by_key() {
        let mut commits = chain(7);
        commits[3].refs.push(CommitRef {
            name: "v1".into(),
            kind: CommitRefKind::Tag,
        });
        let mut c = Compact::new(&commits);
        assert_eq!(*c.visible(), [0, 3, 6]);
        c.change(3, None);
        c.change(3, None);
        assert_eq!(c.visible().len(), 7);
        c.change(3, Some(false));
        assert_eq!(*c.visible(), [0, 3, 4, 5, 6]);
    }

    #[test]
    fn preserves_non_linear_edges_and_publication_boundaries() {
        let mut commits = chain(10);
        commits[0].parents.push("5".into());
        commits[7].is_unpushed = true;
        assert_eq!(*Compact::new(&commits).visible(), [0, 1, 4, 5, 6, 7, 8, 9]);
        commits[2].parents.clear();
        assert_eq!(
            *Compact::new(&commits).visible(),
            [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]
        );
    }

    #[test]
    fn limit_and_short_pages_preserve_loaded_boundary() {
        for n in 0..=2 {
            assert_eq!(Compact::new(&chain(n)).visible().len(), n);
        }
        assert_eq!(
            *Compact::new(&chain(LIMIT + 2)).visible(),
            [0, LIMIT - 1, LIMIT, LIMIT + 1]
        );
    }
}

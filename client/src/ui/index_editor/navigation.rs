use super::*;
use githalo::staging::{self, ChangeHunk, DiffSide};
use std::path::Path;

#[derive(Default)]
pub(super) struct Navigation {
    // One-based lines in HEAD, Index and Working Tree.
    lines: Vec<[usize; 3]>,
    current: Option<usize>,
}

impl Navigation {
    pub(super) fn load(snapshot: &ChangesSnapshot, path: &Path) -> Self {
        let hunks = |side, files: &[staging::FileChange]| {
            files
                .iter()
                .find(|f| f.path == path)
                .and_then(|f| staging::diff(snapshot, side, f).ok())
                .map(|diff| diff.hunks)
                .unwrap_or_default()
        };
        let staged = hunks(DiffSide::Staged, &snapshot.staged);
        let working = hunks(DiffSide::Unstaged, &snapshot.unstaged);
        Self::from_hunks(&staged, &working)
    }

    fn from_hunks(staged: &[ChangeHunk], working: &[ChangeHunk]) -> Self {
        let mut lines = Vec::with_capacity(staged.len() + working.len());
        for (changes, reverse) in [(staged, true), (working, false)] {
            for h in changes {
                let context = h
                    .text
                    .lines()
                    .skip(1)
                    .take_while(|line| line.starts_with(' '))
                    .count();
                let index = if reverse {
                    h.new_start + usize::from(h.new_count == 0)
                } else {
                    h.old_start + usize::from(h.old_count == 0)
                } + context;
                lines.push([
                    map_line(index, staged, true),
                    index,
                    map_line(index, working, false),
                ]);
            }
        }
        lines.sort_unstable_by_key(|row| row[1]);
        lines.dedup();
        Self {
            lines,
            current: None,
        }
    }

    pub(super) fn step(&mut self, forward: bool) -> Option<[usize; 3]> {
        let count = self.lines.len();
        if count == 0 {
            return None;
        }
        let current = match (self.current, forward) {
            (None, true) => 0,
            (None, false) => count - 1,
            (Some(i), true) => (i + 1) % count,
            (Some(i), false) => (i + count - 1) % count,
        };
        self.current = Some(current);
        Some(self.lines[current])
    }
}

// Git records a zero-length range after the preceding line.
fn map_line(line: usize, hunks: &[ChangeHunk], reverse: bool) -> usize {
    let count = hunks.partition_point(|h| {
        if reverse {
            h.new_start <= line
        } else {
            h.old_start <= line
        }
    });
    let Some(h) = hunks[..count].last() else {
        return line;
    };
    let (a, len_a, b, len_b) = if reverse {
        (h.new_start, h.new_count, h.old_start, h.old_count)
    } else {
        (h.old_start, h.old_count, h.new_start, h.new_count)
    };
    let start = a + usize::from(len_a == 0);
    let target = b + usize::from(len_b == 0);
    if line < start {
        return line;
    }
    let offset = line - start;
    if offset < len_a {
        target + offset.min(len_b.saturating_sub(1))
    } else {
        target + len_b + (offset - len_a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hunk(old_start: usize, old_count: usize, new_start: usize, new_count: usize) -> ChangeHunk {
        ChangeHunk {
            id: 0,
            header: String::new(),
            text: "@@\n-old\n+new\n".into(),
            old_start,
            old_count,
            new_start,
            new_count,
        }
    }

    #[test]
    fn aligns_changes_through_index_and_wraps_in_both_directions() {
        let mut nav = Navigation::from_hunks(&[hunk(2, 1, 2, 3)], &[hunk(8, 2, 8, 1)]);
        assert_eq!(nav.step(true), Some([2, 2, 2]));
        assert_eq!(nav.step(true), Some([6, 8, 8]));
        assert_eq!(nav.step(true), Some([2, 2, 2]));
        assert_eq!(nav.step(false), Some([6, 8, 8]));
        assert!(Navigation::default().step(false).is_none());
    }
    #[test]
    fn handles_insertions_at_start_deletion_and_context() {
        let mut nav = Navigation::from_hunks(&[hunk(0, 0, 1, 2)], &[hunk(4, 1, 3, 0)]);
        assert_eq!(nav.step(false), Some([2, 4, 4]));
        assert_eq!(nav.step(false), Some([1, 1, 1]));
        let mut h = hunk(4, 4, 4, 4);
        h.text = "@@\n a\n b\n-old\n+new\n".into();
        assert_eq!(
            Navigation::from_hunks(&[h], &[]).step(true),
            Some([6, 6, 6])
        );
    }
}

use super::*;
use staging::{LineCounts, LineStats};

#[derive(Default)]
pub(super) struct Cache {
    request: u64,
    rows: Weak<Vec<CommitTreeRow>>,
    stats: Option<Arc<LineStats>>,
    counts: Vec<Option<LineCounts>>,
    job: Option<(Arc<()>, gpui::Task<()>)>,
}

// Rows are in preorder. Fold direct children from the bottom up, skipping
// each child's subtree, including when a directory is collapsed.
fn aggregate(rows: &[CommitTreeRow], stats: &LineStats) -> Vec<Option<LineCounts>> {
    let mut counts = vec![None; rows.len()];
    for (i, row) in rows.iter().enumerate().rev() {
        counts[i] = match row {
            CommitTreeRow::File { entry, .. } => {
                if matches!(entry.display_kind, ChangeKind::Conflicted(_)) {
                    None
                } else {
                    stats.get(entry.preferred_side, &entry.path)
                }
            }
            CommitTreeRow::Directory { end, .. } | CommitTreeRow::Group { end, .. } => {
                let mut total = None;
                let mut child = i + 1;
                while child < *end {
                    if let Some(lines) = counts[child] {
                        let sum = total.get_or_insert(LineCounts::default());
                        sum.added += lines.added;
                        sum.deleted += lines.deleted;
                    }
                    child = match &rows[child] {
                        CommitTreeRow::Directory { end, .. } => *end,
                        _ => child + 1,
                    };
                }
                total
            }
        };
    }
    counts
}

impl DesktopView {
    pub(super) fn sync_line_counts(
        &self,
        snapshot: &Arc<ChangesSnapshot>,
        rows: &Arc<Vec<CommitTreeRow>>,
        cx: &mut Context<Self>,
    ) {
        let state = &self.workspace.daily;
        if !self.commit_staging_view
            || self.workspace.panel != Panel::Commit
            || state.awaiting_validation()
        {
            return;
        }
        let request = state.changes_request();
        let mut cache = self.daily_ui.line_counts.borrow_mut();
        let same_rows = cache.rows.as_ptr() == Arc::as_ptr(rows);
        if state.changes_loading {
            if !same_rows {
                cache.counts.clear();
            }
            return;
        }
        if same_rows && cache.request == request {
            return;
        }
        // Folding and scrolling don't change the source rows. Filtering and
        // grouping only need a fresh aggregation of the same Git statistics.
        if cache.request != request {
            cache.stats = None;
        }
        if !same_rows {
            cache.counts.clear();
        }
        cache.request = request;
        cache.rows = Arc::downgrade(rows);
        let stats = cache.stats.clone();
        let rows = rows.clone();
        let snapshot = snapshot.clone();
        let token = Arc::new(());
        let live = Arc::downgrade(&token);
        let worker = cx.background_executor().spawn(async move {
            let stats = stats.unwrap_or_else(|| {
                Arc::new(LineStats::read(&snapshot, || live.strong_count() != 0))
            });
            let counts = aggregate(&rows, &stats);
            (rows, stats, counts)
        });
        let task = cx.spawn(async move |view, cx| {
            let (rows, stats, counts) = worker.await;
            let _ = view.update(cx, |v, cx| {
                let cache = v.daily_ui.line_counts.get_mut();
                if v.workspace.daily.changes_request() != request
                    || cache.rows.as_ptr() != Arc::as_ptr(&rows)
                {
                    return;
                }
                cache.stats = Some(stats);
                cache.counts = counts;
                cache.job = None;
                cx.notify();
            });
        });
        cache.job = Some((token, task));
    }

    pub(super) fn working_line_counts(&self, index: usize) -> Option<impl IntoElement> {
        if !self.commit_staging_view {
            return None;
        }
        let lines = self
            .daily_ui
            .line_counts
            .borrow()
            .counts
            .get(index)
            .copied()
            .flatten()?;
        let theme = theme();
        let label = div()
            .flex()
            .items_center()
            .min_w_0()
            .overflow_hidden()
            .gap(px(4.))
            .text_size(rems(0.75))
            .font_weight(FontWeight::MEDIUM)
            .child(elide(format!("+{}", lines.added)).text_color(rgb(theme.success)))
            .child(elide(format!("−{}", lines.deleted)).text_color(rgb(theme.error)));
        #[cfg(all(test, windows))]
        let label = super::super::repo_tabs::native_test::track_as(
            label.id(("line-counts", index)),
            format!("lines-{}-{}", lines.added, lines.deleted).into(),
        );
        Some(label)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{init_test_repo, run_test_git};
    use super::*;

    #[test]
    fn totals_follow_filtered_files_and_do_not_double_count_nested_directories() {
        let (_dir, target) = init_test_repo();
        let root = &target.root;
        std::fs::create_dir_all(root.join("src/nested")).unwrap();
        std::fs::write(root.join("src/nested/a"), "a\nb\n").unwrap();
        std::fs::write(root.join("src/b"), "b\n").unwrap();
        run_test_git(root, &["add", "."]);
        std::fs::write(root.join("src/nested/a"), "a\n").unwrap();
        let snapshot = staging::changes(&target).unwrap();
        let stats = LineStats::read(&snapshot, || true);
        for grouped in [true, false] {
            for (query, added) in [("", 3), ("nested", 2)] {
                let filter = WorkingFilter {
                    path: query.to_owned(),
                    ..Default::default()
                };
                let (rows, _) = build_commit_tree_rows(&snapshot, true, grouped, None, &filter);
                let counts = aggregate(&rows, &stats);
                let [unstaged, staged] = split_file_lists(&rows);
                assert_eq!(
                    counts[unstaged.start],
                    Some(LineCounts {
                        added: 0,
                        deleted: 1
                    })
                );
                assert_eq!(counts[staged.start], Some(LineCounts { added, deleted: 0 }));
                if grouped {
                    assert_eq!(counts[staged.start + 1], counts[staged.start]);
                }
            }
        }
    }
}

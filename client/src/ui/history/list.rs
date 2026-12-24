use super::*;
use githalo::history::HistoryMove;
use gpui::{ClickEvent, Entity, UniformListScrollHandle};

fn page_direction(range: &Range<usize>, count: usize) -> Option<HistoryMove> {
    // UniformList also renders one row for measurement, regardless of scroll position.
    if range.len() <= 1 {
        return None;
    }
    if range.end.saturating_add(24) >= count {
        Some(HistoryMove::Older)
    } else if range.start < 24 {
        Some(HistoryMove::Newer)
    } else {
        None
    }
}

pub(in crate::ui) fn preserve_top(
    scroll: &UniformListScrollHandle,
    old_count: usize,
    new_top: usize,
) {
    let state = scroll.0.borrow();
    let Some(size) = state.last_item_size else {
        return;
    };
    let base = &state.base_handle;
    let old_top = base.logical_scroll_top().0;
    let height = size.contents.height / old_count.max(1) as f32;
    let offset = base.offset();
    base.set_offset(point(
        offset.x,
        offset.y + height * (old_top as f32 - new_top as f32),
    ));
}

struct DraggedCommit {
    page: Weak<Vec<Commit>>,
    source: usize,
}

pub(in crate::ui) trait LogHost: Sized + 'static {
    fn log_drop(
        &mut self,
        source: usize,
        destination: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
    fn log_page(&self) -> Option<&Arc<Vec<Commit>>>;

    fn auto_page(&mut self, direction: HistoryMove, cx: &mut Context<Self>);

    fn log_click(
        &mut self,
        source: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    );

    fn log_menu(
        &mut self,
        source: usize,
        branch: Option<String>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    );

    fn show_hidden_refs(
        &mut self,
        event: &OpenHiddenRefs,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
}

pub(in crate::ui) struct LogRow<'a, T: LogHost> {
    pub(super) columns: &'a LogColumns,
    entity: &'a Entity<T>,
    window: &'a Window,
    page: &'a Weak<Vec<Commit>>,
}

// A row index is only valid for the page that produced the graph and its listeners.
fn same_page(page: &Weak<Vec<Commit>>, current: Option<&Arc<Vec<Commit>>>) -> bool {
    current.is_some_and(|commits| std::ptr::eq(page.as_ptr(), Arc::as_ptr(commits)))
}

impl LogColumns {
    pub(in crate::ui) fn list<T: LogHost>(
        self,
        id: &'static str,
        page: &Arc<Vec<Commit>>,
        count: usize,
        scroll: &UniformListScrollHandle,
        cx: &Context<T>,
        render: impl Fn(&T, usize, &LogRow<'_, T>) -> Option<Stateful<Div>> + 'static,
    ) -> crate::ui::scrollbar::ScrollFrame<gpui::UniformList> {
        let host = cx.weak_entity();
        let page = Arc::downgrade(page);
        uniform_list(id, count, move |range, window, cx| {
            let Some(entity) = host.upgrade() else {
                return Vec::new();
            };
            let view = entity.read(cx);
            if !same_page(&page, view.log_page()) {
                return Vec::new();
            }
            let row = LogRow {
                columns: &self,
                entity: &entity,
                window,
                page: &page,
            };
            let direction = page_direction(&range, count);
            let items = range
                .filter_map(|index| render(view, index, &row))
                .collect();
            if let Some(direction) = direction {
                let page = page.clone();
                cx.defer(move |cx| {
                    entity.update(cx, |view, cx| {
                        if same_page(&page, view.log_page()) {
                            view.auto_page(direction, cx);
                        }
                    });
                });
            }
            items
        })
        .track_scrollbar(scroll)
        .flex_1()
        .min_w_0()
        .min_h_0()
    }
}

impl<T: LogHost> LogRow<'_, T> {
    pub(super) fn listener<E: 'static>(
        &self,
        action: impl Fn(&mut T, &E, &mut Window, &mut Context<T>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let page = self.page.clone();
        self.window
            .listener_for(self.entity, move |view, event, window, cx| {
                if same_page(&page, view.log_page()) {
                    action(view, event, window, cx);
                }
            })
    }

    fn context_menu(
        &self,
        source: usize,
        branch: Option<String>,
    ) -> impl Fn(&Point<Pixels>, &mut Window, &mut App) + 'static {
        self.listener(move |view, position: &Point<Pixels>, window, cx| {
            cx.stop_propagation();
            view.log_menu(source, branch.clone(), *position, window, cx);
        })
    }

    pub(in crate::ui) fn commit<'a>(
        &self,
        commit: &'a Commit,
        source: usize,
        selected: bool,
        refs: impl Iterator<Item = &'a CommitRef>,
    ) -> Stateful<Div> {
        self.columns
            .row(
                commit,
                source,
                selected,
                refs,
                |badge, reference| {
                    badge
                        .tab_index(0)
                        .focus_visible(|s| s.border_color(rgb(theme().brand)))
                        .on_context_menu(self.context_menu(source, Some(reference)))
                },
                self.listener(T::show_hidden_refs),
            )
            .on_click(
                self.listener(move |view, event, window, cx| {
                    view.log_click(source, event, window, cx)
                }),
            )
            .on_context_menu(self.context_menu(source, None))
            .when(commit.stash.is_none() && commit.parents.len() <= 1, |row| {
                row.on_drag(
                    DraggedCommit {
                        source,
                        page: self.page.clone(),
                    },
                    |drag, offset, _, cx| {
                        let subject = drag
                            .page
                            .upgrade()
                            .map(|p| p[drag.source].subject.clone())
                            .unwrap_or_default();
                        cx.new(|_| crate::ui::sidebar::DragLabel(subject, offset))
                    },
                )
                .drag_over::<DraggedCommit>(|style, _, _, _| style.bg(rgb(theme().brand_bg)))
                .on_drop::<DraggedCommit>(self.listener(
                    move |v, drag: &DraggedCommit, w, cx| {
                        if drag.source != source && same_page(&drag.page, v.log_page()) {
                            v.log_drop(drag.source, source, w, cx);
                        }
                    },
                ))
            })
    }
}

impl LogHost for DesktopView {
    fn log_drop(
        &mut self,
        source: usize,
        destination: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let page = &self.workspace.commits;
        self.open_graph_rewrite(
            page[source].oid.clone(),
            page[destination].oid.clone(),
            source > destination,
            w,
            cx,
        );
    }

    fn auto_page(&mut self, direction: HistoryMove, cx: &mut Context<Self>) {
        if !self.workspace.history_loading
            && !self.workspace.history_page_failed
            && self.workspace.history_window.can_move(direction)
            && self.history_search().read(cx).text().trim().is_empty()
            && self.active_git_ready()
            && self.overlay.is_none()
        {
            self.workspace.page_history(direction);
            cx.notify();
        }
    }

    fn log_page(&self) -> Option<&Arc<Vec<Commit>>> {
        Some(&self.workspace.commits)
    }

    fn log_click(
        &mut self,
        source: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.modifiers();
        self.log_focus.focus(window, cx);
        self.handle_commit_click(source, modifiers.shift, modifiers.secondary(cx), cx);
    }

    fn log_menu(
        &mut self,
        source: usize,
        branch: Option<String>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.log_focus.focus(window, cx);
        let oid = &self.workspace.commits[source].oid;
        let menu = if let Some(reference) = branch {
            let Some(target) = self.active_worktree().cloned() else {
                return;
            };
            let oid = oid.clone();
            self.dispatch(Action::SelectCommit(oid.clone()), cx);
            MenuKind::GraphBranch(GraphBranch::new(target, oid, reference))
        } else if !self.log_worktree_selected()
            && self.workspace.selected_commits.len() > 1
            && self.workspace.selected_commits.contains(oid)
        {
            MenuKind::Commits(self.workspace.selected_commits.clone())
        } else {
            let oid = oid.clone();
            self.dispatch(Action::SelectCommit(oid.clone()), cx);
            MenuKind::Commit(oid)
        };
        self.open_menu(menu, position, window, cx);
    }

    fn show_hidden_refs(
        &mut self,
        event: &OpenHiddenRefs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(commit) = event.commit(&self.workspace.commits) else {
            return;
        };
        let Some(target) = self.active_worktree() else {
            return;
        };
        let Some(hidden) = HiddenRefs::new(
            target,
            commit,
            commit.refs.iter().take(event.end),
            event.skip,
        ) else {
            return;
        };
        self.log_focus.focus(window, cx);
        self.dispatch(Action::SelectCommit(hidden.oid.clone()), cx);
        self.open_menu(MenuKind::HiddenRefs(hidden), event.position, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_events_apply_only_to_the_page_that_created_them() {
        let current = Arc::new(Vec::new());
        let page = Arc::downgrade(&current);
        let replacement = Arc::new(Vec::new());
        assert!(same_page(&page, Some(&current)));
        assert!(!same_page(&page, Some(&replacement)));
        assert!(!same_page(&page, None));
        drop(current);
        assert!(page.upgrade().is_none());
        assert!(!same_page(&page, Some(&replacement)));
    }
}

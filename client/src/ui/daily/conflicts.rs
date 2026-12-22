use super::*;
use githalo::conflict_ops::ConflictAction::{self, *};
use githalo::workspace::RepoOpAction;

pub(in crate::ui) enum ConflictConfirmation {
    File(Arc<ChangeDiff>, ConflictAction),
    StageGroup(Arc<staging::ConflictSelection>),
}

pub(super) fn both_modified(diff: &ChangeDiff) -> bool {
    matches!(&diff.file.kind, ChangeKind::Conflicted(code) if code == "UU")
}

pub(super) fn chosen_side(diff: &ChangeDiff) -> Option<&'static str> {
    let preview = diff.conflict.as_ref()?;
    if preview.matches_side(TakeOurs) {
        Some(tr!(CONFLICT_EQUALS_OURS))
    } else if preview.matches_side(TakeTheirs) {
        Some(tr!(CONFLICT_EQUALS_THEIRS))
    } else {
        None
    }
}

fn command(action: ConflictAction) -> (&'static str, &'static str, &'static str) {
    match action {
        TakeOurs => ("take-ours", tr!(CONFLICT_TAKE_OURS), "Ctrl+Shift+V"),
        TakeTheirs => ("take-theirs", tr!(CONFLICT_TAKE_THEIRS), "Ctrl+Alt+V"),
        Recreate => ("recreate-conflict", tr!(CONFLICT_RECREATE), ""),
        Stage => ("stage-resolution", tr!(WORKFLOW_STAGE), "Ctrl+T"),
        RestoreHead => ("discard-conflict", tr!(WORKFLOW_DISCARD_FILE), "Ctrl+Z"),
    }
}

impl DesktopView {
    pub(in crate::ui) fn stage_conflict_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(preview) = self
            .working_group()
            .and_then(|g| g.conflicts())
            .filter(|p| p.can_stage())
            .cloned()
        else {
            return;
        };
        if !preview.includes_deletion() {
            self.dispatch_repo_op(RepoOpAction::StageConflicts(preview), cx);
            return;
        }
        self.open_confirmation(
            Dialog::ConfirmConflict(ConflictConfirmation::StageGroup(preview)),
            window,
            cx,
        );
    }

    pub(in crate::ui) fn selected_conflict(&self) -> Option<&Arc<ChangeDiff>> {
        let state = &self.workspace.daily;
        let diff = state.diff.as_ref()?;
        let (side, path) = state.selection.as_ref()?;
        (self.workspace.panel == Panel::Commit
            && self.working_group().is_none()
            && Some(&diff.worktree) == self.active_worktree()
            && *side == diff.side
            && *path == diff.file.path
            && both_modified(diff))
        .then_some(diff)
    }

    pub(in crate::ui) fn conflict_action_enabled(&self, action: ConflictAction) -> bool {
        !self.workspace.daily.changes_loading
            && !self.workspace.daily.diff_loading
            && self.daily_can_write()
            && self
                .selected_conflict()
                .filter(|d| action != RestoreHead || d.head.oid.is_some())
                .and_then(|d| d.conflict.as_ref())
                .is_some_and(|p| p.allows(action))
    }

    pub(in crate::ui) fn run_conflict_action(
        &mut self,
        action: ConflictAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.is_some() || !self.conflict_action_enabled(action) {
            return;
        }
        let Some(diff) = self.selected_conflict().cloned() else {
            return;
        };
        let missing = diff
            .conflict
            .as_ref()
            .is_some_and(|p| p.working_file_missing());
        let confirm = match action {
            RestoreHead => true,
            Stage => missing,
            // Conflict markers can coexist with manual edits that Git cannot recover.
            _ => !missing && chosen_side(&diff).is_none(),
        };
        if confirm {
            self.open_confirmation(
                Dialog::ConfirmConflict(ConflictConfirmation::File(diff, action)),
                window,
                cx,
            );
        } else {
            self.dispatch_repo_op(RepoOpAction::ConflictAction { diff, action }, cx);
        }
    }

    pub(in crate::ui) fn confirm_conflict_dialog(
        &self,
        dialog: &ConflictConfirmation,
        cx: &mut Context<Self>,
    ) -> Div {
        let (warning, label, target) = match dialog {
            ConflictConfirmation::File(diff, action) => {
                let (warning, label) = match action {
                    RestoreHead => (tr!(CONFLICT_RESTORE_WARNING), tr!(CONFLICT_RESTORE_HEAD)),
                    Stage => (tr!(CONFLICT_DELETE_WARNING), tr!(CONFLICT_STAGE_DELETION)),
                    _ => (tr!(CONFLICT_REPLACE_WARNING), command(*action).1),
                };
                (warning, label, &diff.worktree)
            }
            ConflictConfirmation::StageGroup(group) => (
                tr!(CONFLICT_STAGE_DELETIONS),
                tr!(WORKFLOW_STAGE),
                group.worktree(),
            ),
        };
        let enabled = self.daily_can_write() && Some(target) == self.active_worktree();
        let confirm = danger_button("confirm-conflict", label, enabled).w(rems(11.));
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(crate::ui::overlay::dialog_heading(label))
            .child(warning)
            .when_some(
                match dialog {
                    ConflictConfirmation::File(diff, _) => {
                        Some(diff.file.path.display().to_string())
                    }
                    _ => None,
                },
                |body, path| body.child(div().text_color(rgb(theme().warning)).child(path)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .justify_end()
                    .child(
                        text_button("cancel-conflict", tr!(COMMON_CANCEL), false)
                            .w(rems(11.))
                            .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
                    )
                    .child(confirm.when(enabled, |b| {
                        b.on_click(cx.listener(|v, _, w, cx| {
                            let Some(Overlay::Dialog(Dialog::ConfirmConflict(dialog))) = &v.overlay
                            else {
                                return;
                            };
                            let op = match dialog {
                                ConflictConfirmation::File(diff, action) => {
                                    RepoOpAction::ConflictAction {
                                        diff: diff.clone(),
                                        action: *action,
                                    }
                                }
                                ConflictConfirmation::StageGroup(group) => {
                                    RepoOpAction::StageConflicts(group.clone())
                                }
                            };
                            v.dismiss_overlay_after_submit(w, cx);
                            v.dispatch_repo_op(op, cx);
                        }))
                    })),
            )
    }

    pub(in crate::ui) fn conflict_menu_items(
        &self,
        path: &Path,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        [TakeOurs, TakeTheirs, Recreate]
            .into_iter()
            .map(|action| {
                let (id, label, hint) = command(action);
                let Some(diff) = self
                    .selected_conflict()
                    .filter(|d| d.file.path == path && self.conflict_action_enabled(action))
                    .cloned()
                else {
                    return crate::ui::commands::disabled_item(id, label.into(), hint, false);
                };
                crate::ui::branches::menu_item_shortcut(id, label, hint, cx, move |v, _, w, cx| {
                    v.close_overlay(w, cx);
                    if same_arc(v.selected_conflict(), Some(&diff)) {
                        v.run_conflict_action(action, w, cx);
                    }
                })
            })
            .collect()
    }

    pub(super) fn conflict_toolbar(&self, diff: &Arc<ChangeDiff>, cx: &mut Context<Self>) -> Div {
        let current = same_arc(self.selected_conflict(), Some(diff));
        let solver_enabled = current
            && self.daily_can_write()
            && !self.workspace.daily.diff_loading
            && !self.workspace.daily.changes_loading;
        let expected = diff.clone();
        let missing = diff
            .conflict
            .as_ref()
            .is_some_and(|p| p.working_file_missing());
        let mut bar = div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .py(px(4.))
            .bg(rgb(theme().warn_bg))
            .border_b_1()
            .border_color(rgb(theme().warn_border))
            .child(
                div()
                    .text_size(rems(0.8125))
                    .text_color(rgb(theme().warning))
                    .child(if missing {
                        tr!(CONFLICT_MISSING)
                    } else {
                        chosen_side(diff).unwrap_or(tr!(CONFLICT_BOTH_MODIFIED))
                    }),
            )
            .child(div().flex_1())
            .child(
                command_button(
                    "working-resolve-conflict",
                    tr!(WORKFLOW_CONFLICT),
                    true,
                    solver_enabled,
                )
                .when(solver_enabled, |b| {
                    b.on_click(cx.listener(move |v, _, w, cx| {
                        if same_arc(v.selected_conflict(), Some(&expected)) {
                            v.open_resolve_conflict_dialog(expected.file.path.clone(), w, cx);
                        }
                    }))
                }),
            );
        for action in [TakeOurs, TakeTheirs, Recreate, RestoreHead, Stage] {
            let (id, label, _) = command(action);
            let label = match action {
                Stage if missing => tr!(CONFLICT_STAGE_DELETION),
                Stage if diff.conflict.as_ref().is_some_and(|p| p.allows(Stage)) => {
                    tr!(COMMON_MARK_RESOLVED)
                }
                _ => label,
            };
            let enabled = current && self.conflict_action_enabled(action);
            let expected = diff.clone();
            let button = command_button(id, label, false, enabled);
            bar = bar.child(button.when(enabled, |b| {
                b.on_click(cx.listener(move |v, _, w, cx| {
                    if same_arc(v.selected_conflict(), Some(&expected)) {
                        v.run_conflict_action(action, w, cx);
                    }
                }))
            }));
        }
        bar
    }
}

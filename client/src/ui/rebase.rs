use githalo::i18n::msg;
use githalo::tr;
use githalo::tr_format;
use std::ffi::OsString;
use std::sync::Arc;

use crate::ui::list_keys::ScrollKeys;
use githalo::rebase_ops::{RebaseStatus, RebaseTodoAction, RebaseTodoItem};
use githalo::workspace::{Action, Panel, RepoOpAction, RepoOpPreview};
use githalo::worktree::WorktreeTarget;
use gpui::{
    Context, Div, Entity, FontWeight, Pixels, Role, SharedString, Stateful, Toggled, Window, div,
    prelude::*, px, rgb,
};

use super::components::*;
use super::daily::check_indicator;
use super::operations::{branch_label, review_detail};
use super::overlay::{Dialog, Overlay, dialog_heading};
use super::{DesktopView, TextField};

pub(super) struct RebaseDialog {
    pub(super) target: WorktreeTarget,
    pub(super) onto_ref: OsString,
    pub(super) autostash: bool,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum InteractiveRowKind {
    Modify,
    Split,
    Pick,
    Reword,
    EditAuthor,
    Squash,
    Fixup,
    Drop,
}

impl InteractiveRowKind {
    fn label(self) -> &'static str {
        match self {
            Self::Modify => tr!(TOOLS_MODIFY),
            Self::Split => tr!(TOOLS_SPLIT),
            Self::Pick => "Pick",
            Self::Reword => "Reword",
            Self::EditAuthor => tr!(TOOLS_EDIT_AUTHOR),
            Self::Squash => "Squash",
            Self::Fixup => "Fixup",
            Self::Drop => "Drop",
        }
    }

    fn colors(self) -> (u32, u32, u32) {
        match self {
            Self::Modify | Self::Split | Self::Pick => {
                (theme().accent_bg, theme().accent_border, theme().link)
            }
            Self::Reword | Self::EditAuthor => {
                (theme().success_bg, theme().success_border, theme().success)
            }
            Self::Squash | Self::Fixup => (
                theme().remote_bg,
                theme().remote_border,
                theme().remote_text,
            ),
            Self::Drop => (theme().danger_bg, theme().danger_border, theme().error),
        }
    }
}

pub(super) struct InteractiveRow {
    pub(super) oid: String,
    pub(super) original_subject: String,
    pub(super) kind: InteractiveRowKind,
    pub(super) message_input: Option<Entity<TextField>>,
}

enum Rewrite {
    Plan,
    Author,
    Drag { source: String, destination: String },
}

fn author_field(
    commit: &githalo::history::Commit,
    cx: &mut Context<DesktopView>,
) -> Entity<TextField> {
    cx.new(|cx| {
        TextField::new(
            msg::TOOLS_AUTHOR_VALUE,
            format!("{} <{}>", commit.author, commit.author_email),
            false,
            cx,
        )
    })
}

fn reorder(
    rows: &mut Vec<InteractiveRow>,
    source: &str,
    destination: &str,
    combine: bool,
) -> Option<usize> {
    let from = rows.iter().position(|r| r.oid == source)?;
    let to = rows.iter().position(|r| r.oid == destination)?;
    if from == to {
        return None;
    }
    let row = rows.remove(from);
    // Squash always folds the next pick into the destination.
    let index = to + usize::from(combine && from > to);
    rows.insert(index, row);
    Some(index)
}

pub(super) struct InteractiveRebaseDialog {
    intent: Rewrite,
    pub(super) target: WorktreeTarget,
    pub(super) from_oid: String,
    pub(super) loaded_preview_id: u64,
    pub(super) rows: Vec<InteractiveRow>,
    pub(super) autostash: bool,
    pub(super) error: Option<SharedString>,
}

impl DesktopView {
    pub(super) fn active_rebase(&self) -> Option<&Arc<RebaseStatus>> {
        self.workspace
            .repo_ops
            .rebase_status
            .as_ref()
            .filter(|status| Some(status.worktree()) == self.active_worktree())
    }

    pub(super) fn sync_rebase_dialog(&mut self, cx: &mut Context<Self>) {
        let state = &self.workspace.repo_ops;
        let preview_id = state.preview_id;
        let Some(RepoOpPreview::InteractiveRebase(preview)) = &state.preview else {
            return;
        };
        let Some(Overlay::Dialog(Dialog::InteractiveRebase(form))) = &mut self.overlay else {
            return;
        };
        if form.loaded_preview_id == preview_id
            || preview.worktree() != &form.target
            || preview.from_oid != form.from_oid
        {
            return;
        }
        form.loaded_preview_id = preview_id;
        form.rows = preview
            .commits()
            .iter()
            .map(|commit| InteractiveRow {
                oid: commit.oid.clone(),
                original_subject: commit.subject.clone(),
                kind: InteractiveRowKind::Pick,
                message_input: None,
            })
            .collect();
        match &form.intent {
            Rewrite::Plan if preview.auto_fixup => auto_fixup(&mut form.rows),
            Rewrite::Author => {
                if let Some((row, commit)) = form
                    .rows
                    .iter_mut()
                    .zip(preview.commits())
                    .find(|(row, _)| row.oid == form.from_oid)
                    && commit.parents.len() <= 1
                {
                    row.kind = InteractiveRowKind::EditAuthor;
                    row.message_input = Some(author_field(commit, cx));
                } else {
                    form.rows.clear();
                    form.error = Some(tr!(TOOLS_AUTHOR_RANGE).into());
                }
            }
            Rewrite::Drag {
                source,
                destination,
            } if preview.flattens_merges
                || source == destination
                || ![source, destination]
                    .iter()
                    .all(|oid| form.rows.iter().any(|r| &r.oid == *oid)) =>
            {
                form.rows.clear();
                form.error = Some(tr!(TOOLS_DRAG_RANGE).into());
            }
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn open_rebase_dialog(
        &mut self,
        onto_ref: OsString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_start_repo_op() {
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        self.open_confirmation(
            Dialog::Rebase(RebaseDialog {
                target: target.clone(),
                onto_ref: onto_ref.clone(),
                autostash: false,
            }),
            window,
            cx,
        );
        self.dispatch_repo_op(RepoOpAction::PrepareRebase { target, onto_ref }, cx);
    }

    pub(super) fn open_interactive_rebase_dialog(
        &mut self,
        from_oid: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_rewrite(from_oid, Rewrite::Plan, window, cx);
    }

    pub(super) fn open_author(&mut self, oid: String, w: &mut Window, cx: &mut Context<Self>) {
        self.open_rewrite(oid, Rewrite::Author, w, cx);
    }

    pub(super) fn open_graph_rewrite(
        &mut self,
        source: String,
        destination: String,
        source_older: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.is_some() {
            return;
        }
        let from = if source_older { &source } else { &destination };
        self.open_rewrite(
            from.clone(),
            Rewrite::Drag {
                source,
                destination,
            },
            w,
            cx,
        );
    }

    fn choose_graph_action(&mut self, combine: bool, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::InteractiveRebase(form))) = &mut self.overlay else {
            return;
        };
        let Rewrite::Drag {
            source,
            destination,
        } = &form.intent
        else {
            return;
        };
        let Some(index) = reorder(&mut form.rows, source, destination, combine) else {
            return;
        };
        if combine {
            let message = format!(
                "{}\n\n{}",
                form.rows[index - 1].original_subject,
                form.rows[index].original_subject
            );
            let row = &mut form.rows[index];
            row.kind = InteractiveRowKind::Squash;
            row.message_input = Some(cx.new(|cx| {
                let mut field = TextField::multiline(msg::REBASE_NEW_MESSAGE, cx);
                field.restore_text(message, cx);
                field.set_height(Some(px(80.)), cx);
                field
            }));
        }
        form.intent = Rewrite::Plan;
        cx.notify();
    }

    fn open_rewrite(
        &mut self,
        from_oid: String,
        intent: Rewrite,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_start_repo_op() {
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        self.open_confirmation(
            Dialog::InteractiveRebase(InteractiveRebaseDialog {
                intent,
                target: target.clone(),
                from_oid: from_oid.clone(),
                loaded_preview_id: 0,
                rows: Vec::new(),
                autostash: false,
                error: None,
            }),
            window,
            cx,
        );
        self.dispatch_repo_op(
            RepoOpAction::PrepareInteractiveRebase { target, from_oid },
            cx,
        );
    }

    pub(super) fn rebase_banner(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let status = self.active_rebase()?.clone();
        let conflicts = status.conflicts();
        let has_conflicts = !conflicts.is_empty();
        let writable = self.daily_can_write() && !self.workspace.repo_ops.loading;
        let can_continue = writable && !has_conflicts;

        let step = status
            .progress()
            .map(|(cur, total)| format!(" · {cur}/{total}"))
            .unwrap_or_default();
        let kind_label = if status.is_interactive() {
            tr!(COMMON_INTERACTIVE_REBASE)
        } else {
            "Rebase"
        };
        let (accent, badge_bg, badge_border, badge_fg, badge_label, subtitle) = if has_conflicts {
            (
                theme().error,
                theme().danger_bg,
                theme().danger_border,
                theme().error,
                tr_format!(RebaseDialogConflict, kind_label, step),
                tr!(REBASE_DIALOG_RESOLVE_CONFLICTS_THEN_CLICK_CONTINUE_REBASE_OR),
            )
        } else {
            (
                theme().success,
                theme().success_bg,
                theme().success_border,
                theme().success,
                tr_format!(RebaseDialogReady, kind_label, step),
                if status.editing() {
                    tr!(TOOLS_REBASE_PAUSE)
                } else {
                    tr!(REBASE_DIALOG_ALL_CONFLICTS_ARE_RESOLVED_STAGED_READY_CONTINUE)
                },
            )
        };

        let continue_status = status.clone();
        let skip_status = status.clone();
        let abort_status = status.clone();
        let resolve_status = status.clone();
        let stopped_label = match status.stopped_oid() {
            Some(oid) => format!("{}  {}", short_oid(oid), status.stopped_subject()),
            None => tr_format!(RebaseDialogBase, commit = short_oid(status.onto_oid())),
        };

        Some(
            div()
                .id("rebase-banner")
                .flex_shrink_0()
                .mx(px(8.))
                .mt(px(8.))
                .mb(px(4.))
                .rounded(px(7.))
                .border_1()
                .border_color(rgb(badge_border))
                .bg(rgb(theme().card))
                .overflow_hidden()
                .shadow_sm()
                .flex()
                .child(div().w(px(3.)).flex_shrink_0().bg(rgb(accent)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(10.))
                        .py(px(8.))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .min_w_0()
                                .child(pill(badge_label, badge_bg, badge_border, badge_fg))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.))
                                        .child(pill(
                                            status.head_name().to_owned(),
                                            theme().accent_bg,
                                            theme().accent_border,
                                            theme().link,
                                        ))
                                        .child(
                                            elide(stopped_label).font_weight(FontWeight::MEDIUM),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.))
                                        .flex_shrink_0()
                                        .when(has_conflicts, |row| {
                                            row.child(
                                                command_button(
                                                    "open-rebase-conflicts",
                                                    tr!(COMMON_VIEW_CONFLICTS),
                                                    false,
                                                    true,
                                                )
                                                .on_click(cx.listener(|view, _, _, cx| {
                                                    view.sidebar_visible = true;
                                                    view.dispatch(
                                                        Action::ShowPanel(Panel::Commit),
                                                        cx,
                                                    );
                                                    view.refresh_app_menus(cx);
                                                })),
                                            )
                                        })
                                        .child(
                                            icon_button(
                                                "reload-rebase-state",
                                                Icon::Reload,
                                                tr!(REBASE_DIALOG_REFRESH_REBASE_STATE),
                                            )
                                            .on_click(
                                                cx.listener(|view, _, _, cx| {
                                                    view.dispatch_repo_op(
                                                        RepoOpAction::ReloadStates,
                                                        cx,
                                                    );
                                                }),
                                            ),
                                        )
                                        .child(
                                            command_button(
                                                "continue-rebase",
                                                if status.incomplete() {
                                                    tr!(TOOLS_ANYWAY)
                                                } else {
                                                    tr!(REBASE_DIALOG_CONTINUE_REBASE)
                                                },
                                                !has_conflicts,
                                                can_continue,
                                            )
                                            .when(
                                                can_continue,
                                                |btn| {
                                                    btn.on_click(cx.listener(
                                                        move |view, _, _, cx| {
                                                            view.dispatch_repo_op(
                                                                RepoOpAction::ContinueRebase {
                                                                    allow_incomplete: continue_status.incomplete(),
                                                                    status: continue_status.clone(),
                                                                },
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                },
                                            ),
                                        )
                                        .child(
                                            command_button(
                                                "skip-rebase",
                                                tr!(REBASE_DIALOG_SKIP),
                                                false,
                                                writable,
                                            )
                                            .when(
                                                writable,
                                                |btn| {
                                                    btn.on_click(cx.listener(
                                                        move |view, _, _, cx| {
                                                            view.dispatch_repo_op(
                                                                RepoOpAction::SkipRebase {
                                                                    status: skip_status.clone(),
                                                                },
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                },
                                            ),
                                        )
                                        .child(
                                            danger_button(
                                                "abort-rebase",
                                                tr!(COMMON_ABORT_ACTION),
                                                writable,
                                            )
                                            .when(
                                                writable,
                                                |btn| {
                                                    btn.on_click(cx.listener(
                                                        move |view, _, window, cx| {
                                                            view.open_confirmation(
                                                                Dialog::AbortRebase(
                                                                    abort_status.clone(),
                                                                ),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                },
                                            ),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(theme().muted))
                                .child(subtitle),
                        )
                        .when(has_conflicts, |body| {
                            body.child(self.conflict_file_rows(
                                "rebase-conflict",
                                conflicts,
                                writable,
                                move |view, path, cx| {
                                    view.dispatch_repo_op(
                                        RepoOpAction::MarkRebaseResolved {
                                            status: resolve_status.clone(),
                                            path,
                                        },
                                        cx,
                                    );
                                },
                                cx,
                            ))
                        }),
                ),
        )
    }

    pub(super) fn commit_panel_rebase_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        let status = self.active_rebase()?.clone();
        let conflicts = status.conflicts().len();
        let writable = self.daily_can_write() && !self.workspace.repo_ops.loading;
        let can_continue = writable && conflicts == 0;
        let continue_status = status.clone();
        let skip_status = status.clone();
        let abort_status = status.clone();
        let step = status
            .progress()
            .map(|(c, t)| format!(" ({c}/{t})"))
            .unwrap_or_default();
        let (border, fg, summary) = if conflicts > 0 {
            (
                theme().danger_border,
                theme().error,
                tr_format!(RebaseDialogRebaseConflictsFilesRemaining, step, conflicts),
            )
        } else {
            (
                theme().success_border,
                theme().success,
                tr_format!(RebaseDialogRebaseReadyContinue, step),
            )
        };
        Some(
            div()
                .mx(px(7.))
                .mt(px(6.))
                .p(px(8.))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(border))
                .bg(rgb(theme().card))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(fg))
                        .child(summary),
                )
                .when(
                    status.editing() && !status.incomplete() && can_continue,
                    |col| {
                        let status = status.clone();
                        col.child(
                            command_button("step-rebase", tr!(TOOLS_STEP), false, true).on_click(
                                cx.listener(move |v, _, _, cx| {
                                    v.dispatch_repo_op(RepoOpAction::StepRebase(status.clone()), cx)
                                }),
                            ),
                        )
                    },
                )
                .when(status.incomplete(), |col| {
                    let status = status.clone();
                    col.child(tr!(TOOLS_INCOMPLETE)).child(
                        command_button("restore-split", tr!(TOOLS_PUT_INDEX), false, writable)
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.dispatch_repo_op(
                                    RepoOpAction::RestoreSplitIndex(status.clone()),
                                    cx,
                                )
                            })),
                    )
                })
                .when(status.editing(), |col| {
                    let ready = writable
                        && conflicts == 0
                        && self
                            .draft()
                            .is_some_and(|f| !f.read(cx).text().trim().is_empty())
                        && self
                            .workspace
                            .daily
                            .changes
                            .as_ref()
                            .is_some_and(|s| !s.staged.is_empty());
                    col.child(tr!(TOOLS_EDIT_HINT)).child(
                        div().flex().gap(px(4.)).children(
                            [tr!(TOOLS_COMMIT), tr!(TOOLS_AMEND)]
                                .into_iter()
                                .enumerate()
                                .map(|(i, label)| {
                                    let status = status.clone();
                                    let ready = ready && (!status.splitting() || i == 0);
                                    command_button(("edit-commit", i), label, false, ready).when(
                                        ready,
                                        |btn| {
                                            btn.on_click(cx.listener(move |view, _, _, cx| {
                                                if let (Some(draft), Some(snapshot)) = (
                                                    view.draft(),
                                                    view.workspace.daily.changes.clone(),
                                                ) {
                                                    let message = draft.read(cx).text().to_owned();
                                                    view.dispatch_repo_op(
                                                        RepoOpAction::CommitEdit {
                                                            status: status.clone(),
                                                            snapshot,
                                                            message,
                                                            amend: i == 1,
                                                        },
                                                        cx,
                                                    );
                                                }
                                            }))
                                        },
                                    )
                                }),
                        ),
                    )
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(
                            command_button(
                                "sidebar-continue-rebase",
                                if status.incomplete() {
                                    tr!(TOOLS_ANYWAY)
                                } else {
                                    tr!(COMMON_CONTINUE)
                                },
                                conflicts == 0,
                                can_continue,
                            )
                            .h(px(24.))
                            .text_size(px(11.5))
                            .when(can_continue, |btn| {
                                btn.on_click(cx.listener(move |view, _, _, cx| {
                                    view.dispatch_repo_op(
                                        RepoOpAction::ContinueRebase {
                                            allow_incomplete: continue_status.incomplete(),
                                            status: continue_status.clone(),
                                        },
                                        cx,
                                    );
                                }))
                            }),
                        )
                        .child(
                            command_button(
                                "sidebar-skip-rebase",
                                tr!(REBASE_DIALOG_SKIP),
                                false,
                                writable,
                            )
                            .h(px(24.))
                            .text_size(px(11.5))
                            .when(writable, |btn| {
                                btn.on_click(cx.listener(move |view, _, _, cx| {
                                    view.dispatch_repo_op(
                                        RepoOpAction::SkipRebase {
                                            status: skip_status.clone(),
                                        },
                                        cx,
                                    );
                                }))
                            }),
                        )
                        .child(
                            danger_button(
                                "sidebar-abort-rebase",
                                tr!(COMMON_ABORT_ACTION),
                                writable,
                            )
                            .h(px(24.))
                            .text_size(px(11.5))
                            .when(writable, |btn| {
                                btn.on_click(cx.listener(move |view, _, window, cx| {
                                    view.open_confirmation(
                                        Dialog::AbortRebase(abort_status.clone()),
                                        window,
                                        cx,
                                    );
                                }))
                            }),
                        ),
                ),
        )
    }

    pub(super) fn rebase_dialog(
        &self,
        form: &RebaseDialog,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &self.workspace.repo_ops;
        let current = self.active_worktree() == Some(&form.target);
        let preview = match &state.preview {
            Some(RepoOpPreview::Rebase(p))
                if current
                    && p.worktree() == &form.target
                    && p.onto_ref() == form.onto_ref.as_os_str() =>
            {
                Some(p)
            }
            _ => None,
        };
        let ready = preview.is_some() && self.daily_can_write();
        let preview_id = state.preview_id;
        let autostash = form.autostash;

        let body = match preview {
            Some(preview) => {
                let current_branch = branch_label(preview.branch_ref(), preview.head_oid());
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(pill(
                                current_branch,
                                theme().accent_bg,
                                theme().accent_border,
                                theme().link,
                            ))
                            .child(div().text_color(rgb(theme().subtle)).child(tr!(REBASE_DIALOG_REBASE_ONTO)))
                            .child(pill(
                                preview.onto_display().to_owned(),
                                theme().success_bg,
                                theme().success_border,
                                theme().success,
                            )),
                    )
                    .child(review_detail(
                        tr!(REBASE_DIALOG_NEW_BASE),
                        short_oid(preview.onto_oid()).to_owned(),
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgb(theme().muted))
                                    .child(tr_format!(RebaseDialogCommitsReplay, count = preview.commits().len())),
                            )
                            .child(
                                div()
                                    .id("rebase-commit-preview")
                                    .max_h((viewport_height * 0.25).clamp(px(80.), px(190.)))
                                    .overflow_y_scroll()
                                    .rounded(px(5.))
                                    .bg(rgb(theme().panel))
                                    .border_1()
                                    .border_color(rgb(theme().border))
                                    .p(px(6.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.))
                                    .children(preview.commits().iter().map(|c| {
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(7.))
                                            .text_size(px(11.5))
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_color(rgb(theme().link))
                                                    .child(short_oid(&c.oid).to_owned()),
                                            )
                                            .child(elide(c.subject.clone()).flex_1())
                                    }))
                                    .when(preview.commits().is_empty(), |box_div| {
                                        box_div.child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(rgb(theme().subtle))
                                                .child(tr!(REBASE_DIALOG_CURRENT_BRANCH_WILL_FAST_FORWARD_NEW_BASE)),
                                        )
                                    }).keyboard_scroll(),
                            ),
                    )
                    .child(
                        div()
                            .id("rebase-autostash")
                            .role(Role::CheckBox)
                            .aria_label(tr!(REBASE_AUTOSTASH))
                            .aria_toggled(if autostash {
                                Toggled::True
                            } else {
                                Toggled::False
                            })
                            .tab_index(0)
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .rounded(px(4.))
                            .px(px(4.))
                            .py(px(3.))
                            .button_feedback()
                            .child(check_indicator(autostash))
                            .child(tr!(REBASE_DIALOG_AUTOSTASH_DESCRIPTION))
                            .on_click(cx.listener(|view, _, _, cx| {
                                if let Some(Overlay::Dialog(Dialog::Rebase(form))) =
                                    &mut view.overlay
                                {
                                    form.autostash = !form.autostash;
                                    cx.notify();
                                }
                            })),
                    )
            }
            None => div().text_color(rgb(theme().subtle)).child(
                if state.preparing {
                    tr!(REBASE_DIALOG_LOADING_REBASE_PREVIEW_ACTION)
                } else {
                    state
                        .error
                        .as_deref()
                        .unwrap_or(tr!(COMMON_PREVIEW_CHANGED_SELECT_BRANCH_AGAIN))
                }
                .to_owned(),
            ),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .min_h_0()
            .child(dialog_heading(tr!(REBASE_DIALOG_CONFIRM_BRANCH_REBASE)))
            .child(
                div()
                    .id("rebase-review-body")
                    .min_h_0()
                    .max_h(viewport_height - px(146.))
                    .scrollable_y()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(review_detail(
                        tr!(COMMON_REPOSITORY),
                        githalo::platform::display_path(&form.target.root)
                            .display()
                            .to_string(),
                    ))
                    .child(body),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-rebase", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        command_button(
                            "confirm-rebase",
                            tr!(REBASE_DIALOG_START_REBASE),
                            true,
                            ready,
                        )
                        .when(ready, |btn| {
                            btn.on_click(cx.listener(move |view, _, window, cx| {
                                view.dispatch_repo_op(
                                    RepoOpAction::ExecuteRebase {
                                        preview_id,
                                        autostash,
                                    },
                                    cx,
                                );
                                view.dismiss_overlay_after_submit(window, cx);
                            }))
                        }),
                    ),
            )
    }

    fn set_interactive_kind(
        &mut self,
        idx: usize,
        kind: InteractiveRowKind,
        cx: &mut Context<Self>,
    ) {
        if let Some(Overlay::Dialog(Dialog::InteractiveRebase(form))) = &mut self.overlay
            && let Some(r) = form.rows.get_mut(idx)
        {
            if r.kind == kind {
                return;
            }
            r.message_input = match kind {
                InteractiveRowKind::EditAuthor => {
                    let Some(RepoOpPreview::InteractiveRebase(p)) =
                        &self.workspace.repo_ops.preview
                    else {
                        return;
                    };
                    let Some(commit) = p.commits().iter().find(|c| c.oid == r.oid) else {
                        return;
                    };
                    Some(author_field(commit, cx))
                }
                InteractiveRowKind::Reword | InteractiveRowKind::Squash => Some(cx.new(|cx| {
                    TextField::new(
                        msg::REBASE_NEW_MESSAGE,
                        r.original_subject.clone(),
                        false,
                        cx,
                    )
                })),
                _ => None,
            };
            r.kind = kind;
            form.error = None;
            cx.notify();
        }
    }

    fn graph_choice(form: &InteractiveRebaseDialog, cx: &mut Context<Self>) -> Div {
        let Rewrite::Drag {
            source,
            destination,
        } = &form.intent
        else {
            return div();
        };
        let label = |oid: &str| {
            form.rows
                .iter()
                .find(|r| r.oid == oid)
                .map(|r| format!("{}  {}", short_oid(oid), r.original_subject))
                .unwrap_or_default()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(elide(format!(
                "{}  →  {}",
                label(source),
                label(destination)
            )))
            .child(tr!(TOOLS_DRAG_HINT))
            .child(
                div().flex().gap(px(8.)).children(
                    [(false, tr!(TOOLS_MOVE_COMMIT)), (true, tr!(TOOLS_COALESCE))]
                        .into_iter()
                        .map(|(combine, label)| {
                            command_button(
                                ("graph-rewrite", usize::from(combine)),
                                label,
                                false,
                                true,
                            )
                            .on_click(
                                cx.listener(move |v, _, _, cx| v.choose_graph_action(combine, cx)),
                            )
                        }),
                ),
            )
    }

    pub(super) fn interactive_rebase_dialog(
        &self,
        form: &InteractiveRebaseDialog,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &self.workspace.repo_ops;
        let current = self.active_worktree() == Some(&form.target);
        let ready = current
            && form.loaded_preview_id != 0
            && form.loaded_preview_id == state.preview_id
            && !form.rows.is_empty()
            && self.daily_can_write();
        let total = form.rows.len();
        let autostash = form.autostash;

        let pending = ready && matches!(form.intent, Rewrite::Drag { .. });
        let ready = ready && !pending;
        let body =
            if ready {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(theme().muted))
                            .child(tr!(REBASE_DIALOG_COMMITS_RUN_OLDEST_NEWEST_REORDER_THEM_OR)),
                    )
                    .child(
                        div().flex().gap(px(4.)).children(
                            [
                                (tr!(TOOLS_TOP), SquashMode::Top),
                                (tr!(TOOLS_NEIGHBORS), SquashMode::Neighbors),
                                (tr!(TOOLS_BOTTOM), SquashMode::Bottom),
                            ]
                            .into_iter()
                            .enumerate()
                            .map(|(i, (label, mode))| {
                                command_button(
                                    ("autosquash", i),
                                    label,
                                    false,
                                    form.rows.iter().all(|r| r.kind == InteractiveRowKind::Pick),
                                )
                                .on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        if let Some(Overlay::Dialog(Dialog::InteractiveRebase(
                                            form,
                                        ))) = &mut view.overlay
                                        {
                                            auto_squash(&mut form.rows, mode);
                                            cx.notify();
                                        }
                                    },
                                ))
                            }),
                        ),
                    )
                    .child(
                        div()
                            .id("interactive-rebase-rows")
                            .max_h((viewport_height * 0.48).clamp(px(160.), px(400.)))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .children(form.rows.iter().enumerate().map(|(idx, row)| {
                                let (bg, border, fg) = row.kind.colors();
                                let kinds = [
                                    InteractiveRowKind::Modify,
                                    InteractiveRowKind::Split,
                                    InteractiveRowKind::Pick,
                                    InteractiveRowKind::Reword,
                                    InteractiveRowKind::EditAuthor,
                                    InteractiveRowKind::Squash,
                                    InteractiveRowKind::Fixup,
                                    InteractiveRowKind::Drop,
                                ];
                                div()
                                    .p(px(7.))
                                    .rounded(px(6.))
                                    .bg(rgb(theme().panel))
                                    .border_1()
                                    .border_color(rgb(border))
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .min_w_0()
                                            .child(
                                                command_button(("ir-up", idx), "↑", false, idx > 0)
                                                    .h(px(22.))
                                                    .px(px(6.))
                                                    .when(idx > 0, |btn| {
                                                        btn.on_click(cx.listener(
                                                            move |view, _, _, cx| {
                                                                if let Some(Overlay::Dialog(
                                                                    Dialog::InteractiveRebase(form),
                                                                )) = &mut view.overlay
                                                                    && idx > 0
                                                                    && idx < form.rows.len()
                                                                {
                                                                    form.rows.swap(idx - 1, idx);
                                                                    cx.notify();
                                                                }
                                                            },
                                                        ))
                                                    }),
                                            )
                                            .child(
                                                command_button(
                                                    ("ir-down", idx),
                                                    "↓",
                                                    false,
                                                    idx + 1 < total,
                                                )
                                                .h(px(22.))
                                                .px(px(6.))
                                                .when(idx + 1 < total, |btn| {
                                                    btn.on_click(cx.listener(
                                                        move |view, _, _, cx| {
                                                            if let Some(Overlay::Dialog(
                                                                Dialog::InteractiveRebase(form),
                                                            )) = &mut view.overlay
                                                                && idx + 1 < form.rows.len()
                                                            {
                                                                form.rows.swap(idx, idx + 1);
                                                                cx.notify();
                                                            }
                                                        },
                                                    ))
                                                }),
                                            )
                                            .child(pill(row.kind.label(), bg, border, fg))
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_color(rgb(theme().link))
                                                    .text_size(px(11.5))
                                                    .child(short_oid(&row.oid).to_owned()),
                                            )
                                            .child(
                                                elide(row.original_subject.clone())
                                                    .flex_1()
                                                    .text_color(rgb(
                                                        if row.kind == InteractiveRowKind::Drop {
                                                            theme().subtle
                                                        } else {
                                                            theme().text
                                                        },
                                                    )),
                                            ),
                                    )
                                    .child(div().flex().flex_wrap().gap(px(4.)).children(
                                        kinds.into_iter().enumerate().map(|(k_idx, kind)| {
                                            let active = row.kind == kind;
                                            command_button(
                                                ("ir-kind", idx * 10 + k_idx),
                                                kind.label(),
                                                active,
                                                true,
                                            )
                                            .h(px(21.))
                                            .px(px(6.))
                                            .text_size(px(10.5))
                                            .on_click(
                                                cx.listener(move |view, _, _, cx| {
                                                    view.set_interactive_kind(idx, kind, cx)
                                                }),
                                            )
                                        }),
                                    ))
                                    .children(row.message_input.clone())
                            }))
                            .keyboard_scroll(),
                    )
                    .child(
                        div()
                            .id("interactive-rebase-autostash")
                            .role(Role::CheckBox)
                            .aria_label(tr!(REBASE_AUTOSTASH))
                            .aria_toggled(if autostash {
                                Toggled::True
                            } else {
                                Toggled::False
                            })
                            .tab_index(0)
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .rounded(px(4.))
                            .px(px(4.))
                            .py(px(3.))
                            .button_feedback()
                            .child(check_indicator(autostash))
                            .child(tr!(REBASE_DIALOG_AUTOSTASH_DESCRIPTION))
                            .on_click(cx.listener(|view, _, _, cx| {
                                if let Some(Overlay::Dialog(Dialog::InteractiveRebase(form))) =
                                    &mut view.overlay
                                {
                                    form.autostash = !form.autostash;
                                    cx.notify();
                                }
                            })),
                    )
            } else if pending {
                Self::graph_choice(form, cx)
            } else if form.error.is_some() {
                div()
            } else {
                div().text_color(rgb(theme().subtle)).child(
                    if state.preparing {
                        tr!(REBASE_DIALOG_LOADING_COMMITS_REWRITE_ACTION)
                    } else {
                        state
                            .error
                            .as_deref()
                            .unwrap_or(tr!(REBASE_DIALOG_FAILED_READ_INTERACTIVE_REBASE_RANGE))
                    }
                    .to_owned(),
                )
            };

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .min_h_0()
            .child(dialog_heading(tr!(REBASE_DIALOG_INTERACTIVE_REBASE)))
            .when(ready && matches!(&state.preview,Some(RepoOpPreview::InteractiveRebase(p)) if p.flattens_merges),|col|col.child(div().text_color(rgb(theme().error)).child(tr!(TOOLS_FLATTEN))))
            .child(body)
            .children(
                form.error
                    .clone()
                    .map(|err| div().text_color(rgb(theme().error)).child(err)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-interactive-rebase", tr!(COMMON_CANCEL), false)
                            .on_click(
                                cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                            ),
                    )
                    .child(
                        command_button(
                            "confirm-interactive-rebase",
                            tr!(REBASE_DIALOG_START_INTERACTIVE_REBASE),
                            true,
                            ready,
                        )
                        .when(ready, |btn| {
                            btn.on_click(cx.listener(|view, _, window, cx| {
                                view.submit_interactive_rebase(window, cx);
                            }))
                        }),
                    ),
            )
    }

    fn submit_interactive_rebase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_start_repo_op() {
            return;
        }
        let active_target = self.active_worktree().cloned();
        let Some(Overlay::Dialog(Dialog::InteractiveRebase(form))) = &mut self.overlay else {
            return;
        };
        if active_target.as_ref() != Some(&form.target)
            || form.rows.is_empty()
            || matches!(form.intent, Rewrite::Drag { .. })
            || form.loaded_preview_id != self.workspace.repo_ops.preview_id
        {
            return;
        }
        let mut first_kept: Option<InteractiveRowKind> = None;
        for row in &form.rows {
            if row.kind != InteractiveRowKind::Drop && first_kept.is_none() {
                first_kept = Some(row.kind);
            }
            if row.kind == InteractiveRowKind::EditAuthor
                && !row
                    .message_input
                    .as_ref()
                    .is_some_and(|f| githalo::rebase_ops::parse_author(f.read(cx).text()).is_ok())
            {
                form.error = Some(tr!(TOOLS_AUTHOR_INVALID).into());
                cx.notify();
                return;
            }
            if row.kind == InteractiveRowKind::Squash
                && row
                    .message_input
                    .as_ref()
                    .is_some_and(|f| f.read(cx).text().trim().is_empty())
            {
                form.error = Some(tr!(TOOLS_JOINED_MESSAGE).into());
                cx.notify();
                return;
            }
            if row.kind == InteractiveRowKind::Reword {
                let msg = row
                    .message_input
                    .as_ref()
                    .map(|f| f.read(cx).text().trim().to_owned())
                    .unwrap_or_else(|| row.original_subject.trim().to_owned());
                if msg.is_empty() {
                    form.error =
                        Some(tr!(REBASE_DIALOG_REWORD_COMMIT_MESSAGE_CANNOT_BE_EMPTY).into());
                    cx.notify();
                    return;
                }
            }
        }
        match first_kept {
            None => {
                form.error =
                    Some(tr!(REBASE_DIALOG_CANNOT_DROP_ALL_COMMITS_KEEP_LEAST_ONE_COMMIT).into());
                cx.notify();
                return;
            }
            Some(InteractiveRowKind::Squash | InteractiveRowKind::Fixup) => {
                form.error =
                    Some(tr!(REBASE_DIALOG_FIRST_KEPT_COMMIT_CANNOT_BE_SQUASH_OR_FIXUP).into());
                cx.notify();
                return;
            }
            _ => {}
        }
        form.error = None;
        let preview_id = form.loaded_preview_id;
        let autostash = form.autostash;
        let items: Vec<RebaseTodoItem> = form
            .rows
            .iter()
            .map(|row| {
                let action = match row.kind {
                    InteractiveRowKind::Modify => RebaseTodoAction::Modify,
                    InteractiveRowKind::Split => RebaseTodoAction::Split,
                    InteractiveRowKind::Pick => RebaseTodoAction::Pick,
                    InteractiveRowKind::EditAuthor => RebaseTodoAction::EditAuthor(
                        row.message_input
                            .as_ref()
                            .unwrap()
                            .read(cx)
                            .text()
                            .to_owned(),
                    ),
                    InteractiveRowKind::Reword => {
                        let msg = row
                            .message_input
                            .as_ref()
                            .map(|f| f.read(cx).text().trim().to_owned())
                            .unwrap_or_else(|| row.original_subject.clone());
                        RebaseTodoAction::Reword(msg)
                    }
                    InteractiveRowKind::Squash => {
                        let msg = row
                            .message_input
                            .as_ref()
                            .map(|f| f.read(cx).text().trim().to_owned())
                            .filter(|s| !s.is_empty());
                        RebaseTodoAction::Squash(msg)
                    }
                    InteractiveRowKind::Fixup => RebaseTodoAction::Fixup,
                    InteractiveRowKind::Drop => RebaseTodoAction::Drop,
                };
                RebaseTodoItem {
                    oid: row.oid.clone(),
                    action,
                }
            })
            .collect();
        self.dispatch_repo_op(
            RepoOpAction::ExecuteInteractiveRebase {
                preview_id,
                items,
                autostash,
            },
            cx,
        );
        self.dismiss_overlay_after_submit(window, cx);
    }

    pub(super) fn abort_rebase_dialog(
        &self,
        status: &Arc<RebaseStatus>,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = self.daily_can_write() && self.active_worktree() == Some(status.worktree());
        let status = status.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(COMMON_ABORT_REBASE)))
            .child(review_detail(
                tr!(COMMON_REPOSITORY),
                githalo::platform::display_path(&status.worktree().root)
                    .display()
                    .to_string(),
            ))
            .child(review_detail(
                tr!(REBASE_DIALOG_ORIGINAL_BRANCH),
                status.head_name().to_owned(),
            ))
            .child(div().text_color(rgb(theme().muted)).child(tr!(
                REBASE_DIALOG_ABORTING_DISCARDS_REBASE_PROGRESS_RESTORES_BRANCH_ITS
            )))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-abort-rebase", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        danger_button("confirm-abort-rebase", tr!(COMMON_ABORT_REBASE), enabled)
                            .when(enabled, |btn| {
                                btn.on_click(cx.listener(move |view, _, window, cx| {
                                    view.close_overlay(window, cx);
                                    view.dispatch_repo_op(
                                        RepoOpAction::AbortRebase {
                                            status: status.clone(),
                                        },
                                        cx,
                                    );
                                }))
                            }),
                    ),
            )
    }
}

fn short_oid(oid: &str) -> &str {
    oid.get(..8).unwrap_or(oid)
}

#[derive(Clone, Copy, PartialEq)]
enum SquashMode {
    Top,
    Neighbors,
    Bottom,
}

fn auto_fixup(rows: &mut [InteractiveRow]) {
    let mut previous = None;
    for row in rows {
        if previous.is_some() && row.original_subject.strip_prefix("fixup! ") == previous {
            row.kind = InteractiveRowKind::Fixup;
        } else {
            previous = Some(row.original_subject.as_str());
        }
    }
}
fn auto_squash(rows: &mut Vec<InteractiveRow>, mode: SquashMode) {
    if rows.iter().any(|r| r.kind != InteractiveRowKind::Pick) {
        return;
    }
    let mut groups = Vec::<Vec<InteractiveRow>>::new();
    let mut positions = std::collections::HashMap::<String, usize>::new();
    if mode == SquashMode::Bottom {
        rows.reverse();
    }
    for row in rows.drain(..) {
        let key = row
            .original_subject
            .strip_prefix("fixup! ")
            .unwrap_or(&row.original_subject);
        let index = positions
            .get(key)
            .copied()
            .filter(|i| mode != SquashMode::Neighbors || *i + 1 == groups.len());
        if let Some(i) = index {
            groups[i].push(row);
        } else {
            positions.insert(key.to_owned(), groups.len());
            groups.push(vec![row]);
        }
    }
    if mode == SquashMode::Bottom {
        groups.reverse();
    }
    for mut group in groups {
        if mode == SquashMode::Bottom {
            group.reverse();
        }
        for (i, mut row) in group.into_iter().enumerate() {
            if i > 0 {
                row.kind = InteractiveRowKind::Fixup;
            }
            rows.push(row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_move_and_coalesce_respect_direction_and_reject_missing_commits() {
        for (src, dst, combine, expected, index) in [
            ("a", "c", false, "bcad", Some(2)),
            ("d", "b", false, "adbc", Some(1)),
            ("a", "c", true, "bcad", Some(2)),
            ("d", "b", true, "abdc", Some(2)),
            ("a", "b", true, "bacd", Some(1)),
            ("b", "a", true, "abcd", Some(1)),
            ("b", "b", true, "abcd", None),
            ("b", "z", false, "abcd", None),
            ("z", "c", true, "abcd", None),
        ] {
            let mut rows: Vec<_> = ["a", "b", "c", "d"]
                .into_iter()
                .map(|s| InteractiveRow {
                    oid: s.into(),
                    original_subject: s.into(),
                    kind: InteractiveRowKind::Pick,
                    message_input: None,
                })
                .collect();
            assert_eq!(reorder(&mut rows, src, dst, combine), index);
            assert_eq!(
                rows.iter().map(|r| r.oid.as_str()).collect::<String>(),
                expected
            );
        }
    }
    #[test]
    fn enabled_fixups_only_attach_to_matching_neighbors() {
        let mut rows = [
            "topic",
            "topic",
            "fixup! topic",
            "fixup! topic",
            "other",
            "fixup! topic",
        ]
        .into_iter()
        .map(|s| InteractiveRow {
            oid: String::new(),
            original_subject: s.into(),
            kind: InteractiveRowKind::Pick,
            message_input: None,
        })
        .collect::<Vec<_>>();
        auto_fixup(&mut rows);
        assert_eq!(
            rows.iter()
                .map(|r| r.kind == InteractiveRowKind::Fixup)
                .collect::<Vec<_>>(),
            [false, false, true, true, false, false]
        );
    }
    #[test]
    fn auto_squash_preserves_order_and_explicit_edits() {
        for (mode, order, fixups) in [
            (SquashMode::Top, "02134", vec![1, 4]),
            (SquashMode::Bottom, "10234", vec![2, 4]),
            (SquashMode::Neighbors, "01234", vec![4]),
        ] {
            let mut rows = ["first", "other", "fixup! first", "last", "last"]
                .into_iter()
                .enumerate()
                .map(|(i, s)| InteractiveRow {
                    oid: i.to_string(),
                    original_subject: s.into(),
                    kind: InteractiveRowKind::Pick,
                    message_input: None,
                })
                .collect();
            auto_squash(&mut rows, mode);
            assert_eq!(
                rows.iter().map(|r| r.oid.as_str()).collect::<String>(),
                order
            );
            assert_eq!(
                rows.iter()
                    .enumerate()
                    .filter_map(|(i, r)| (r.kind == InteractiveRowKind::Fixup).then_some(i))
                    .collect::<Vec<_>>(),
                fixups
            );
            rows[0].kind = InteractiveRowKind::Modify;
            auto_squash(&mut rows, SquashMode::Bottom);
            assert!(rows[0].kind == InteractiveRowKind::Modify);
        }
    }
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "Starts two isolated GPUI processes on the Windows desktop"]
fn native_split_restart_and_abort() {
    use crate::ui::daily::tests::{init_test_repo, run_test_git};
    use githalo::workspace::Action;
    use std::{
        process::Command,
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };
    const TEST_REPO: &str = "GITHALO_SPLIT_TEST_REPO";
    let Some(path) = std::env::var_os(TEST_REPO) else {
        let (_repo, target) = init_test_repo();
        let profile = tempfile::tempdir().unwrap();
        let root = &target.root;
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(root)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success());
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        run_test_git(root, &["commit", "--allow-empty", "-m", "base"]);
        std::fs::write(root.join("added"), "original").unwrap();
        run_test_git(root, &["add", "added"]);
        run_test_git(root, &["commit", "-m", "pair"]);
        let oid = git(&["rev-parse", "HEAD"]);
        for phase in ["start", "resume"] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "native_split_restart_and_abort",
                    "--ignored",
                    "--test-threads=1",
                    "--nocapture",
                ])
                .env(TEST_REPO, root)
                .env("GITHALO_SPLIT_TEST_PHASE", phase)
                .env("GITHALO_SPLIT_TEST_OID", &oid)
                .env("GITHALO_DB", profile.path().join("split.sqlite3"))
                .env("GIT_CONFIG_GLOBAL", profile.path().join("global"))
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{phase} {output:?}"
            );
            if phase == "start" {
                assert!(
                    githalo::rebase_ops::read_state(&target)
                        .unwrap()
                        .unwrap()
                        .incomplete()
                );
            }
        }
        assert!(githalo::rebase_ops::read_state(&target).unwrap().is_none());
        assert_eq!(git(&["rev-parse", "HEAD"]), oid);
        assert_eq!(git(&["branch", "--show-current"]), "main");
        assert_eq!(std::fs::read(root.join("added")).unwrap(), b"original");
        assert!(git(&["status", "--porcelain"]).is_empty());
        return;
    };
    let root = std::path::PathBuf::from(path);
    let start = std::env::var("GITHALO_SPLIT_TEST_PHASE").unwrap() == "start";
    let oid = std::env::var("GITHALO_SPLIT_TEST_OID").unwrap();
    let done = Arc::new(AtomicUsize::new(if start { 0 } else { 4 }));
    let phase = done.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            crate::ui::bind_keys(cx);
            let opened = cx.open_window(
                crate::ui::detached::options("GitHalo · Split".into(), None, cx),
                |w, cx| cx.new(|cx| DesktopView::new(w, Default::default(), None, cx)),
            );
            let bg = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                for _ in 0..300 {
                    bg.timer(Duration::from_millis(100)).await;
                    handle
                        .update(cx, |v, w, cx| {
                            let active = v.active_worktree().is_some_and(|t| t.root == root);
                            match phase.load(Ordering::Relaxed) {
                                0 if v.workspace.ready => v.dispatch(
                                    Action::AddRepo {
                                        path: root.clone(),
                                        group: None,
                                    },
                                    cx,
                                ),
                                1 if active
                                    && v.daily_can_write()
                                    && v.active_branch_snapshot().is_some() =>
                                {
                                    v.open_interactive_rebase_dialog(oid.clone(), w, cx)
                                }
                                2 => {
                                    let Some(Overlay::Dialog(Dialog::InteractiveRebase(f))) =
                                        &mut v.overlay
                                    else {
                                        return;
                                    };
                                    if f.rows.is_empty() {
                                        return;
                                    }
                                    assert_eq!(f.rows[0].oid, oid);
                                    f.rows[0].kind = InteractiveRowKind::Split;
                                    v.submit_interactive_rebase(w, cx);
                                }
                                3 if v.active_rebase().is_some_and(|s| s.incomplete()) => {
                                    w.remove_window()
                                }
                                4 if active && !v.workspace.repo_ops.loading => {
                                    let Some(status) = v.active_rebase().cloned() else {
                                        return;
                                    };
                                    assert!(status.splitting() && status.incomplete());
                                    assert_eq!(status.stopped_oid(), Some(oid.as_str()));
                                    v.dispatch_repo_op(RepoOpAction::AbortRebase { status }, cx);
                                }
                                5 if active
                                    && v.active_rebase().is_none()
                                    && v.daily_can_write() =>
                                {
                                    w.remove_window()
                                }
                                _ => return,
                            }
                            phase.fetch_add(1, Ordering::Relaxed);
                        })
                        .unwrap();
                    if phase.load(Ordering::Relaxed) == if start { 4 } else { 6 } {
                        break;
                    }
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert_eq!(done.load(Ordering::Relaxed), if start { 4 } else { 6 });
}

#[cfg(all(test, windows))]
mod native_test;

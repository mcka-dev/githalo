use super::*;
use crate::ui::list_keys::RowKeys;
use githalo::branch_ops::lfs::{self, Operation, Options, Preview};
use std::{path::Path, sync::Arc};

pub(super) struct Status {
    target: WorktreeTarget,
    started: Instant,
    enabled: bool,
}

pub(super) struct Form {
    files_scroll: gpui::UniformListScrollHandle,
    operation: Operation,
    target: WorktreeTarget,
    preview: Option<Result<Arc<Preview>, String>>,
    pattern: Entity<TextField>,
    _subscription: gpui::Subscription,
    use_pattern: bool,
    lockable: bool,
    verify: bool,
    checking_lock: bool,
    lock_status: Option<Result<String, String>>,
}

impl Form {
    fn info(&self) -> &'static str {
        match self.operation {
            Operation::Install => tr!(LFS_INSTALL_INFO),
            Operation::Track => tr!(LFS_TRACK_INFO),
            Operation::Lock => tr!(LFS_LOCK_INFO),
            Operation::Unlock => tr!(LFS_UNLOCK_INFO),
            Operation::Prune => tr!(LFS_PRUNE_INFO),
        }
    }

    fn options(&self, cx: &App) -> Options {
        match self.operation {
            Operation::Install => Options::Install,
            Operation::Track => Options::Track {
                pattern: self
                    .use_pattern
                    .then(|| self.pattern.read(cx).text().trim().to_owned()),
                lockable: self.lockable,
            },
            Operation::Lock => Options::Lock,
            Operation::Unlock => Options::Unlock,
            Operation::Prune => Options::Prune {
                verify: self.verify,
            },
        }
    }
}

impl DesktopView {
    // Only menus that expose LFS need a probe. Never spawn Git from a render pass.
    pub(super) fn probe_lfs(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.active_worktree().filter(|_| self.active_git_ready()) else {
            return;
        };
        if self
            .lfs_status
            .as_ref()
            .is_some_and(|s| &s.target == target && s.started.elapsed() < Duration::from_secs(15))
        {
            return;
        }
        let target = target.clone();
        let started = Instant::now();
        self.lfs_status = Some(Status {
            target: target.clone(),
            started,
            enabled: false,
        });
        let task = cx.background_spawn(async move { lfs::available(&target.root) });
        cx.spawn(async move |view, cx| {
            let enabled = task.await;
            let _ = view.update(cx, |v, cx| {
                let Some(status) = v.lfs_status.as_mut().filter(|s| s.started == started) else {
                    return;
                };
                status.enabled = enabled;
                if v.popup_menu_visible
                    && let Some(handle) = v.popup_menu
                {
                    let _ = handle.update(cx, |_, _, cx| cx.notify());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn lfs_configured(&self) -> bool {
        self.lfs_status
            .as_ref()
            .filter(|s| Some(&s.target) == self.active_worktree())
            .is_none_or(|s| s.enabled)
    }

    fn lfs_selection(&self) -> Option<&Path> {
        if self.workspace.panel == Panel::ProjectFiles {
            return self.workspace.active_project_file.as_deref();
        }
        let daily = &self.workspace.daily;
        if !self.files_ready() || self.selection_cleared(daily.changes.as_ref()?) {
            return None;
        }
        daily.selection.as_ref().map(|(_, p)| p.as_path())
    }

    pub(super) fn lfs_enabled(&self, op: Operation) -> bool {
        self.daily_can_write()
            && (op == Operation::Install || self.lfs_configured())
            && (!matches!(op, Operation::Lock | Operation::Unlock)
                || self.lfs_selection().is_some())
    }

    pub(super) fn append_lfs_items(
        &self,
        items: &mut Vec<AnyElement>,
        path: Option<&Path>,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.active_worktree() else {
            return;
        };
        items.push(overlay::menu_rule());
        for (id, op) in [
            ("lfs-track", Operation::Track),
            ("lfs-lock", Operation::Lock),
            ("lfs-unlock", Operation::Unlock),
        ] {
            let target = target.clone();
            let path = path.map(Path::to_owned);
            items.push(self.git_menu_item(
                id,
                format!("LFS · {}…", op.label()),
                "",
                |v| v.daily_can_write() && v.lfs_configured(),
                cx,
                move |v, _, w, cx| {
                    v.close_overlay(w, cx);
                    if v.active_worktree() == Some(&target) {
                        v.open_lfs(op, path.as_deref(), w, cx);
                    }
                },
            ));
        }
    }

    pub(super) fn open_lfs(
        &mut self,
        operation: Operation,
        path: Option<&Path>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let paths = if !operation.uses_files() {
            Vec::new()
        } else if let Some(path) = path {
            vec![path.to_owned()]
        } else if self.files_ready()
            && let Some(group) = self.working_group()
        {
            group.paths()
        } else {
            self.lfs_selection()
                .map(Path::to_owned)
                .into_iter()
                .collect()
        };
        let use_pattern = paths.is_empty() && operation == Operation::Track;
        let suggested = paths
            .first()
            .and_then(|path| path.extension())
            .and_then(|ext| ext.to_str())
            .filter(|ext| !ext.is_empty())
            .map(|ext| format!("*.{ext}"))
            .unwrap_or_default();
        let pattern = cx.new(|cx| TextField::new(msg::LFS_PATTERN, suggested, false, cx));
        let subscription = cx.observe(&pattern, |_, _, cx| cx.notify());
        self.open_confirmation(
            Dialog::Lfs(Box::new(Form {
                files_scroll: gpui::UniformListScrollHandle::new(),
                operation,
                target: target.clone(),
                preview: None,
                pattern: pattern.clone(),
                _subscription: subscription,
                use_pattern,
                lockable: false,
                verify: true,
                checking_lock: false,
                lock_status: None,
            })),
            w,
            cx,
        );
        if use_pattern {
            pattern.focus_handle(cx).focus(w, cx);
        }
        let task =
            cx.background_spawn(
                async move { Preview::read(&target, operation, paths).map(Arc::new) },
            );
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                if let Some(Overlay::Dialog(Dialog::Lfs(form))) = &mut v.overlay
                    && form.pattern == pattern
                {
                    form.preview = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn check_lfs_lock(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::Lfs(form))) = &mut self.overlay else {
            return;
        };
        let Some(Ok(preview)) = &form.preview else {
            return;
        };
        if form.checking_lock {
            return;
        }
        form.checking_lock = true;
        form.lock_status = None;
        cx.notify();
        let preview = preview.clone();
        let task = cx.background_spawn(async move {
            let result = preview.lock_status();
            (preview, result)
        });
        cx.spawn(async move |view, cx| {
            let (preview, result) = task.await;
            let _ = view.update(cx, |v, cx| {
                if let Some(Overlay::Dialog(Dialog::Lfs(form))) = &mut v.overlay
                    && let Some(Ok(current)) = &form.preview
                    && Arc::ptr_eq(&preview, current)
                {
                    form.checking_lock = false;
                    form.lock_status = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn lfs_blocked(&self, form: &Form, preview: &Preview, cx: &App) -> Option<&'static str> {
        if form.checking_lock {
            return Some(tr!(COMMON_LOADING_ACTION));
        }
        if self.active_worktree() != Some(&form.target) {
            return Some(tr!(COMMON_TARGET_CHANGED_SELECT_AGAIN_CURRENT_WORKTREE));
        }
        if form.operation == Operation::Track {
            if self
                .file_viewer_ui
                .is_dirty(Path::new(".gitattributes"), cx)
            {
                return Some(tr!(LFS_ATTRIBUTES_DIRTY));
            }
            if form.use_pattern && !lfs::valid_pattern(form.pattern.read(cx).text().trim()) {
                return Some(tr!(LFS_INVALID_PATTERN));
            }
        }
        if form.operation == Operation::Unlock
            && preview
                .paths
                .iter()
                .any(|p| self.file_viewer_ui.is_dirty(p, cx))
        {
            return Some(tr!(LFS_SAVE_FIRST));
        }
        None
    }

    fn submit_lfs(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::Lfs(form))) = &self.overlay else {
            return;
        };
        let Some(Ok(preview)) = &form.preview else {
            return;
        };
        if !self.daily_can_write() || self.lfs_blocked(form, preview, cx).is_some() {
            return;
        }
        let action = DailyAction::Lfs {
            preview: preview.clone(),
            options: form.options(cx),
        };
        self.lfs_status = None;
        self.close_overlay(w, cx);
        self.dispatch_daily(action, cx);
    }

    pub(super) fn lfs_dialog(&self, form: &Form, height: Pixels, cx: &mut Context<Self>) -> Div {
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .min_w_0()
            .child(
                elide(githalo::platform::path_text(&form.target.root))
                    .text_color(rgb(theme().muted)),
            )
            .child(form.info());
        let mut enabled = false;
        match &form.preview {
            None => body = body.child(tr!(COMMON_LOADING_ACTION)),
            Some(Err(error)) => {
                body = body.child(div().text_color(rgb(theme().error)).child(error.clone()))
            }
            Some(Ok(preview)) => {
                if !preview.detail.is_empty() {
                    body = body.child(
                        div()
                            .text_color(rgb(theme().muted))
                            .child(preview.detail.clone()),
                    );
                }
                if !preview.paths.is_empty() {
                    let files = Arc::clone(preview);
                    let count = files.paths.len();
                    if count > 1 {
                        body = body.child(tr_format!(LfsTotal, count));
                    }
                    body = body.child(
                        gpui::uniform_list("lfs-paths", count, move |range, _, _| {
                            range
                                .map(|index| {
                                    let name = files.paths[index].display().to_string();
                                    elide(name.clone())
                                        .id(("lfs-path", index))
                                        .h(rems(1.5))
                                        .tooltip(tooltip(name))
                                })
                                .collect()
                        })
                        .track_scroll(&form.files_scroll)
                        .scroll_keys(&form.files_scroll)
                        .h(rems(1.5 * count.min(6) as f32))
                        .flex_shrink_0()
                        .w_full(),
                    );
                }
                if form.operation == Operation::Track {
                    if !preview.paths.is_empty() {
                        body = body.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(8.))
                                .child(
                                    text_button("lfs-exact", tr!(LFS_EXACT), !form.use_pattern)
                                        .on_click(cx.listener(|v, _, _, cx| {
                                            if let Some(Overlay::Dialog(Dialog::Lfs(form))) =
                                                &mut v.overlay
                                            {
                                                form.use_pattern = false;
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child(
                                    text_button(
                                        "lfs-pattern",
                                        tr!(LFS_USE_PATTERN),
                                        form.use_pattern,
                                    )
                                    .on_click(cx.listener(
                                        |v, _, w, cx| {
                                            if let Some(Overlay::Dialog(Dialog::Lfs(form))) =
                                                &mut v.overlay
                                            {
                                                form.use_pattern = true;
                                                form.pattern.focus_handle(cx).focus(w, cx);
                                                cx.notify();
                                            }
                                        },
                                    )),
                                ),
                        );
                    }
                    if form.use_pattern {
                        body = body.child(form.pattern.clone());
                    }
                    body = body.child(option(
                        "lfs-lockable",
                        tr!(LFS_LOCKABLE),
                        form.lockable,
                        cx,
                        |f| f.lockable = !f.lockable,
                    ));
                } else if matches!(form.operation, Operation::Lock | Operation::Unlock)
                    && preview.paths.len() == 1
                {
                    body = body.child(
                        command_button(
                            "lfs-check-lock",
                            tr!(LFS_CHECK_LOCK),
                            false,
                            !form.checking_lock,
                        )
                        .when(!form.checking_lock, |button| {
                            button.on_click(cx.listener(|v, _, _, cx| v.check_lfs_lock(cx)))
                        }),
                    );
                    if let Some(status) = &form.lock_status {
                        body = body.child(match status {
                            Ok(info) => div().child(info.clone()),
                            Err(reason) => {
                                div().text_color(rgb(theme().error)).child(reason.clone())
                            }
                        });
                    }
                } else if form.operation == Operation::Prune {
                    body = body.child(option(
                        "lfs-verify",
                        tr!(LFS_VERIFY),
                        form.verify,
                        cx,
                        |f| f.verify = !f.verify,
                    ));
                }
                if let Some(why) = self.lfs_blocked(form, preview, cx) {
                    body = body.child(div().text_color(rgb(theme().warning)).child(why));
                } else {
                    enabled = self.daily_can_write();
                }
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(dialog_heading(format!(
                "{} · {}",
                tr!(LFS_TITLE),
                form.operation.label()
            )))
            .child(
                div()
                    .id("lfs-body")
                    .max_h((height - px(180.)).max(px(100.)))
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(self.review_buttons(
                "confirm-lfs",
                form.operation.label(),
                enabled,
                Self::submit_lfs,
                cx,
            ))
    }
}

fn option(
    id: &'static str,
    label: &'static str,
    on: bool,
    cx: &mut Context<DesktopView>,
    toggle: fn(&mut Form),
) -> impl IntoElement {
    div()
        .id(id)
        .role(Role::CheckBox)
        .aria_label(label)
        .aria_toggled(if on {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        })
        .tab_index(0)
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(8.))
        .py(px(4.))
        .child(admin::checkbox_mark(on))
        .child(div().flex_1().min_w_0().child(label))
        .on_click(cx.listener(move |view, _, _, cx| {
            if let Some(Overlay::Dialog(Dialog::Lfs(form))) = &mut view.overlay {
                toggle(form);
                cx.notify();
            }
        }))
}

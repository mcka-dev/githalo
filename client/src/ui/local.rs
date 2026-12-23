use super::commands::Command;
use super::*;
use crate::ui::list_keys::RowKeys;
use crate::ui::list_keys::ScrollKeys;
use githalo::inspection::Verdict;
use githalo::{
    branch_ops::{
        BranchSnapshot,
        flow::{Flow, Step},
    },
    inspection::{self, Revision},
    staging::ChangesSnapshot,
};
use std::{path::Path, sync::Arc};

pub(super) struct LocalForm {
    files_scroll: gpui::UniformListScrollHandle,
    trace_cursor: Option<usize>,
    trace_scroll: gpui::ScrollHandle,
    pub command: Command,
    target: WorktreeTarget,
    input: Entity<TextField>,
    _subscription: gpui::Subscription,
    include_extra: bool,
    kind: Kind,
    pending: bool,
    error: Option<String>,
}

enum Kind {
    Files(Arc<ChangesSnapshot>, Vec<PathBuf>, usize),
    Trace {
        oid: String,
        path: PathBuf,
        results: Option<Vec<Revision>>,
    },
    Review(Arc<BranchSnapshot>, String, String, Verdict),
    Flow(Arc<BranchSnapshot>, Option<Flow>, Step),
}

impl DesktopView {
    fn open_trace_row(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::Local(form))) = &self.overlay else {
            return;
        };
        let Kind::Trace {
            path,
            results: Some(results),
            ..
        } = &form.kind
        else {
            return;
        };
        if self.active_worktree() == Some(&form.target)
            && let Some(row) = results.get(i)
        {
            let oid = row.oid.clone();
            self.open_blame_commit(
                form.target.clone(),
                &oid,
                oid.get(..8).unwrap_or(&oid),
                path.clone(),
                false,
                window,
                cx,
            );
        }
    }

    pub(super) fn local_snapshot(&self) -> Option<&Arc<ChangesSnapshot>> {
        let d = &self.workspace.daily;
        d.changes.as_ref().filter(|s| {
            !d.changes_loading
                && !d.awaiting_validation()
                && Some(&s.worktree) == self.active_worktree()
        })
    }

    pub(super) fn local_head(&self) -> Option<String> {
        self.active_branch_snapshot()?.head_oid().map(str::to_owned)
    }

    pub(super) fn review_target(&self) -> Option<(Arc<BranchSnapshot>, String)> {
        let snapshot = self.active_branch_snapshot()?;
        let oid = if self.workspace.panel == Panel::Repositories {
            if self.workspace.selected_commits.len() > 1 {
                return None;
            }
            self.workspace.selected_commit.clone()?
        } else {
            snapshot.head_oid()?.to_owned()
        };
        Some((snapshot, oid))
    }

    pub(super) fn project_command_available(&self, command: Command, path: &Path) -> bool {
        use project_files::FileGitStatus;
        let (status, ignored) = self.workspace.project_file_decoration(path);
        if !self.active_git_ready()
            || ignored
            || matches!(
                status,
                Some(FileGitStatus::Conflicted | FileGitStatus::Untracked)
            )
        {
            return false;
        }
        if command == Command::Investigate {
            status != Some(FileGitStatus::Added) && self.local_head().is_some()
        } else {
            self.daily_can_write() && self.local_snapshot().is_some()
        }
    }

    pub(super) fn append_local_file_items(
        &self,
        items: &mut Vec<AnyElement>,
        repo: &WorktreeTarget,
        target: &super::file_viewer::ProjectEntryMenuTarget,
        cx: &mut Context<Self>,
    ) {
        use super::file_viewer::ProjectEntryMenuTarget as Target;
        use Command::*;
        let (paths, batch) = match target {
            Target::File(path) | Target::SearchFile { path, .. } => {
                (std::rc::Rc::<[PathBuf]>::from([path.clone()]), None)
            }
            Target::Multiple(batch) if batch.can_index(self) => (batch.paths.clone(), Some(batch)),
            _ => return,
        };
        for (id, command) in [
            ("pf-trace", Investigate),
            ("pf-exec", SetExec),
            ("pf-no-exec", UnsetExec),
            ("pf-assume", Assume),
            ("pf-skip", Skip),
            ("pf-remove-index", Remove),
        ] {
            let repo = repo.clone();
            if batch.is_some() && command == Investigate {
                continue;
            }
            let paths = paths.clone();
            let expected = paths.clone();
            let batch = batch.cloned();
            items.push(self.git_menu_item(
                id,
                command.label(),
                "",
                move |v| {
                    if let Some(batch) = &batch {
                        batch.can_index(v)
                    } else {
                        v.project_command_available(command, &expected[0])
                    }
                },
                cx,
                move |v, _, w, cx| {
                    v.close_overlay(w, cx);
                    if v.active_worktree() != Some(&repo) {
                        return;
                    }
                    if command == Investigate {
                        if let Some(oid) = v.local_head() {
                            v.open_investigate(oid, paths[0].clone(), w, cx);
                        }
                    } else {
                        v.open_local_files(command, paths.to_vec(), w, cx);
                    }
                },
            ));
        }
    }

    fn show_local(&mut self, command: Command, kind: Kind, w: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let input = cx.new(|cx| match command {
            Command::Investigate => TextField::new(msg::LOCAL_TRACE_INPUT, "1".into(), true, cx),
            Command::Review => TextField::multiline(msg::LOCAL_REVIEW_INPUT, cx),
            Command::Flow => TextField::new(msg::LOCAL_FLOW_NAME, String::new(), false, cx),
            _ => TextField::new(msg::LOCAL_STASH_MESSAGE, String::new(), false, cx),
        });
        let subscription = cx.observe(&input, |_, _, cx| cx.notify());
        self.open_confirmation(
            Dialog::Local(LocalForm {
                files_scroll: gpui::UniformListScrollHandle::new(),
                trace_cursor: None,
                trace_scroll: gpui::ScrollHandle::new(),
                command,
                target,
                input: input.clone(),
                _subscription: subscription,
                include_extra: command == Command::StashSelection,
                kind,
                pending: false,
                error: None,
            }),
            w,
            cx,
        );
        if matches!(
            command,
            Command::Investigate | Command::Review | Command::StashSelection
        ) {
            input.focus_handle(cx).focus(w, cx);
        }
    }

    pub(super) fn open_local_files(
        &mut self,
        command: Command,
        paths: Vec<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(snapshot) = self
            .local_snapshot()
            .cloned()
            .filter(|_| self.daily_can_write() && !paths.is_empty())
        {
            let other = if command == Command::StashSelection {
                let selected: BTreeSet<_> = paths.iter().collect();
                snapshot
                    .staged
                    .iter()
                    .filter(|f| !selected.contains(&f.path))
                    .count()
            } else if command == Command::Delete {
                paths
                    .iter()
                    .filter(|p| snapshot.is_untracked_directory(p))
                    .count()
            } else {
                0
            };
            self.show_local(command, Kind::Files(snapshot, paths, other), w, cx);
        }
    }

    pub(super) fn open_investigate(
        &mut self,
        oid: String,
        path: PathBuf,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_local(
            Command::Investigate,
            Kind::Trace {
                oid,
                path,
                results: None,
            },
            w,
            cx,
        );
    }

    pub(super) fn open_review(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some((snapshot, oid)) = self.review_target() else {
            return;
        };
        self.show_local(
            Command::Review,
            Kind::Review(
                snapshot.clone(),
                oid.clone(),
                String::new(),
                Verdict::RequestReview,
            ),
            w,
            cx,
        );
        self.load_local(
            move || inspection::review(&snapshot, &oid),
            |kind, data| {
                if let Kind::Review(_, _, text, _) = kind {
                    *text = data;
                }
            },
            cx,
        );
    }

    pub(super) fn open_flow(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.active_branch_snapshot() else {
            return;
        };
        self.show_local(
            Command::Flow,
            Kind::Flow(snapshot.clone(), None, Step::Start(0)),
            w,
            cx,
        );
        self.load_local(
            move || Flow::read(&snapshot),
            |kind, data| {
                if let Kind::Flow(snapshot, flow, step) = kind {
                    if !snapshot
                        .branches()
                        .iter()
                        .any(|b| b.name == std::ffi::OsStr::new(&data.development))
                    {
                        *step = Step::Initialize;
                    }
                    *flow = Some(data);
                }
            },
            cx,
        );
    }

    fn load_local<T: Send + 'static>(
        &mut self,
        read: impl FnOnce() -> Result<T, String> + Send + 'static,
        apply: fn(&mut Kind, T),
        cx: &mut Context<Self>,
    ) {
        let Some(Overlay::Dialog(Dialog::Local(form))) = &mut self.overlay else {
            return;
        };
        let token = form.input.clone();
        form.pending = true;
        form.error = None;
        let task = cx.background_spawn(async move { read() });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                if let Some(Overlay::Dialog(Dialog::Local(form))) = &mut v.overlay
                    && form.input == token
                {
                    form.pending = false;
                    match result {
                        Ok(data) => apply(&mut form.kind, data),
                        Err(error) => form.error = Some(error),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn confirm_local(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::Local(form))) = &self.overlay else {
            return;
        };
        if form.pending || self.active_worktree() != Some(&form.target) || !self.active_git_ready()
        {
            return;
        }
        let message = form.input.read(cx).text().trim().to_owned();
        let action = match &form.kind {
            Kind::Trace { oid, path, .. } => {
                let (repo, oid, path) = (form.target.clone(), oid.clone(), path.clone());
                return self.load_local(
                    move || inspection::investigate(&repo, &oid, &path, &message),
                    |kind, data| {
                        if let Kind::Trace { results, .. } = kind {
                            *results = Some(data);
                        }
                    },
                    cx,
                );
            }
            Kind::Review(snapshot, oid, _, verdict)
                if !message.is_empty() && form.error.is_none() =>
            {
                DailyAction::CreateReview {
                    snapshot: snapshot.clone(),
                    oid: oid.clone(),
                    verdict: *verdict,
                    message,
                }
            }
            Kind::Flow(snapshot, Some(flow), step)
                if self.can_start_repo_op()
                    && (!matches!(step, Step::Start(_)) || !message.is_empty()) =>
            {
                DailyAction::GitFlow {
                    snapshot: snapshot.clone(),
                    flow: flow.clone(),
                    step: *step,
                    name: message,
                }
            }
            Kind::Files(snapshot, paths, other) => {
                use githalo::staging::FileOperation;
                let Some(mut operation) = form.command.file_operation() else {
                    return;
                };
                let mut paths = paths.clone();
                if let FileOperation::Stash { include_staged } = &mut operation {
                    *include_staged = form.include_extra;
                } else if operation == FileOperation::Delete && *other > 0 {
                    if form.include_extra {
                        operation = FileOperation::DeleteIncludingFolders;
                    } else {
                        paths.retain(|p| !snapshot.is_untracked_directory(p));
                        if paths.is_empty() {
                            return;
                        }
                    }
                }
                DailyAction::LocalFiles {
                    snapshot: snapshot.clone(),
                    paths,
                    operation,
                    message,
                }
            }
            _ => return,
        };
        if !self.daily_can_write() {
            return;
        }
        self.close_overlay(w, cx);
        self.dispatch_daily(action, cx);
    }

    pub(super) fn local_dialog(
        &self,
        form: &LocalForm,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut body = div().flex().flex_col().gap(px(12.)).min_w_0();
        let mut enabled = !form.pending
            && self.active_worktree() == Some(&form.target)
            && self.active_git_ready()
            && (form.command == Command::Investigate || self.daily_can_write());
        let mut label = form.command.label();
        let list = || {
            div()
                .id("local-items")
                .max_h((height * 0.32).min(px(300.)))
                .overflow_y_scroll()
                .min_w_0()
        };
        match &form.kind {
            Kind::Files(_, paths, other) => {
                let info = match form.command {
                    Command::StashSelection => tr!(LOCAL_STASH_INFO),
                    Command::Remove => tr!(LOCAL_REMOVE_INFO),
                    Command::Delete => tr!(LOCAL_DELETE_INFO),
                    Command::Assume => tr!(LOCAL_ASSUME_INFO),
                    Command::Skip => tr!(LOCAL_SKIP_INFO),
                    _ => tr!(LOCAL_MODE_INFO),
                };
                let rows = gpui::uniform_list(
                    "local-files",
                    paths.len(),
                    cx.processor(|v, range: std::ops::Range<usize>, _, _| {
                        let Some(Overlay::Dialog(Dialog::Local(LocalForm {
                            kind: Kind::Files(snapshot, paths, _),
                            command,
                            include_extra,
                            ..
                        }))) = &v.overlay
                        else {
                            return Vec::new();
                        };
                        range
                            .filter_map(|i| paths.get(i).map(|p| (i, p)))
                            .map(|(i, path)| {
                                let label = path.display().to_string();
                                let folder = *command == Command::Delete
                                    && snapshot.is_untracked_directory(path);
                                div()
                                    .id(("local-file", i))
                                    .h(px(24.))
                                    .truncate()
                                    .when(folder && !*include_extra, |row| {
                                        row.line_through().text_color(rgb(theme().subtle))
                                    })
                                    .when(folder && *include_extra, |row| {
                                        row.text_color(rgb(theme().warning))
                                    })
                                    .tooltip(tooltip(label.clone()))
                                    .child(label)
                            })
                            .collect()
                    }),
                )
                .track_scrollbar(&form.files_scroll)
                .scroll_keys(&form.files_scroll)
                .h(px(24. * paths.len().min(10) as f32));
                if form.command == Command::Delete {
                    label = tr!(EDITOR_DELETE);
                    let count = if form.include_extra {
                        paths.len()
                    } else {
                        paths.len() - *other
                    };
                    enabled &= count > 0;
                    body = body
                        .child(div().text_color(rgb(theme().warning)).child(info))
                        .child(tr_format!(LocalDeleteCount, count));
                } else {
                    body = body.child(info);
                }
                body = body.child(rows);
                if form.command == Command::StashSelection {
                    body = body.child(form.input.clone());
                }
                if *other > 0 {
                    let (id, option) = if form.command == Command::Delete {
                        body = body.child(
                            div()
                                .text_color(rgb(theme().error))
                                .child(tr!(LOCAL_DELETE_FOLDER_WARNING)),
                        );
                        ("delete-folders", tr!(LOCAL_DELETE_FOLDERS))
                    } else {
                        ("stash-other", tr!(LOCAL_STASH_OTHER))
                    };
                    body = body.child(
                        div()
                            .id(id)
                            .role(Role::CheckBox)
                            .aria_label(option)
                            .aria_toggled(if form.include_extra {
                                gpui::Toggled::True
                            } else {
                                gpui::Toggled::False
                            })
                            .selectable_button_feedback(form.include_extra)
                            .tab_index(0)
                            .flex()
                            .gap(px(8.))
                            .items_center()
                            .child(daily::check_indicator(form.include_extra))
                            .child(format!("{option} ({other})"))
                            .on_click(cx.listener(|v, _, _, cx| {
                                if let Some(Overlay::Dialog(Dialog::Local(form))) = &mut v.overlay {
                                    form.include_extra = !form.include_extra;
                                    cx.notify();
                                }
                            })),
                    );
                }
            }
            Kind::Trace { oid, path, results } => {
                body = body
                    .child(format!("{}  ·  {}", &oid[..8], path.display()))
                    .child(tr!(LOCAL_TRACE_INFO))
                    .child(form.input.clone());
                if !form.pending
                    && form.error.is_none()
                    && let Some(results) = results
                {
                    if results.is_empty() {
                        body = body.child(tr!(LOCAL_TRACE_EMPTY));
                    } else {
                        body = body.child(
                            list()
                                .track_scrollbar(&form.trace_scroll)
                                .tab_index(0)
                                .key_context("RowList RowOpen")
                                .on_action(cx.listener(
                                    |view, key: &super::list_keys::Move, window, cx| {
                                        let Some(Overlay::Dialog(Dialog::Local(form))) =
                                            &mut view.overlay
                                        else {
                                            return;
                                        };
                                        let Kind::Trace {
                                            results: Some(results),
                                            ..
                                        } = &form.kind
                                        else {
                                            return;
                                        };
                                        let page =
                                            super::list_keys::scroll_page(&form.trace_scroll);
                                        let Some(i) =
                                            key.target(form.trace_cursor, results.len(), page)
                                        else {
                                            return;
                                        };
                                        form.trace_cursor = Some(i);
                                        form.trace_scroll.scroll_to_item(i);
                                        cx.notify();
                                        if *key == super::list_keys::Move::Open {
                                            view.open_trace_row(i, window, cx);
                                        }
                                    },
                                ))
                                .children(results.iter().enumerate().map(|(i, r)| {
                                    div()
                                        .id(("trace", i))
                                        .when(form.trace_cursor == Some(i), |r| {
                                            r.bg(rgb(theme().active))
                                        })
                                        .cursor_pointer()
                                        .px(px(8.))
                                        .py(px(4.))
                                        .hover(|s| s.bg(rgb(theme().border)))
                                        .child(format!(
                                            "{}  {}",
                                            r.oid.get(..8).unwrap_or(&r.oid),
                                            r.summary
                                        ))
                                        .on_click(cx.listener(move |v, _, w, cx| {
                                            v.open_trace_row(i, w, cx)
                                        }))
                                })),
                        );
                    }
                }
            }
            Kind::Review(_, oid, text, verdict) => {
                enabled &= form.error.is_none() && !form.input.read(cx).text().trim().is_empty();
                label = tr!(COMMON_SAVE);
                body = body
                    .child(format!("{}  ·  {}", &oid[..8], tr!(LOCAL_REVIEW_INFO)))
                    .child(list().child(text.clone()).keyboard_scroll());
                let mut options = div().flex().flex_wrap().gap(px(4.));
                for (choice, title) in [
                    (Verdict::RequestReview, tr!(LOCAL_REVIEW_REQUEST)),
                    (Verdict::Comment, tr!(LOCAL_REVIEW_COMMENT)),
                    (Verdict::RequestChanges, tr!(LOCAL_REVIEW_CHANGES)),
                    (Verdict::Approve, tr!(LOCAL_REVIEW_APPROVE)),
                ] {
                    options = options.child(
                        text_button(
                            ("local-verdict", choice as usize),
                            title,
                            *verdict == choice,
                        )
                        .on_click(cx.listener(move |v, _, w, cx| {
                            if let Some(Overlay::Dialog(Dialog::Local(LocalForm {
                                kind: Kind::Review(_, _, _, verdict),
                                input,
                                ..
                            }))) = &mut v.overlay
                            {
                                *verdict = choice;
                                input.focus_handle(cx).focus(w, cx);
                                cx.notify();
                            }
                        })),
                    );
                }
                body = body.child(options).child(form.input.clone());
            }
            Kind::Flow(snapshot, Some(flow), step) => {
                enabled &= self.can_start_repo_op();
                let has_production = snapshot
                    .branches()
                    .iter()
                    .any(|b| b.name == std::ffi::OsStr::new(&flow.production));
                if *step == Step::Initialize {
                    label = tr!(LOCAL_FLOW_INIT);
                    enabled &= has_production;
                    body = body.child(format!("{} → {}", flow.production, flow.development));
                } else {
                    let mut choices = div().flex().flex_wrap().gap(px(4.));
                    for (i, title) in [
                        tr!(LOCAL_FLOW_FEATURE),
                        tr!(LOCAL_FLOW_RELEASE),
                        tr!(LOCAL_FLOW_HOTFIX),
                        tr!(LOCAL_FLOW_FINISH),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        if i == 3 && flow.source(snapshot).is_none() {
                            continue;
                        }
                        let choice = if i == 3 { Step::Finish } else { Step::Start(i) };
                        choices = choices.child(
                            text_button(("flow-step", i), title, *step == choice).on_click(
                                cx.listener(move |v, _, w, cx| {
                                    if let Some(Overlay::Dialog(Dialog::Local(LocalForm {
                                        kind: Kind::Flow(_, _, step),
                                        input,
                                        ..
                                    }))) = &mut v.overlay
                                    {
                                        *step = choice;
                                        if choice != Step::Finish {
                                            input.focus_handle(cx).focus(w, cx);
                                        }
                                        cx.notify();
                                    }
                                }),
                            ),
                        );
                    }
                    body = body.child(choices);
                    if let Step::Start(i) = *step {
                        let name = form.input.read(cx).text().trim();
                        label = tr!(LOCAL_FLOW_START);
                        enabled &= !name.is_empty() && (i == 0 || has_production);
                        body = body
                            .child(format!(
                                "{} {} → {}{}",
                                tr!(LOCAL_FLOW_FROM),
                                flow.base(i),
                                flow.prefixes[i],
                                name
                            ))
                            .child(form.input.clone());
                    } else if let Some((i, version)) = flow.source(snapshot) {
                        label = tr!(LOCAL_FLOW_FINISH);
                        enabled &= i == 0 || has_production;
                        let target = if i == 0 {
                            flow.development.clone()
                        } else {
                            format!(
                                "{} ({}{}) → {}",
                                flow.production, flow.tag_prefix, version, flow.development
                            )
                        };
                        body = body
                            .child(format!("{}{} → {target}", flow.prefixes[i], version))
                            .child(tr!(LOCAL_FLOW_KEEP));
                    }
                }
                if !has_production {
                    body = body.child(format!("{}  {}", tr!(LOCAL_FLOW_MISSING), flow.production));
                }
            }
            Kind::Flow(_, None, _) => enabled = false,
        }
        if form.pending {
            body = body.child(tr!(COMMON_LOADING_ACTION));
        }
        if let Some(error) = &form.error {
            body = body.child(div().text_color(rgb(theme().error)).child(error.clone()));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .when(form.command == Command::Investigate, |d| {
                d.key_context("InvestigateDialog")
                    .on_action(cx.listener(|view, _: &Confirm, w, cx| view.confirm_local(w, cx)))
            })
            .child(dialog_heading(form.command.label()))
            .child(
                div()
                    .id("local-body")
                    .max_h((height - px(180.)).max(px(100.)))
                    .scrollable_y()
                    .child(body),
            )
            .child(if form.command == Command::Delete {
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-git-dialog", tr!(COMMON_CANCEL), false)
                            .min_w(px(96.))
                            .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
                    )
                    .child(
                        danger_button("confirm-local", label, enabled)
                            .min_w(px(96.))
                            .when(enabled, |b| {
                                b.on_click(cx.listener(|v, _, w, cx| v.confirm_local(w, cx)))
                            }),
                    )
            } else {
                self.review_buttons("confirm-local", label, enabled, Self::confirm_local, cx)
            })
    }
}

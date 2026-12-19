use std::{
    collections::BTreeMap,
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
};

use githalo::{
    history::{self, Commit},
    i18n::msg,
    staging::{ChangeKind, ChangesSnapshot, CommitScope, FileChange},
    tr, tr_format,
    workspace::{Action, Panel},
    worktree::WorktreeTarget,
};
use gpui::{
    AnyElement, Context, Div, Entity, Focusable, FontWeight, Pixels, Role, Toggled, Window, div,
    prelude::*, px, rgb, uniform_list,
};

use super::{
    CommitAndPushNow, CommitNow, DesktopView, TextField,
    components::*,
    daily::{WorkingSelection, check_indicator},
    overlay::{Dialog, Overlay, dialog_heading},
    text_field,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Staged,
    Local,
    Selected,
}

struct AmendDraft {
    request: Rc<()>,
    oid: String,
    previous: String,
    prefill: Option<String>,
    published: bool,
}

struct MessageLog {
    filter: Entity<TextField>,
    scroll: gpui::ScrollHandle,
    rows: Option<Vec<Commit>>,
    graph: Option<Rc<super::graph::Graph>>,
    selected: Option<usize>,
    message: Option<String>,
    error: Option<String>,
}

impl MessageLog {
    fn matching(&self, filter: &str) -> impl Iterator<Item = (usize, &Commit)> {
        self.rows
            .iter()
            .flatten()
            .enumerate()
            .filter(move |(_, row)| {
                filter.is_empty()
                    || row.oid.starts_with(filter)
                    || row.subject.to_lowercase().contains(filter)
                    || row.author.to_lowercase().contains(filter)
            })
    }
}

pub(super) struct CommitDialog {
    target: WorktreeTarget,
    source: Option<Source>,
    selected: Option<Rc<WorkingSelection>>,
    selection: BTreeMap<PathBuf, bool>,
    amend: Option<AmendDraft>,
    log: Option<MessageLog>,
    #[cfg(windows)]
    spelling: Option<Rc<super::spelling::Report>>,
    more: bool,
    allow_published_amend: bool,
    error: Option<String>,
}

impl CommitDialog {
    fn new(target: WorktreeTarget) -> Self {
        Self {
            target,
            source: None,
            selected: None,
            selection: BTreeMap::new(),
            amend: None,
            log: None,
            #[cfg(windows)]
            spelling: None,
            more: false,
            allow_published_amend: false,
            error: None,
        }
    }

    fn source(&self, snapshot: Option<&ChangesSnapshot>) -> Source {
        self.source.unwrap_or_else(|| {
            if snapshot.is_some_and(|snapshot| !snapshot.staged.is_empty()) {
                Source::Staged
            } else {
                Source::Local
            }
        })
    }

    fn includes_local(&self, file: &FileChange) -> bool {
        !matches!(file.kind, ChangeKind::Conflicted(_))
            && self
                .selection
                .get(&file.path)
                .copied()
                .unwrap_or(!matches!(file.kind, ChangeKind::Untracked))
    }

    fn scope(&self, snapshot: &ChangesSnapshot) -> CommitScope {
        match self.source(Some(snapshot)) {
            Source::Selected => self
                .selected
                .as_ref()
                .expect("selected source")
                .commit_scope(),
            Source::Staged => CommitScope::AllStaged,
            Source::Local => CommitScope::CheckedPaths {
                include_full: snapshot
                    .unstaged
                    .iter()
                    .filter(|file| self.includes_local(file))
                    .map(|file| file.path.clone())
                    .collect(),
                include_staged_only: Vec::new(),
            },
        }
    }

    fn amend_oid(&self, snapshot: &ChangesSnapshot) -> Option<&str> {
        let amend = self.amend.as_ref()?;
        (amend.prefill.is_some()
            && snapshot.head.oid.as_deref() == Some(amend.oid.as_str())
            && (!amend.published || self.allow_published_amend))
            .then_some(amend.oid.as_str())
    }
}

impl DesktopView {
    #[cfg(all(test, windows))]
    pub(in crate::ui) fn test_commit_log_status(&self, oid: &str) -> (Option<usize>, bool) {
        let Some(Overlay::Dialog(Dialog::Commit(form))) = &self.overlay else {
            return (None, false);
        };
        let Some(log) = &form.log else {
            return (None, false);
        };
        (
            log.rows
                .as_ref()
                .and_then(|rows| rows.iter().position(|row| row.oid == oid)),
            log.message.is_some(),
        )
    }

    pub(super) fn open_commit_dialog(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.active_git_ready() {
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        if self.workspace.panel != Panel::Commit {
            let graph = self.workspace.panel == Panel::Repositories;
            self.dispatch(Action::ShowPanel(Panel::Commit), cx);
            self.graph_worktree = graph;
        }
        let mut form = CommitDialog::new(target);
        if let Some(group) = self.working_group() {
            if !self.files_ready() || !group.clean {
                return;
            }
            form.source = Some(Source::Selected);
            form.selected = Some(group.clone());
        }
        self.open_confirmation(Dialog::Commit(form), w, cx);
        self.focus_commit_message(w, cx);
        self.refresh_app_menus(cx);
    }

    fn commit_form_mut(&mut self) -> Option<&mut CommitDialog> {
        match &mut self.overlay {
            Some(Overlay::Dialog(Dialog::Commit(form))) => Some(form),
            _ => None,
        }
    }

    fn form_snapshot(&self, form: &CommitDialog) -> Option<&ChangesSnapshot> {
        let snapshot = self.workspace.daily.changes.as_ref()?;
        if form.source == Some(Source::Selected)
            && !form
                .selected
                .as_ref()
                .is_some_and(|group| group.matches_snapshot(snapshot))
        {
            return None;
        }
        (snapshot.worktree == form.target && Some(&form.target) == self.active_worktree())
            .then_some(snapshot)
    }

    pub(super) fn close_commit_subdialog(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        #[cfg(windows)]
        if let Some(form) = self.commit_form_mut()
            && form.spelling.take().is_some()
        {
            self.focus_commit_message(w, cx);
            return true;
        }
        match &mut self.overlay {
            Some(Overlay::Dialog(Dialog::Commit(form))) if form.log.is_some() => {
                form.log = None;
                self.focus_commit_message(w, cx);
                true
            }
            Some(Overlay::Dialog(Dialog::AmendCommit(dialog))) if dialog.back.is_some() => {
                let Some(form) = dialog.back.take() else {
                    return false;
                };
                self.pending_push_commit = None;
                self.open_confirmation(Dialog::Commit(*form), w, cx);
                self.focus_commit_message(w, cx);
                true
            }
            _ => false,
        }
    }

    pub(super) fn toggle_commit_amend(&mut self, cx: &mut Context<Self>) {
        let git_ready = self.active_git_ready();
        let target = self.active_worktree().cloned();
        let Some(draft) = self.draft().cloned() else {
            return;
        };
        let text = draft.read(cx).text().to_owned();
        let oid = self
            .workspace
            .daily
            .changes
            .as_ref()
            .filter(|snapshot| Some(&snapshot.worktree) == target.as_ref())
            .and_then(|snapshot| snapshot.head.oid.clone());
        let Some(form) = self
            .commit_form_mut()
            .filter(|form| Some(&form.target) == target.as_ref())
        else {
            return;
        };
        form.error = None;
        if let Some(amend) = form.amend.take() {
            if amend.prefill.as_deref() == Some(text.as_str()) {
                draft.update(cx, |field, cx| field.set_text(amend.previous, cx));
            }
            cx.notify();
            return;
        }
        let Some(oid) = oid.filter(|_| git_ready) else {
            return;
        };
        let root = form.target.root.clone();
        let request = Rc::new(());
        form.amend = Some(AmendDraft {
            request: request.clone(),
            oid: oid.clone(),
            previous: text,
            prefill: None,
            published: false,
        });
        let task = cx.background_spawn(async move {
            let message = history::commit_message(&root, &oid)?;
            let published = history::on_remote_tracking_branch(&root, &oid)?;
            Ok::<_, String>((message, published))
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                let Some(form) = view.commit_form_mut() else {
                    return;
                };
                let Some(amend) = form
                    .amend
                    .as_mut()
                    .filter(|amend| Rc::ptr_eq(&amend.request, &request))
                else {
                    return;
                };
                match result {
                    Ok((message, published)) => {
                        amend.published = published;
                        if draft.read(cx).text() == amend.previous {
                            draft.update(cx, |field, cx| field.set_text(message.clone(), cx));
                        }
                        amend.prefill = Some(message);
                    }
                    Err(error) => {
                        form.amend = None;
                        form.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn open_commit_message_log(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.active_git_ready() {
            return;
        }
        let Some(form) = self.commit_form_mut() else {
            return;
        };
        let root = form.target.root.clone();
        let filter = cx.new(|cx| {
            TextField::new(
                msg::WINDOW_SEARCH_COMMITS_OR_HASHES_ACTION,
                String::new(),
                false,
                cx,
            )
        });
        cx.subscribe(&filter, |_, _, _: &text_field::Changed, cx| cx.notify())
            .detach();
        filter.focus_handle(cx).focus(w, cx);
        form.log = Some(MessageLog {
            filter: filter.clone(),
            scroll: Default::default(),
            rows: None,
            graph: None,
            selected: None,
            message: None,
            error: None,
        });
        let task = cx.background_spawn(async move { history::recent(&root) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                let Some(log) = view
                    .commit_form_mut()
                    .and_then(|form| form.log.as_mut())
                    .filter(|log| log.filter == filter)
                else {
                    return;
                };
                match result {
                    Ok(rows) => {
                        log.graph = Some(Rc::new(super::graph::Graph::from_commits(&rows)));
                        log.rows = Some(rows);
                    }
                    Err(error) => log.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn step_message_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(log) = self.commit_form_mut().and_then(|form| form.log.as_ref()) else {
            return;
        };
        let filter = log.filter.read(cx).text().trim().to_lowercase();
        let matches: Vec<_> = log.matching(&filter).map(|(i, _)| i).collect();
        let current = log.selected.and_then(|i| matches.binary_search(&i).ok());
        if let Some(i) = super::search_nav::next(current, matches.len(), forward) {
            log.scroll.scroll_to_item(i);
            self.select_commit_message(matches[i], cx);
        }
    }

    pub(super) fn select_commit_message(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.active_git_ready() {
            return;
        }
        let Some(form) = self.commit_form_mut() else {
            return;
        };
        let Some(log) = form.log.as_mut() else { return };
        let Some(commit) = log.rows.as_ref().and_then(|rows| rows.get(index)) else {
            return;
        };
        if log.selected == Some(index) && log.error.is_none() {
            return;
        }
        let oid = commit.oid.clone();
        let root = form.target.root.clone();
        let filter = log.filter.clone();
        log.selected = Some(index);
        log.message = None;
        log.error = None;
        let task = cx.background_spawn(async move { history::commit_message(&root, &oid) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                let Some(log) = view
                    .commit_form_mut()
                    .and_then(|form| form.log.as_mut())
                    .filter(|log| log.filter == filter && log.selected == Some(index))
                else {
                    return;
                };
                match result {
                    Ok(message) => log.message = Some(message),
                    Err(error) => log.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn use_commit_message(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let target = self.active_worktree().cloned();
        let Some(draft) = self.draft().cloned() else {
            return;
        };
        let Some(form) = self
            .commit_form_mut()
            .filter(|form| Some(&form.target) == target.as_ref())
        else {
            return;
        };
        let Some(message) = form.log.as_mut().and_then(|log| log.message.take()) else {
            return;
        };
        form.log = None;
        draft.update(cx, |field, cx| field.set_text(message, cx));
        self.focus_commit_message(w, cx);
    }

    fn use_commit_id(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.draft().cloned() else {
            return;
        };
        let target = self.active_worktree().cloned();
        let Some(form) = self
            .commit_form_mut()
            .filter(|form| Some(&form.target) == target.as_ref())
        else {
            return;
        };
        let Some(oid) = form
            .log
            .as_ref()
            .and_then(|log| log.selected.and_then(|index| log.rows.as_ref()?.get(index)))
            .map(|commit| commit.oid.clone())
        else {
            return;
        };
        form.log = None;
        draft.update(cx, |field, cx| {
            let mut text = field.text().to_owned();
            if !text.is_empty() && !text.ends_with(char::is_whitespace) {
                text.push(' ');
            }
            text.push_str(&oid);
            field.set_text(text, cx);
        });
        self.focus_commit_message(w, cx);
    }

    pub(super) fn submit_commit_dialog(
        &mut self,
        push: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Overlay::Dialog(Dialog::Commit(form))) = &self.overlay else {
            return;
        };
        let Some(snapshot) = self.form_snapshot(form) else {
            return;
        };
        let amend = form.amend_oid(snapshot).map(str::to_owned);
        if form.log.is_some() || (form.amend.is_some() && amend.is_none()) {
            return;
        }
        let scope = form.scope(snapshot);
        self.submit_commit_scope(scope, amend.as_deref(), push, w, cx);
    }

    #[cfg(windows)]
    pub(super) fn accepts_commit_spelling(&self) -> bool {
        matches!(&self.overlay, Some(Overlay::Dialog(Dialog::Commit(form)))
            if form.log.is_none() && form.spelling.is_none() && Some(&form.target) == self.active_worktree())
    }

    #[cfg(windows)]
    pub(super) fn show_commit_spelling(
        &mut self,
        result: Result<Rc<super::spelling::Report>, String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(form) = self.commit_form_mut() {
            match result {
                Ok(report) => {
                    form.error = None;
                    form.spelling = Some(report);
                    self.overlay_focus.focus(w, cx);
                }
                Err(status) => form.error = Some(status),
            }
            cx.notify();
        }
    }

    pub(super) fn render_commit_dialog(
        &self,
        form: &CommitDialog,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        if let Some(log) = &form.log {
            return self.render_commit_message_log(log, height, cx);
        }
        #[cfg(windows)]
        if let Some(report) = &form.spelling {
            return div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(dialog_heading(tr!(WORKFLOW_SPELL)))
                .child(
                    div()
                        .id("commit-spelling-results")
                        .max_h(height * 0.6)
                        .overflow_y_scroll()
                        .children(super::spelling::items(report, cx)),
                )
                .child(
                    text_button("commit-spelling-back", tr!(COMMON_CLOSE), false)
                        .on_click(cx.listener(|view, _, w, cx| view.close_overlay(w, cx))),
                );
        }
        let snapshot = self.form_snapshot(form);
        let source = form.source(snapshot);
        let (rows, count) = snapshot.map_or((0, 0), |snap| match source {
            Source::Staged => (snap.staged.len(), snap.staged.len()),
            Source::Local => (
                snap.unstaged.len(),
                snap.unstaged
                    .iter()
                    .filter(|file| form.includes_local(file))
                    .count(),
            ),
            Source::Selected => {
                let n = form.selected.as_ref().map_or(0, |g| g.len());
                (n, n)
            }
        });
        let amend = form.amend.is_some();
        let amend_ready = snapshot.is_some_and(|snapshot| form.amend_oid(snapshot).is_some());
        let git_ready = self.active_git_ready();
        let can_amend = git_ready && snapshot.is_some_and(|snapshot| snapshot.head.oid.is_some());
        let enabled = snapshot.is_some()
            && self.commit_request_ready(cx)
            && if amend { amend_ready } else { count > 0 };
        let published = form.amend.as_ref().is_some_and(|amend| amend.published);
        let status = if let Some(problem) = self.active_git_problem() {
            problem
        } else if published && !form.allow_published_amend {
            tr!(COMMIT_FORM_PUBLISHED)
        } else if amend && !amend_ready {
            if form
                .amend
                .as_ref()
                .is_some_and(|amend| amend.prefill.is_none())
            {
                tr!(COMMIT_FORM_LOADING_MESSAGE)
            } else {
                tr!(COMMIT_FORM_HEAD_CHANGED)
            }
        } else if self.workspace.daily.changes_summary.has_conflicts {
            tr!(COMMIT_RESOLVE_CONFLICTS_BEFORE_COMMITTING)
        } else if snapshot.is_none()
            && source == Source::Selected
            && !self.workspace.daily.changes_loading
        {
            tr!(COMMIT_FORM_SELECTION_CHANGED)
        } else if snapshot.is_none() || self.workspace.daily.changes_loading {
            tr!(COMMIT_LOADING_WORKING_CHANGES_ACTION)
        } else {
            ""
        };
        let table_snapshot = self.workspace.daily.changes.clone();
        let list = uniform_list(
            "commit-form-files",
            rows,
            cx.processor(move |view, range: Range<usize>, _, cx| {
                let Some(Overlay::Dialog(Dialog::Commit(form))) = &view.overlay else {
                    return Vec::new();
                };
                let Some(snapshot) = table_snapshot
                    .as_ref()
                    .filter(|s| s.worktree == form.target)
                else {
                    return Vec::new();
                };
                range
                    .filter_map(|index| {
                        let file = match source {
                            Source::Staged => snapshot.staged.get(index),
                            Source::Local => snapshot.unstaged.get(index),
                            Source::Selected => None,
                        };
                        let path = if source == Source::Selected {
                            form.selected.as_ref()?.path_at(index)?
                        } else {
                            file?.path.as_path()
                        };
                        let enabled = source == Source::Local
                            && file.is_some_and(|f| !matches!(f.kind, ChangeKind::Conflicted(_)));
                        let checked = file.is_some_and(|f| form.includes_local(f));
                        Some(
                            div()
                                .id(("commit-form-file", index))
                                .h(px(26.))
                                .px(px(8.))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .when(enabled, |row| {
                                    let toggle_path = path.to_owned();
                                    row.role(Role::CheckBox)
                                        .tab_index(0)
                                        .aria_toggled(if checked {
                                            Toggled::True
                                        } else {
                                            Toggled::False
                                        })
                                        .button_feedback()
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            if let Some(form) = view.commit_form_mut() {
                                                form.selection
                                                    .insert(toggle_path.clone(), !checked);
                                                cx.notify();
                                            }
                                        }))
                                })
                                .when(source == Source::Local, |row| {
                                    row.child(check_indicator(checked))
                                })
                                .child(elide(file_name(path)).w(px(200.)))
                                .child(
                                    elide(directory_name(path))
                                        .flex_1()
                                        .text_color(rgb(theme().muted)),
                                ),
                        )
                    })
                    .collect()
            }),
        )
        .h((height * 0.26).clamp(px(84.), px(280.)));
        let mode = |value, id, label, cx: &mut Context<Self>| {
            text_button(id, label, source == value)
                .aria_toggled(if source == value {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some(form) = view.commit_form_mut() {
                        form.source = Some(value);
                        cx.notify();
                    }
                }))
        };
        div().min_h_0().child(
            div()
                .id("commit-form")
                .key_context("CommitMessageInput")
                .flex()
                .flex_col()
                .gap(px(8.))
                .overflow_y_scroll()
                .on_action(
                    cx.listener(|view, _: &CommitNow, w, cx| {
                        view.submit_commit_dialog(false, w, cx)
                    }),
                )
                .on_action(cx.listener(|view, _: &CommitAndPushNow, w, cx| {
                    view.submit_commit_dialog(true, w, cx)
                }))
                .child(dialog_heading(tr!(COMMIT_FORM_TITLE)))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .items_center()
                        .when(form.selected.is_some(), |row| {
                            row.child(mode(
                                Source::Selected,
                                "commit-source-selected",
                                tr!(COMMIT_FORM_SELECTED),
                                cx,
                            ))
                        })
                        .child(mode(
                            Source::Staged,
                            "commit-source-staged",
                            tr!(COMMIT_FORM_STAGED),
                            cx,
                        ))
                        .child(mode(
                            Source::Local,
                            "commit-source-local",
                            tr!(COMMIT_FORM_LOCAL),
                            cx,
                        ))
                        .child(div().flex_1())
                        .child(tr_format!(CommitFormFileCount, count)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .border_1()
                        .border_color(rgb(theme().border))
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .px(px(8.))
                                .py(px(4.))
                                .bg(rgb(theme().panel))
                                .child(
                                    div()
                                        .w(if source == Source::Local {
                                            px(222.)
                                        } else {
                                            px(200.)
                                        })
                                        .child(tr!(COMMIT_FORM_NAME)),
                                )
                                .child(tr!(COMMIT_FORM_DIRECTORY)),
                        )
                        .child(list),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(tr!(COMMON_COMMIT_MESSAGE)),
                        )
                        .children({
                            #[cfg(windows)]
                            {
                                Some(self.spelling_button(cx))
                            }
                            #[cfg(not(windows))]
                            {
                                None::<AnyElement>
                            }
                        })
                        .child(
                            command_button(
                                "select-from-log",
                                tr!(COMMIT_FORM_SELECT_LOG),
                                false,
                                git_ready,
                            )
                            .when(git_ready, |button| {
                                button.on_click(
                                    cx.listener(|view, _, w, cx| {
                                        view.open_commit_message_log(w, cx)
                                    }),
                                )
                            }),
                        ),
                )
                .children(self.draft().cloned())
                .child(
                    command_button(
                        "commit-form-amend",
                        tr!(COMMIT_AMEND_LAST_COMMIT),
                        false,
                        can_amend || amend,
                    )
                    .role(Role::CheckBox)
                    .aria_toggled(if amend { Toggled::True } else { Toggled::False })
                    .when(can_amend || amend, |button| {
                        button.on_click(cx.listener(|view, _, _, cx| view.toggle_commit_amend(cx)))
                    }),
                )
                .child(
                    text_button("commit-form-more", tr!(COMMIT_FORM_MORE), form.more).on_click(
                        cx.listener(|view, _, _, cx| {
                            if let Some(form) = view.commit_form_mut() {
                                form.more = !form.more;
                                cx.notify();
                            }
                        }),
                    ),
                )
                .when(published, |panel| {
                    panel.child(
                        text_button(
                            "commit-form-allow-published",
                            tr!(COMMIT_FORM_ALLOW_PUBLISHED),
                            form.allow_published_amend,
                        )
                        .role(Role::CheckBox)
                        .aria_toggled(if form.allow_published_amend {
                            Toggled::True
                        } else {
                            Toggled::False
                        })
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(form) = view.commit_form_mut() {
                                form.allow_published_amend = !form.allow_published_amend;
                                cx.notify();
                            }
                        })),
                    )
                })
                .when(form.more, |panel| {
                    panel.child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                text_button(
                                    "commit-form-sign-off",
                                    tr!(COMMIT_FORM_SIGN_OFF),
                                    self.commit_sign_off,
                                )
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.commit_sign_off = !view.commit_sign_off;
                                        view.save_preferences();
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                text_button(
                                    "commit-form-review",
                                    tr!(COMMIT_REVIEW_DIFF_BEFORE_COMMIT),
                                    self.commit_review_before,
                                )
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.commit_review_before = !view.commit_review_before;
                                        view.save_preferences();
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                })
                .when(self.commit_no_verify, |panel| {
                    panel.child(super::daily::skipped_checks_notice())
                })
                .when(!status.is_empty(), |panel| {
                    panel.child(div().text_color(rgb(theme().muted)).child(status))
                })
                .when_some(form.error.clone(), |panel, error| {
                    panel.child(div().text_color(rgb(theme().warning)).child(error))
                })
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .justify_end()
                        .child(
                            command_button(
                                "commit-form-submit",
                                if amend {
                                    tr!(COMMIT_AMEND_COMMIT)
                                } else {
                                    tr!(COMMIT_FORM_TITLE)
                                },
                                true,
                                enabled,
                            )
                            .when(enabled, |button| {
                                button.on_click(cx.listener(|view, _, w, cx| {
                                    view.submit_commit_dialog(false, w, cx)
                                }))
                            }),
                        )
                        .child(
                            command_button(
                                "commit-form-push",
                                tr!(COMMIT_FORM_PUSH),
                                false,
                                enabled,
                            )
                            .when(enabled, |button| {
                                button.on_click(cx.listener(|view, _, w, cx| {
                                    view.submit_commit_dialog(true, w, cx)
                                }))
                            }),
                        )
                        .child(
                            text_button("commit-form-cancel", tr!(COMMON_CANCEL), false)
                                .on_click(cx.listener(|view, _, w, cx| view.close_overlay(w, cx))),
                        ),
                ),
        )
    }

    fn render_commit_message_log(
        &self,
        log: &MessageLog,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let filter = log.filter.read(cx).text().trim().to_lowercase();
        let git_ready = self.active_git_ready();
        let mut current = None;
        let rows: Vec<AnyElement> = log
            .matching(&filter)
            .enumerate()
            .map(|(position, (index, row))| {
                if log.selected == Some(index) {
                    current = Some(position);
                }
                let label = format!(
                    "{} · {} · {}",
                    row.oid.get(..8).unwrap_or(&row.oid),
                    row.subject,
                    row.author
                );
                let graph_width = log
                    .graph
                    .as_ref()
                    .map_or(24., |graph| graph.width.min(120.));
                div()
                    .id(("commit-log-row", index))
                    .role(Role::Button)
                    .tab_index(0)
                    .aria_label(label.clone())
                    .aria_selected(log.selected == Some(index))
                    .when(row.is_unpushed, |row| {
                        row.aria_description(tr!(LOG_UNPUSHED_COMMIT))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(26.))
                    .when(log.selected == Some(index), |row| {
                        row.bg(rgb(theme().active))
                    })
                    .aria_disabled(!git_ready)
                    .when(git_ready, |item| {
                        item.selectable_button_feedback(log.selected == Some(index))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.select_commit_message(index, cx)
                            }))
                    })
                    .when(!git_ready, |item| item.opacity(0.52))
                    .when(filter.is_empty(), |row| {
                        row.child(super::graph::cell(log.graph.clone(), index, graph_width))
                    })
                    .child(elide(label).flex_1().min_w_0())
                    .into_any_element()
            })
            .collect();
        let has_message = log.message.is_some();
        let status = if log.rows.is_none() || (log.selected.is_some() && !has_message) {
            tr!(COMMIT_FORM_LOADING_MESSAGE)
        } else if rows.is_empty() {
            tr!(COMMIT_FORM_EMPTY_LOG)
        } else {
            ""
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .min_h_0()
            .child(dialog_heading(tr!(COMMIT_FORM_SELECT_LOG)))
            .child(
                super::search_nav::filter_row(
                    "message-nav",
                    &log.filter,
                    if filter.is_empty() || !git_ready {
                        super::search_nav::Status::Idle
                    } else {
                        super::search_nav::Status::at(current, rows.len())
                    },
                    Self::step_message_match,
                    cx,
                )
                .flex_none(),
            )
            .child(
                div()
                    .id("commit-log-files")
                    .track_scroll(&log.scroll)
                    .h((height * 0.32).clamp(px(80.), px(360.)))
                    .overflow_y_scroll()
                    .border_1()
                    .border_color(rgb(theme().border))
                    .children(rows),
            )
            .child(
                div()
                    .id("commit-log-message")
                    .h((height * 0.20).clamp(px(64.), px(200.)))
                    .px(px(8.))
                    .py(px(4.))
                    .overflow_y_scroll()
                    .bg(rgb(theme().panel))
                    .child(
                        log.error
                            .clone()
                            .or_else(|| log.message.clone())
                            .unwrap_or_else(|| status.to_owned()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        command_button(
                            "commit-log-use",
                            tr!(COMMIT_FORM_USE_MESSAGE),
                            true,
                            has_message,
                        )
                        .when(has_message, |button| {
                            button.on_click(
                                cx.listener(|view, _, w, cx| view.use_commit_message(w, cx)),
                            )
                        }),
                    )
                    .child(
                        command_button(
                            "commit-log-use-id",
                            tr!(COMMIT_FORM_USE_ID),
                            false,
                            log.selected.is_some(),
                        )
                        .when(log.selected.is_some(), |button| {
                            button.on_click(cx.listener(|view, _, w, cx| view.use_commit_id(w, cx)))
                        }),
                    )
                    .child(
                        text_button("commit-log-back", tr!(COMMON_CANCEL), false)
                            .on_click(cx.listener(|view, _, w, cx| view.close_overlay(w, cx))),
                    ),
            )
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn directory_name(path: &Path) -> String {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| ".".into(), |path| path.to_string_lossy().into_owned())
}

use super::*;
use githalo::{
    branch_ops::BranchSnapshot,
    submodule::{Module, Operation, Request},
};
use gpui::SharedString;
use std::{path::Path, sync::Arc};

pub(super) struct Form {
    snapshot: Arc<BranchSnapshot>,
    operation: Operation,
    selected: BTreeSet<usize>,
    cursor: Option<usize>,
    scroll: gpui::ScrollHandle,
    update: bool,
    url: Entity<TextField>,
    path: Entity<TextField>,
    branch: Entity<TextField>,
    stored_url: Entity<TextField>,
    _subscriptions: Vec<gpui::Subscription>,
}

impl Form {
    fn eligible(&self) -> impl Iterator<Item = (usize, &Module)> {
        self.snapshot
            .submodules
            .iter()
            .flatten()
            .enumerate()
            .filter(|(_, module)| module.allows(self.operation))
    }

    fn toggle_row(&mut self, row: usize, count: usize, cx: &mut Context<DesktopView>) {
        self.cursor = Some(row);
        let previous = self.selected.first().copied();
        if count > 1 && row == 0 {
            if self.selected.len() == count {
                self.selected.clear();
            } else {
                self.selected = self.eligible().map(|(i, _)| i).collect();
            }
        } else {
            let index = self
                .eligible()
                .nth(row - usize::from(count > 1))
                .map(|(i, _)| i);
            if let Some(i) = index
                && !self.selected.remove(&i)
            {
                self.selected.insert(i);
            }
        }
        if self.operation == Operation::Initialize && previous != self.selected.first().copied() {
            self.url
                .update(cx, |field, cx| field.set_text(String::new(), cx));
        }
    }

    fn ready(&self, cx: &App) -> bool {
        self.snapshot.submodules.is_ok()
            && if self.operation == Operation::Add {
                !self.url.read(cx).text().trim().is_empty()
                    && !self.path.read(cx).text().trim().is_empty()
            } else {
                !self.selected.is_empty()
            }
    }

    fn info(&self) -> &'static str {
        match self.operation {
            Operation::Initialize => tr!(SUBMODULE_INIT_INFO),
            Operation::Synchronize => tr!(SUBMODULE_SYNC_INFO),
            Operation::Reset => tr!(SUBMODULE_RESET_INFO),
            Operation::Add => tr!(SUBMODULE_ADD_INFO),
            Operation::Deactivate => tr!(SUBMODULE_DEACTIVATE_INFO),
            Operation::Deinit => tr!(SUBMODULE_DEINIT_INFO),
            Operation::Unregister => tr!(SUBMODULE_UNREGISTER_INFO),
        }
    }
}

impl DesktopView {
    pub(super) fn submodule_enabled(&self, operation: Operation) -> bool {
        self.daily_can_write()
            && self.active_branch_snapshot().is_some_and(|snapshot| {
                operation == Operation::Add
                    || snapshot
                        .submodules
                        .as_ref()
                        .is_ok_and(|modules| modules.iter().any(|m| m.allows(operation)))
            })
    }

    pub(super) fn submodule_menu(
        &self,
        path: &Path,
        items: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        use Operation::*;
        let Some(snapshot) = self.active_branch_snapshot() else {
            return;
        };
        let Some(module) = snapshot.submodule_at(path) else {
            let target = snapshot.worktree();
            let root = target.root.join(path);
            if self
                .workspace
                .discovered_nested
                .get(&target.id)
                .is_some_and(|repos| repos.iter().any(|r| r.root == root))
                || self
                    .workspace
                    .repos
                    .iter()
                    .any(|repo| repo.target.root == root)
            {
                let path = path.to_path_buf();
                items.push(self.git_menu_item(
                    "register-submodule",
                    tr!(SUBMODULE_REGISTER),
                    "",
                    |v| v.submodule_enabled(Add),
                    cx,
                    move |v, _, w, cx| {
                        v.close_overlay(w, cx);
                        v.open_submodule(Add, Some(&path), w, cx);
                    },
                ));
                items.push(overlay::menu_rule());
            }
            return;
        };
        if module.populated {
            let root = snapshot.worktree().root.join(path);
            items.push(overlay::menu_item(
                "open-submodule",
                if self
                    .workspace
                    .repos
                    .iter()
                    .any(|repo| repo.target.root == root)
                {
                    tr!(SUBMODULE_OPEN)
                } else {
                    tr!(SUBMODULE_PIN)
                },
                None,
                cx,
                move |view, _, w, cx| {
                    view.close_overlay(w, cx);
                    if let Some(repo) = view.workspace.repos.iter().find(|r| r.target.root == root)
                    {
                        view.select_repo(repo.target.id, None, w, cx);
                    } else {
                        view.dispatch(
                            Action::AddRepo {
                                path: root.clone(),
                                group: None,
                            },
                            cx,
                        );
                    }
                },
            ));
        }
        for (id, op) in [
            ("module-init", Initialize),
            ("module-sync", Synchronize),
            ("module-reset", Reset),
            ("module-deactivate", Deactivate),
            ("module-deinit", Deinit),
            ("module-unregister", Unregister),
        ] {
            if module.allows(op) {
                let path = path.to_path_buf();
                items.push(self.git_menu_item(
                    id,
                    format!("{} · {}…", tr!(SUBMODULE_TITLE), op.label()),
                    "",
                    move |v| v.submodule_enabled(op),
                    cx,
                    move |v, _, w, cx| {
                        v.close_overlay(w, cx);
                        v.open_submodule(op, Some(&path), w, cx);
                    },
                ));
            }
        }
        items.push(overlay::menu_rule());
    }

    pub(super) fn open_submodule(
        &mut self,
        operation: Operation,
        path: Option<&Path>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = self.active_branch_snapshot() else {
            return;
        };
        let preferred = path.or_else(|| {
            self.workspace
                .daily
                .selection
                .as_ref()
                .map(|(_, p)| p.as_path())
        });
        let mut eligible = snapshot
            .submodules
            .iter()
            .flatten()
            .enumerate()
            .filter(|(_, m)| m.allows(operation));
        let mut selected = preferred.and_then(|path| {
            eligible
                .clone()
                .find(|(_, m)| Path::new(&m.path) == path)
                .map(|(i, _)| i)
        });
        if operation != Operation::Add && path.is_some() && selected.is_none() {
            return;
        }
        if selected.is_none()
            && let Some((i, _)) = eligible.next()
            && eligible.next().is_none()
        {
            selected = Some(i);
        }
        let url = cx.new(|cx| TextField::new(msg::SUBMODULE_URL, String::new(), false, cx));
        let initial_path = path
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let path = cx.new(|cx| TextField::new(msg::SUBMODULE_PATH, initial_path, false, cx));
        let branch = cx.new(|cx| TextField::new(msg::SUBMODULE_BRANCH, String::new(), false, cx));
        let stored_url =
            cx.new(|cx| TextField::new(msg::SUBMODULE_STORED_URL, String::new(), false, cx));
        let subscriptions = [&url, &path]
            .into_iter()
            .map(|field| cx.observe(field, |_, _, cx| cx.notify()))
            .collect();
        self.open_confirmation(
            Dialog::Submodule(Box::new(Form {
                snapshot,
                operation,
                selected: selected.into_iter().collect(),
                cursor: None,
                scroll: gpui::ScrollHandle::new(),
                update: false,
                url: url.clone(),
                path,
                branch,
                stored_url,
                _subscriptions: subscriptions,
            })),
            w,
            cx,
        );
        if operation == Operation::Add {
            url.focus_handle(cx).focus(w, cx);
        }
    }

    fn submodule_unsaved(&self, form: &Form, cx: &App) -> bool {
        if self.file_viewer_ui.is_dirty(Path::new(".gitmodules"), cx) {
            return true;
        }
        if !matches!(form.operation, Operation::Reset | Operation::Deinit) && !form.update {
            return false;
        }
        self.file_viewer_ui
            .dirty_editor_paths(cx)
            .iter()
            .any(|path| {
                form.eligible()
                    .any(|(i, m)| form.selected.contains(&i) && path.starts_with(&m.path))
            })
    }

    fn submit_submodule(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::Submodule(form))) = &self.overlay else {
            return;
        };
        if !self.daily_can_write()
            || self.active_worktree() != Some(form.snapshot.worktree())
            || !form.ready(cx)
            || self.submodule_unsaved(form, cx)
        {
            return;
        }
        let text = |field: &Entity<TextField>| field.read(cx).text().trim().to_owned();
        let request = Request {
            operation: form.operation,
            paths: form
                .eligible()
                .filter(|(i, _)| form.selected.contains(i))
                .map(|(_, m)| m.path.clone())
                .collect(),
            update: form.update,
            url: if form.operation == Operation::Add || form.selected.len() == 1 {
                text(&form.url)
            } else {
                String::new()
            },
            path: text(&form.path).replace('\\', "/"),
            branch: text(&form.branch),
            stored_url: text(&form.stored_url),
        };
        let snapshot = form.snapshot.clone();
        self.close_overlay(w, cx);
        self.dispatch_daily(DailyAction::Submodule { snapshot, request }, cx);
    }

    pub(super) fn submodule_dialog(
        &self,
        form: &Form,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let dirty = self.submodule_unsaved(form, cx);
        let enabled = self.daily_can_write()
            && self.active_worktree() == Some(form.snapshot.worktree())
            && form.ready(cx)
            && !dirty;
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .min_w_0()
            .child(
                elide(githalo::platform::path_text(&form.snapshot.worktree().root))
                    .text_color(rgb(theme().muted)),
            )
            .child(form.info());
        if let Err(error) = &form.snapshot.submodules {
            body = body.child(error.clone());
        } else if form.operation == Operation::Add {
            for (label, field) in [
                (tr!(SUBMODULE_URL), &form.url),
                (tr!(SUBMODULE_PATH), &form.path),
                (tr!(SUBMODULE_BRANCH), &form.branch),
                (tr!(SUBMODULE_STORED_URL), &form.stored_url),
            ] {
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(label)
                        .child(field.clone()),
                );
            }
        } else {
            let count = form.eligible().count();
            let mut list = div()
                .id("module-list")
                .flex()
                .flex_col()
                .gap(px(4.))
                .max_h((height * 0.4).max(px(100.)))
                .overflow_y_scroll()
                .track_scroll(&form.scroll)
                .tab_index(0)
                .key_context("RowList RowCheck")
                .on_action(
                    cx.listener(move |view, key: &super::list_keys::Move, _, cx| {
                        let Some(Overlay::Dialog(Dialog::Submodule(form))) = &mut view.overlay
                        else {
                            return;
                        };
                        let page = super::list_keys::scroll_page(&form.scroll);
                        if let Some(i) =
                            key.target(form.cursor, count + usize::from(count > 1), page)
                        {
                            form.cursor = Some(i);
                            form.scroll.scroll_to_item(i);
                            if *key == super::list_keys::Move::Toggle {
                                form.toggle_row(i, count, cx);
                            }
                            cx.notify();
                        }
                    }),
                );
            if count > 1 {
                list = list.child(
                    check(
                        "all-modules",
                        tr!(SUBMODULE_ALL),
                        form.selected.len() == count,
                        cx,
                        move |f, cx| f.toggle_row(0, count, cx),
                    )
                    .flex_shrink_0()
                    .when(form.cursor == Some(0), |r| r.bg(rgb(theme().active))),
                );
            }
            for (position, (i, module)) in form.eligible().enumerate() {
                let index = position + usize::from(count > 1);
                let selected = form.selected.contains(&i);
                let mut row = div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .when(form.cursor == Some(index), |r| r.bg(rgb(theme().active)))
                    .gap(px(4.))
                    .py(px(4.))
                    .child(check(
                        ("module", i),
                        module.path.clone(),
                        selected,
                        cx,
                        move |f, cx| f.toggle_row(index, count, cx),
                    ));
                let state = module.state_label();
                let details = format!("{} · {} · {}", state, &module.oid[..8], module.url);
                row = row.child(
                    div()
                        .id(("module-url", i))
                        .pl(px(24.))
                        .text_size(px(12.))
                        .text_color(rgb(theme().muted))
                        .tooltip(tooltip(details.clone()))
                        .child(elide(details)),
                );
                if let Some(local) = &module.local_url
                    && local != &module.url
                {
                    row = row.child(
                        div()
                            .pl(px(24.))
                            .text_size(px(12.))
                            .child(elide(format!("{} · {local}", tr!(SUBMODULE_LOCAL_URL)))),
                    );
                }
                list = list.child(row);
            }
            body = body.child(list);
            if form.operation == Operation::Initialize && form.selected.len() == 1 {
                body = body.child(tr!(SUBMODULE_OVERRIDE)).child(form.url.clone());
            }
            if matches!(
                form.operation,
                Operation::Initialize | Operation::Synchronize
            ) {
                body = body.child(
                    check(
                        "module-update",
                        tr!(SUBMODULE_UPDATE),
                        form.update,
                        cx,
                        |f, _| f.update = !f.update,
                    )
                    .tab_index(0),
                );
            }
        }
        if dirty {
            body = body.child(tr!(SUBMODULE_SAVE));
        }
        let label = if form.operation == Operation::Initialize && form.update {
            tr!(SUBMODULE_INIT_PULL)
        } else {
            form.operation.label()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(dialog_heading(format!(
                "{} · {}",
                tr!(SUBMODULE_TITLE),
                form.operation.label()
            )))
            .child(
                div()
                    .id("module-body")
                    .max_h((height - px(180.)).max(px(100.)))
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(self.review_buttons(
                "confirm-module",
                label,
                enabled,
                Self::submit_submodule,
                cx,
            ))
    }
}

fn check(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    cx: &mut Context<DesktopView>,
    toggle: impl Fn(&mut Form, &mut Context<DesktopView>) + 'static,
) -> gpui::Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .role(Role::CheckBox)
        .aria_label(label.clone())
        .aria_toggled(if on {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        })
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(8.))
        .py(px(4.))
        .child(admin::checkbox_mark(on))
        .child(elide(label))
        .on_click(cx.listener(move |view, _, _, cx| {
            if let Some(Overlay::Dialog(Dialog::Submodule(form))) = &mut view.overlay {
                toggle(form, cx);
                cx.notify();
            }
        }))
}

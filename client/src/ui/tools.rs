use super::{
    DesktopView, TextField,
    components::*,
    overlay::{Dialog, Overlay, dialog_heading},
};
use githalo::{
    i18n::msg,
    reviews::{Provider, Request, Review},
    tr,
    workflows::{Depth, Operation, Page},
    workspace::{RepoOpAction, RepoOpPreview},
    worktree::WorktreeTarget,
};
use gpui::{
    ClipboardItem, Context, Div, Entity, Pixels, Stateful, Window, div, prelude::*, px, rgb,
};

#[derive(Clone, Copy, PartialEq)]
enum ReviewAction {
    List,
    View,
    Checks,
    Create,
    Comment,
    Incoming,
    Outgoing,
    Diff,
    Fetch,
    DropLocal,
    Approve,
    Merge,
    Close,
    Inline,
}
impl ReviewAction {
    fn pins_head(self) -> bool {
        matches!(
            self,
            Self::Approve | Self::Merge | Self::Close | Self::Inline
        )
    }
    fn confirm(self) -> bool {
        self.pins_head() || matches!(self, Self::Comment | Self::Create | Self::DropLocal)
    }
}
pub(super) struct Form {
    target: WorktreeTarget,
    page: Page,
    selected: Option<String>,
    branch: Entity<TextField>,
    branches: Entity<TextField>,
    depth: Entity<TextField>,
    provider: Provider,
    project: Entity<TextField>,
    number: Entity<TextField>,
    source: Entity<TextField>,
    base: Entity<TextField>,
    title: Entity<TextField>,
    file: Entity<TextField>,
    line: Entity<TextField>,
    message: Entity<TextField>,
    confirm: Option<Review>,
    error: Option<String>,
}

fn form_mut(view: &mut DesktopView) -> Option<&mut Form> {
    match &mut view.overlay {
        Some(Overlay::Dialog(Dialog::Tools(f))) => Some(f),
        _ => None,
    }
}

impl DesktopView {
    pub(super) fn open_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let mut field = |key| cx.new(|cx| TextField::new(key, String::new(), false, cx));
        let form = Form {
            target: target.clone(),
            page: Page::Recovery,
            selected: None,
            branch: field(msg::TOOLS_BRANCH),
            branches: field(msg::TOOLS_BRANCHES),
            depth: field(msg::TOOLS_DEPTH),
            provider: Provider::GitHub,
            project: field(msg::TOOLS_PROJECT),
            number: field(msg::TOOLS_REQUEST),
            source: field(msg::TOOLS_SOURCE),
            base: field(msg::TOOLS_TARGET),
            title: field(msg::TOOLS_TITLE_FIELD),
            file: field(msg::TOOLS_FILE),
            line: field(msg::TOOLS_LINE),
            message: cx.new(|cx| TextField::multiline(msg::TOOLS_COMMENT, cx)),
            confirm: None,
            error: None,
        };
        for input in [
            &form.branch,
            &form.branches,
            &form.depth,
            &form.project,
            &form.source,
            &form.base,
            &form.title,
            &form.message,
            &form.file,
            &form.line,
            &form.number,
        ] {
            cx.subscribe(input, |view, _, _: &super::text_field::Changed, cx| {
                if let Some(f) = form_mut(view) {
                    f.confirm = None;
                    f.error = None;
                    cx.notify();
                }
            })
            .detach();
        }
        self.open_confirmation(Dialog::Tools(Box::new(form)), window, cx);
        self.dispatch_repo_op(RepoOpAction::LoadTools(target, Page::Recovery), cx);
    }

    fn tools_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.workspace.repo_ops.preparing {
            return;
        }
        let Some(form) = form_mut(self) else { return };
        form.page = page;
        form.selected = None;
        form.error = None;
        form.confirm = None;
        let target = form.target.clone();
        self.dispatch_repo_op(
            if page == Page::Reviews {
                RepoOpAction::CancelPreview
            } else {
                RepoOpAction::LoadTools(target, page)
            },
            cx,
        );
        cx.notify();
    }

    fn tool_button(
        &self,
        id: &'static str,
        label: &'static str,
        op: Option<Operation>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let ready = self.daily_can_write() && op.is_some();
        let serial = self.workspace.repo_ops.preview_id;
        command_button(id, label, false, ready).when(ready, |btn| {
            btn.on_click(cx.listener(move |view, _, window, cx| {
                if let Some(op) = op.clone()
                    && view.daily_can_write()
                    && view.workspace.repo_ops.preview_id == serial
                {
                    view.dispatch_repo_op(RepoOpAction::RunTool(serial, op), cx);
                    view.close_overlay(window, cx);
                }
            }))
        })
    }

    pub(super) fn tools_dialog(&self, f: &Form, height: Pixels, cx: &mut Context<Self>) -> Div {
        let state = &self.workspace.repo_ops;
        let current = self.active_worktree() == Some(&f.target);
        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .text_size(px(13.))
            .child(dialog_heading(tr!(TOOLS_TITLE)))
            .child(elide(
                githalo::platform::path_text(&f.target.root).to_string(),
            ))
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .children(
                        [
                            (Page::Recovery, tr!(TOOLS_REFLOG)),
                            (Page::Bisect, tr!(TOOLS_BISECT)),
                            (Page::Fetch, tr!(TOOLS_FETCH)),
                            (Page::Reviews, tr!(TOOLS_REVIEW)),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(i, (page, label))| {
                            command_button(
                                ("tools-tab", i),
                                label,
                                page == f.page,
                                !state.preparing,
                            )
                            .on_click(cx.listener(move |view, _, _, cx| view.tools_page(page, cx)))
                        }),
                    )
                    .child(div().flex_1())
                    .child(
                        command_button("tools-close", tr!(TOOLS_CLOSE), false, true).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    ),
            );
        if !current {
            return col.child(tr!(TOOLS_INVALID));
        }
        if state.preparing {
            return col.child(tr!(TOOLS_LOAD));
        }
        if let Some(error) = f.error.as_ref().or(state.error.as_ref()) {
            col = col.child(div().text_color(rgb(theme().error)).child(error.clone()));
        }
        if f.page == Page::Reviews {
            return col.child(self.reviews(f, height, cx));
        }
        let Some(RepoOpPreview::Tools(data)) = &state.preview else {
            return col;
        };
        if data.target != f.target || data.page != f.page {
            return col;
        }
        if data.offset > 0 || data.more {
            let serial = state.preview_id;
            col = col.child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(format!(
                        "{}–{}",
                        data.offset + 1,
                        data.offset + data.rows.len()
                    ))
                    .children(
                        [
                            (false, tr!(TOOLS_NEWER), data.offset > 0),
                            (true, tr!(TOOLS_OLDER), data.more),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(i, (next, label, enabled))| {
                            command_button(("page", i), label, false, enabled).when(enabled, |b| {
                                b.on_click(cx.listener(move |v, _, _, cx| {
                                    if let Some(form) = form_mut(v) {
                                        form.selected = None
                                    }
                                    v.dispatch_repo_op(RepoOpAction::ToolsPage(serial, next), cx);
                                }))
                            })
                        }),
                    ),
            );
        }
        let selected = f.selected.clone();
        match f.page {
            Page::Recovery => {
                if !data.saves.is_empty() {
                    col = col.child(tr!(TOOLS_PENDING));
                }
                for (i, save) in data.saves.iter().enumerate() {
                    let oid = save.oid.clone();
                    let serial = state.preview_id;
                    col = col.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(format!(
                                "{} · {} · {}",
                                save.operation,
                                &save.base[..10],
                                &oid[..10]
                            ))
                            .child(
                                command_button(
                                    ("restore-auto", i),
                                    tr!(TOOLS_RESTORE),
                                    true,
                                    self.daily_can_write() && !self.has_ongoing_operation(),
                                )
                                .on_click(cx.listener(
                                    move |v, _, w, cx| {
                                        if v.daily_can_write() && !v.has_ongoing_operation() {
                                            v.dispatch_repo_op(
                                                RepoOpAction::RunTool(
                                                    serial,
                                                    Operation::Restore(oid.clone()),
                                                ),
                                                cx,
                                            );
                                            v.close_overlay(w, cx);
                                        }
                                    },
                                )),
                            ),
                    );
                }
                col = col
                    .child(tr!(TOOLS_USE_BRANCH))
                    .child(f.branch.clone())
                    .child(
                        self.tool_button(
                            "recover",
                            tr!(TOOLS_RECOVER),
                            selected
                                .filter(|_| !f.branch.read(cx).text().trim().is_empty())
                                .map(|oid| Operation::Recover {
                                    oid,
                                    branch: f.branch.read(cx).text().trim().into(),
                                }),
                            cx,
                        ),
                    );
            }
            Page::Bisect => {
                col = col.child(format!("{} · {}", tr!(TOOLS_CURRENT), data.head));
                if let Some(found) = &data.found {
                    let id = found
                        .split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                    let candidate = id.clone();
                    col = col.child(self.tool_button(
                        "continue-bisect",
                        tr!(TOOLS_CONTINUE_SEARCH),
                        Some(Operation::Try(candidate)),
                        cx,
                    ));
                    col = col.child(tr!(TOOLS_FINISHED)).child(found.clone()).child(
                        command_button("copy-bad", tr!(TOOLS_COPY), false, true).on_click(
                            cx.listener(move |_, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(id.clone()))
                            }),
                        ),
                    );
                }
                if data.active {
                    col = col.child(
                        div()
                            .flex()
                            .gap(px(4.))
                            .child(self.tool_button(
                                "good",
                                tr!(TOOLS_GOOD),
                                Some(Operation::Good),
                                cx,
                            ))
                            .child(self.tool_button(
                                "bad",
                                tr!(TOOLS_BAD),
                                Some(Operation::Bad),
                                cx,
                            ))
                            .child(self.tool_button(
                                "skip",
                                tr!(TOOLS_SKIP),
                                Some(Operation::Skip),
                                cx,
                            ))
                            .child(self.tool_button(
                                "try",
                                tr!(TOOLS_TRY),
                                selected.map(Operation::Try),
                                cx,
                            ))
                            .child(self.tool_button(
                                "reset",
                                tr!(TOOLS_LEAVE),
                                Some(Operation::Reset),
                                cx,
                            )),
                    );
                } else {
                    col = col.child(tr!(TOOLS_GOOD_START)).child(self.tool_button(
                        "start",
                        tr!(TOOLS_START),
                        selected.filter(|id| id != &data.head).map(Operation::Start),
                        cx,
                    ));
                }
            }
            Page::Fetch => {
                let remote = selected.unwrap_or_default();
                let depth = f
                    .depth
                    .read(cx)
                    .text()
                    .trim()
                    .parse()
                    .ok()
                    .filter(|_| !remote.is_empty());
                let branches = f
                    .branches
                    .read(cx)
                    .text()
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                let fetch = |depth| Operation::Fetch {
                    remote: remote.clone(),
                    branches: branches.clone(),
                    depth,
                };
                let serial = state.preview_id;
                let query = remote.clone();
                col = col
                    .child(tr!(TOOLS_FETCH_HINT))
                    .child(
                        command_button("discover", tr!(TOOLS_DISCOVER), false, !query.is_empty())
                            .when(!query.is_empty(), |btn| {
                                btn.on_click(cx.listener(move |v, _, _, cx| {
                                    v.dispatch_repo_op(
                                        RepoOpAction::DiscoverBranches(serial, query.clone()),
                                        cx,
                                    );
                                }))
                            }),
                    )
                    .child(f.branches.clone())
                    .child(f.depth.clone())
                    .child(
                        div()
                            .flex()
                            .gap(px(4.))
                            .child(self.tool_button(
                                "fetch",
                                tr!(TOOLS_FETCH),
                                (!remote.is_empty()).then(|| fetch(Depth::Configured)),
                                cx,
                            ))
                            .child(self.tool_button(
                                "full",
                                tr!(TOOLS_FULL),
                                (!remote.is_empty()).then(|| fetch(Depth::Full)),
                                cx,
                            ))
                            .child(self.tool_button(
                                "depth",
                                tr!(TOOLS_SET),
                                depth.map(|n| fetch(Depth::Set(n))),
                                cx,
                            ))
                            .child(self.tool_button(
                                "deepen",
                                tr!(TOOLS_DEEPER),
                                depth.map(|n| fetch(Depth::Deepen(n))),
                                cx,
                            )),
                    );
                if let Some((name, available)) = &data.available
                    && name == &remote
                {
                    if available.is_empty() {
                        col = col.child(tr!(TOOLS_EMPTY));
                    }
                    let input = f.branches.clone();
                    col = col.child(
                        div()
                            .id("fetch-available")
                            .max_h(height * 0.2)
                            .overflow_y_scroll()
                            .children(available.iter().enumerate().map(|(i, branch)| {
                                let input = input.clone();
                                let branch = branch.clone();
                                let selected = branches.contains(&branch);
                                div()
                                    .id(("fetch-branch", i))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .cursor_pointer()
                                    .child(super::daily::check_indicator(selected))
                                    .child(branch.clone())
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        input.update(cx, |field, cx| {
                                            let mut names = field
                                                .text()
                                                .split_whitespace()
                                                .map(str::to_owned)
                                                .collect::<Vec<_>>();
                                            if names.contains(&branch) {
                                                names.retain(|n| n != &branch)
                                            } else {
                                                names.push(branch.clone())
                                            }
                                            field.set_text(names.join(" "), cx);
                                        });
                                    }))
                            })),
                    );
                }
            }
            Page::Reviews => unreachable!(),
        }
        if data.rows.is_empty() {
            return col.child(tr!(TOOLS_EMPTY));
        }
        col.child(
            div()
                .id("tool-list")
                .max_h(height * 0.42)
                .overflow_y_scroll()
                .children(data.rows.iter().enumerate().map(|(i, (id, text))| {
                    let selected = f.selected.as_ref() == Some(id);
                    let id = id.clone();
                    div()
                        .id(("tool-row", i))
                        .px(px(8.))
                        .py(px(4.))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(rgb(theme().accent_bg)))
                        .hover(|d| d.bg(rgb(theme().accent_bg)))
                        .child(elide(format!(
                            "{}  {text}",
                            id.get(..12)
                                .filter(|_| f.page != Page::Fetch)
                                .unwrap_or(&id)
                        )))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(form) = form_mut(v) {
                                if form.page == Page::Fetch && form.selected.as_ref() != Some(&id) {
                                    form.branches.update(cx, |input, cx| input.reset(cx));
                                }
                                form.selected = Some(id.clone());
                                cx.notify();
                            }
                        }))
                })),
        )
    }

    fn reviews(&self, f: &Form, height: Pixels, cx: &mut Context<Self>) -> Div {
        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div().flex().gap(px(4.)).children(
                    [
                        (Provider::GitHub, tr!(TOOLS_GITHUB)),
                        (Provider::GitLab, tr!(TOOLS_GITLAB)),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(i, (p, label))| {
                        command_button(("provider", i), label, f.provider == p, true).on_click(
                            cx.listener(move |v, _, _, cx| {
                                if let Some(form) = form_mut(v) {
                                    form.provider = p;
                                    form.confirm = None;
                                    form.error = None;
                                }
                                v.dispatch_repo_op(RepoOpAction::CancelPreview, cx);
                                cx.notify();
                            }),
                        )
                    }),
                ),
            )
            .child(f.project.clone())
            .child(f.number.clone())
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(div().flex_1().child(f.source.clone()))
                    .child(div().flex_1().child(f.base.clone())),
            )
            .child(f.title.clone())
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(div().flex_1().child(f.file.clone()))
                    .child(div().w(px(180.)).child(f.line.clone())),
            )
            .child(f.message.clone());
        col = col.child(
            div().flex().flex_wrap().gap(px(4.)).children(
                [
                    (ReviewAction::List, tr!(TOOLS_LIST)),
                    (ReviewAction::View, tr!(TOOLS_VIEW)),
                    (ReviewAction::Checks, tr!(TOOLS_CHECKS)),
                    (ReviewAction::Create, tr!(TOOLS_CREATE)),
                    (ReviewAction::Comment, tr!(TOOLS_POST)),
                    (ReviewAction::Incoming, tr!(TOOLS_INCOMING)),
                    (ReviewAction::Outgoing, tr!(TOOLS_OUTGOING)),
                    (ReviewAction::Diff, tr!(TOOLS_REVIEW_DIFF)),
                    (ReviewAction::Fetch, tr!(TOOLS_FETCH_REVIEW)),
                    (ReviewAction::DropLocal, tr!(TOOLS_DROP_PREVIEW)),
                    (ReviewAction::Approve, tr!(TOOLS_APPROVE)),
                    (ReviewAction::Merge, tr!(TOOLS_MERGE)),
                    (ReviewAction::Close, tr!(TOOLS_REJECT)),
                    (ReviewAction::Inline, tr!(TOOLS_INLINE)),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (action, label))| {
                    let confirming = f.confirm.as_ref().is_some_and(|r| {
                        matches!(
                            (&r.request, action),
                            (Request::Create { .. }, ReviewAction::Create)
                                | (Request::Comment(..), ReviewAction::Comment)
                                | (Request::DropLocal(_), ReviewAction::DropLocal)
                                | (Request::Approve(..), ReviewAction::Approve)
                                | (Request::Merge(..), ReviewAction::Merge)
                                | (Request::Close(..), ReviewAction::Close)
                                | (Request::Inline { .. }, ReviewAction::Inline)
                        )
                    });
                    command_button(
                        ("review", i),
                        if confirming {
                            format!("{} · {label}", tr!(TOOLS_CONFIRM))
                        } else {
                            label.to_owned()
                        },
                        confirming,
                        true,
                    )
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.submit_review(action, cx);
                        if matches!(action, ReviewAction::Fetch | ReviewAction::DropLocal)
                            && form_mut(v).is_some_and(|f| f.confirm.is_none() && f.error.is_none())
                        {
                            v.close_overlay(w, cx);
                        }
                    }))
                }),
            ),
        );
        if f.confirm.is_some() {
            col = col.child(tr!(TOOLS_PREVIEW));
        }
        if let Some(RepoOpPreview::Review(target, review, text)) = &self.workspace.repo_ops.preview
            && target == &f.target
            && review.provider == f.provider
        {
            col = col.child(
                div()
                    .id("reviews")
                    .max_h(height * 0.32)
                    .overflow_y_scroll()
                    .child(review.project.clone())
                    .when_some(text.details.as_ref(), |row, d| {
                        row.child(format!("#{} · {} · {}", d.number, d.branch, d.head))
                    })
                    .child(text.text.clone()),
            );
        }
        col
    }

    fn submit_review(&mut self, action: ReviewAction, cx: &mut Context<Self>) {
        if self.workspace.repo_ops.preparing {
            return;
        }
        let viewed = match &self.workspace.repo_ops.preview {
            Some(RepoOpPreview::Review(target, review, result)) => {
                result.details.as_ref().map(|d| {
                    (
                        target.clone(),
                        review.provider,
                        review.project.clone(),
                        d.number,
                        d.head.clone(),
                    )
                })
            }
            _ => None,
        };
        let Some(f) = form_mut(self) else { return };
        let text = |input: &Entity<TextField>| input.read(cx).text().trim().to_owned();
        let id = text(&f.number).parse().ok();
        let head = viewed
            .filter(|(target, provider, project, n, _)| {
                target == &f.target
                    && *provider == f.provider
                    && *project == text(&f.project)
                    && Some(*n) == id
            })
            .map(|v| v.4);
        if action.pins_head() && head.is_none() {
            f.error = Some(tr!(TOOLS_MISMATCH).into());
            cx.notify();
            return;
        }
        let request = match action {
            ReviewAction::List => Some(Request::List),
            ReviewAction::View => id.map(Request::View),
            ReviewAction::Checks => id.map(Request::Checks),
            ReviewAction::Create => Some(Request::Create {
                source: text(&f.source),
                target: text(&f.base),
                title: text(&f.title),
                message: text(&f.message),
            }),
            ReviewAction::Comment => id.map(|id| Request::Comment(id, text(&f.message))),
            ReviewAction::Incoming => Some(Request::Incoming),
            ReviewAction::Outgoing => Some(Request::Outgoing),
            ReviewAction::Diff => id.map(Request::Diff),
            ReviewAction::Fetch => id.map(Request::Fetch),
            ReviewAction::DropLocal => id.map(Request::DropLocal),
            ReviewAction::Approve => id.zip(head).map(|(n, h)| Request::Approve(n, h)),
            ReviewAction::Merge => id.zip(head).map(|(n, h)| Request::Merge(n, h)),
            ReviewAction::Close => id.zip(head).map(|(n, h)| Request::Close(n, h)),
            ReviewAction::Inline => {
                id.zip(head)
                    .zip(text(&f.line).parse().ok())
                    .map(|((number, head), line)| Request::Inline {
                        number,
                        head,
                        line,
                        path: text(&f.file),
                        message: text(&f.message),
                    })
            }
        };
        let Some(request) = request else {
            f.error = Some(tr!(TOOLS_INVALID).into());
            cx.notify();
            return;
        };
        let review = Review {
            provider: f.provider,
            project: text(&f.project),
            request,
        };
        f.error = None;
        if action.confirm() && f.confirm.as_ref() != Some(&review) {
            f.confirm = Some(review);
            cx.notify();
            return;
        }
        f.confirm = None;
        let target = f.target.clone();
        self.dispatch_repo_op(RepoOpAction::Review(target, review), cx);
    }
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "Requires a separate GPUI process on an interactive Windows desktop"]
fn native_workflow_pages_and_review_confirmation() {
    use githalo::workspace::Action;
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };
    let (_repo, target) = crate::ui::daily::tests::init_test_repo();
    let root = target.root;
    for args in [
        ["commit", "--allow-empty", "-m", "base"],
        ["remote", "add", "origin", "."],
    ] {
        assert!(
            std::process::Command::new("git")
                .current_dir(&root)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    let dir = tempfile::tempdir().unwrap();
    // Only run in an isolated test process.
    unsafe {
        std::env::set_var("GITHALO_DB", dir.path().join("tools.sqlite3"));
        std::env::set_var("GIT_CONFIG_GLOBAL", dir.path().join("global"));
    }
    let done = Arc::new(AtomicUsize::new(0));
    let finished = done.clone();
    gpui_platform::application().with_quit_mode(gpui::QuitMode::Explicit).run(move|cx|{
        crate::ui::bind_keys(cx);
        let opened=cx.open_window(crate::ui::detached::options("GitHalo · Tools".into(),None,cx),|w,cx|cx.new(|cx|DesktopView::new(w,Default::default(),None,cx)));
        let bg=cx.background_executor().clone();
        cx.spawn(async move|cx|{
            let handle=opened.await.unwrap();
            for _ in 0..300{
                bg.timer(Duration::from_millis(100)).await;
                handle.update(cx,|v,w,cx|{
                    let loaded=|page|matches!(&v.workspace.repo_ops.preview,Some(RepoOpPreview::Tools(data)) if data.page==page&&!data.rows.is_empty());
                    match finished.load(Ordering::Relaxed){
                        0 if v.workspace.ready=>v.dispatch(Action::AddRepo{path:root.clone(),group:None},cx),
                        1 if v.daily_can_write()&&v.active_branch_snapshot().is_some()=>v.open_tools(w,cx),
                        2 if loaded(Page::Recovery)=>v.tools_page(Page::Bisect,cx),
                        3 if loaded(Page::Bisect)=>v.tools_page(Page::Fetch,cx),
                        4 if loaded(Page::Fetch)=>v.tools_page(Page::Reviews,cx),
                        5=>{
                            let f=form_mut(v).unwrap();
                            assert_eq!(f.page,Page::Reviews);
                            f.project.update(cx,|field,cx|field.set_text("owner/repo".into(),cx));
                            f.number.update(cx,|field,cx|field.set_text("123".into(),cx));
                            f.message.update(cx,|field,cx|field.set_text("review".into(),cx));
                        }
                        6=>{
                            v.submit_review(ReviewAction::Comment,cx);
                            assert!(!v.workspace.repo_ops.preparing);
                            let f=form_mut(v).unwrap();
                            assert!(matches!(f.confirm.as_ref().map(|r|&r.request),Some(Request::Comment(..))));
                            f.message.update(cx,|field,cx|field.set_text("changed".into(),cx));
                        }
                        7=>{
                            assert!(form_mut(v).unwrap().confirm.is_none());
                            v.submit_review(ReviewAction::Merge,cx);
                            assert!(form_mut(v).unwrap().error.is_some());
                            assert!(!v.workspace.repo_ops.preparing);
                            v.close_overlay(w,cx);
                        }
                        _=>return,
                    }
                    finished.fetch_add(1,Ordering::Relaxed);
                }).unwrap();
                if finished.load(Ordering::Relaxed)==8{break}
            }
            cx.update(|cx|cx.quit());
        }).detach();
    });
    assert_eq!(done.load(Ordering::Relaxed), 8);
}

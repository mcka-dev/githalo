use super::*;
use githalo::repository_settings::{
    Changes,
    Key::{self, *},
    Settings, encoding_choices,
};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tab {
    User,
    Checkout,
    Pull,
    Push,
    Signing,
    Tags,
}
impl Tab {
    fn keys(self) -> &'static [Key] {
        match self {
            Self::User => &[Name, Email, Encoding],
            Self::Checkout => &[AutoStash, AutoStashUntracked, CheckoutAutoStash],
            Self::Pull => &[
                AutoFixup,
                Rebase,
                FastForward,
                Prune,
                FetchModules,
                UpdateModules,
            ],
            Self::Push => &[PushModules],
            Self::Signing => &[Format, Program, SigningKey, SignCommits, SignTags],
            Self::Tags => &[Groups, Singles],
        }
    }
}

pub(super) struct Form {
    target: WorktreeTarget,
    tab: Tab,
    settings: Option<Arc<Settings>>,
    fields: BTreeMap<Key, Entity<TextField>>,
    choices: Changes,
    reset: BTreeSet<Tab>,
    encoding_open: bool,
    remember: bool,
    pub(super) saving: bool,
    error: Option<String>,
}

pub(super) fn setting_checkbox(
    id: &'static str,
    label: &'static str,
    checked: bool,
) -> gpui::Stateful<Div> {
    let control = div()
        .id(id)
        .role(Role::CheckBox)
        .aria_label(label)
        .aria_toggled(if checked {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        })
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(8.))
        .cursor_pointer()
        .py(px(4.))
        .child(admin::checkbox_mark(checked))
        .child(label);
    #[cfg(all(test, windows))]
    let control = super::repo_tabs::native_test::track(control);
    control
}

impl Form {
    fn value(&self, key: Key, default: &'static str) -> &str {
        self.choices
            .get(&key)
            .map(String::as_str)
            .or_else(|| {
                self.settings
                    .as_ref()
                    .map(|s| s.value(key))
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(default)
    }

    fn changes(&self, cx: &App) -> Changes {
        let Some(settings) = &self.settings else {
            return Changes::new();
        };
        let mut changes = self.choices.clone();
        changes.retain(|&key, value| settings.value(key) != value);
        for (&key, field) in &self.fields {
            let text = field.read(cx).text().trim();
            if text != settings.value(key).trim() && (!text.is_empty() || settings.local(key)) {
                changes.insert(key, text.to_owned());
            }
        }
        for tab in &self.reset {
            for &key in tab.keys() {
                changes.remove(&key);
                if settings.local(key) {
                    changes.insert(key, String::new());
                }
            }
        }
        changes
    }

    fn check(
        &self,
        id: &'static str,
        label: &'static str,
        key: Option<Key>,
        default: bool,
        cx: &mut Context<DesktopView>,
    ) -> gpui::Stateful<Div> {
        let checked = key.map_or(self.remember, |k| {
            matches!(
                self.value(k, if default { "true" } else { "false" })
                    .to_ascii_lowercase()
                    .as_str(),
                "true" | "1" | "on" | "yes"
            )
        });
        setting_checkbox(id, label, checked).on_click(cx.listener(move |view, _, _, cx| {
            view.edit_config(cx, |form| {
                if let Some(key) = key {
                    form.choices.insert(key, (!checked).to_string());
                } else {
                    form.remember = !checked;
                }
            })
        }))
    }

    fn options(
        &self,
        key: Key,
        label: &'static str,
        default: &'static str,
        options: &[(&'static str, &'static str)],
        cx: &mut Context<DesktopView>,
    ) -> Div {
        let selected = self.value(key, default);
        let known = options.iter().any(|(value, _)| *value == selected);
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .when(!label.is_empty(), |d| d.child(label))
            .when(!known, |body| {
                body.child(
                    elide(format!("{} · {selected}", tr!(REPO_CONFIG_UNSUPPORTED)))
                        .text_color(rgb(theme().warning)),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(options.iter().map(|&(value, label)| {
                        let active = value == selected;
                        div()
                            .id((value, key as usize))
                            .role(Role::RadioButton)
                            .aria_label(label)
                            .aria_toggled(if active {
                                gpui::Toggled::True
                            } else {
                                gpui::Toggled::False
                            })
                            .tab_index(0)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(4.))
                            .selectable_button_feedback(active)
                            .child(admin::radio_dot(active))
                            .child(label)
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.edit_config(cx, |f| {
                                    f.choices.insert(key, value.into());
                                    f.encoding_open = false;
                                })
                            }))
                    })),
            )
    }

    fn body(
        &self,
        settings: &Settings,
        default_pull: PullStrategy,
        cx: &mut Context<DesktopView>,
    ) -> Div {
        let mut body = div().flex().flex_col().gap(px(12.)).py(px(4.));
        let field = |key: Key, label: &'static str| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(label)
                .child(self.fields[&key].clone())
        };
        let note = |label: &'static str| {
            div()
                .text_size(px(12.))
                .text_color(rgb(theme().muted))
                .child(label)
        };
        let tab = self.tab;
        let reset = self.reset.contains(&tab);
        if reset {
            body = body.child(tr!(REPO_CONFIG_CLEARED));
        } else {
            body = match tab {
                Tab::User => {
                    let selected = self.value(Encoding, "utf-8");
                    let title = encoding_choices()
                        .iter()
                        .find(|(k, _)| *k == selected)
                        .map_or(selected, |(_, l)| l);
                    body.child(field(Name, tr!(COMMIT_FORM_NAME)))
                        .child(field(Email, tr!(REPO_CONFIG_EMAIL)))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(tr!(REPO_CONFIG_ENCODING))
                                .child(
                                    text_button("repo-encoding", title.to_owned(), false)
                                        .child(icon(Icon::ChevronDown, theme().muted))
                                        .on_click(cx.listener(|v, _, _, cx| {
                                            v.edit_config(cx, |f| {
                                                f.encoding_open = !f.encoding_open
                                            })
                                        })),
                                ),
                        )
                        .when(self.encoding_open, |b| {
                            b.child(self.options(Encoding, "", "utf-8", encoding_choices(), cx))
                        })
                        .child(note(tr!(REPO_CONFIG_AUTO)))
                }
                Tab::Checkout => body
                    .child(self.check(
                        "repo-auto-stash",
                        tr!(REPO_AUTO_STASH),
                        Some(AutoStash),
                        false,
                        cx,
                    ))
                    .child(self.check(
                        "repo-auto-stash-untracked",
                        tr!(REPO_AUTO_STASH_UNTRACKED),
                        Some(AutoStashUntracked),
                        false,
                        cx,
                    ))
                    .child(note(tr!(REPO_AUTO_STASH_HINT)))
                    .child(self.check(
                        "repo-checkout-auto-stash",
                        tr!(REPO_CHECKOUT_ONLY),
                        Some(CheckoutAutoStash),
                        false,
                        cx,
                    ))
                    .child(note(tr!(REPO_CONFIG_CHECKOUT_AUTO_STASH))),
                Tab::Pull => {
                    let body = body.child(self.check(
                        "auto-fixup",
                        tr!(TOOLS_AUTO_FIXUP),
                        Some(AutoFixup),
                        false,
                        cx,
                    ));
                    let strategy = settings.strategy().unwrap_or(default_pull);
                    let current = match strategy {
                        PullStrategy::FastForwardOnly => "only",
                        PullStrategy::Merge => "false",
                        PullStrategy::Rebase => "true",
                    };
                    let mut row = div().flex().items_center().gap(px(4.));
                    let selected = if self.choices.get(&FastForward).is_some_and(|s| s == "only") {
                        "only"
                    } else {
                        self.choices.get(&Rebase).map_or(current, String::as_str)
                    };
                    for (value, strategy) in [
                        ("only", PullStrategy::FastForwardOnly),
                        ("false", PullStrategy::Merge),
                        ("true", PullStrategy::Rebase),
                    ] {
                        row = row.child(
                            admin::segmented_option_tab(value, strategy.label(), selected == value)
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.edit_config(cx, |f| {
                                        f.choices.insert(Rebase, (value == "true").to_string());
                                        f.choices.insert(
                                            FastForward,
                                            if value == "only" { "only" } else { "true" }.into(),
                                        );
                                    })
                                })),
                        );
                    }
                    body.child(tr!(REPO_CONFIG_STRATEGY))
                        .child(row)
                        .child(self.check(
                            "repo-prune",
                            tr!(REPO_CONFIG_PRUNE),
                            Some(Prune),
                            true,
                            cx,
                        ))
                        .child(self.options(
                            FetchModules,
                            tr!(REPO_CONFIG_FETCH_MODULES),
                            "false",
                            &[
                                ("false", tr!(REPO_CONFIG_NEVER)),
                                ("on-demand", tr!(REPO_CONFIG_DEMAND)),
                                ("true", tr!(REPO_CONFIG_ALWAYS)),
                            ],
                            cx,
                        ))
                        .child(self.options(
                            UpdateModules,
                            tr!(REPO_CONFIG_UPDATE_MODULES),
                            "no",
                            &[
                                ("no", tr!(REPO_CONFIG_IGNORE)),
                                ("update", tr!(REPO_CONFIG_UPDATE)),
                                ("init", tr!(REPO_CONFIG_INIT)),
                            ],
                            cx,
                        ))
                }
                Tab::Push => body.child(self.options(
                    PushModules,
                    tr!(REPO_CONFIG_PUSH_MODULES),
                    "no",
                    &[
                        ("no", tr!(REPO_CONFIG_IGNORE)),
                        ("check", tr!(REPO_CONFIG_CHECK)),
                        ("on-demand", tr!(REPO_CONFIG_FIRST)),
                    ],
                    cx,
                )),
                Tab::Signing => {
                    let mut row = div().flex().gap(px(4.));
                    for (id, label) in [("openpgp", "OpenPGP"), ("ssh", "SSH"), ("x509", "X.509")] {
                        row = row.child(
                            admin::segmented_option_tab(
                                id,
                                label,
                                self.value(Format, "openpgp") == id,
                            )
                            .on_click(cx.listener(
                                move |v, _, _, cx| {
                                    v.edit_config(cx, |f| {
                                        f.choices.insert(Format, id.into());
                                    })
                                },
                            )),
                        );
                    }
                    body.child(tr!(REPO_CONFIG_FORMAT))
                        .child(row)
                        .when(self.value(Format, "openpgp") == "openpgp", |b| {
                            b.child(field(Program, tr!(REPO_CONFIG_PROGRAM)))
                        })
                        .child(field(SigningKey, tr!(REPO_CONFIG_KEY)))
                        .child(self.check(
                            "repo-sign",
                            tr!(REPO_CONFIG_COMMITS),
                            Some(SignCommits),
                            false,
                            cx,
                        ))
                        .child(self.check(
                            "repo-sign-tags",
                            tr!(REPO_CONFIG_SIGN_TAGS),
                            Some(SignTags),
                            false,
                            cx,
                        ))
                        .child(note(tr!(REPO_CONFIG_SIGN_HINT)))
                }
                Tab::Tags => body
                    .child(field(Groups, tr!(REPO_CONFIG_GROUPS)))
                    .child(field(Singles, tr!(REPO_CONFIG_SINGLES)))
                    .child(note(tr!(REPO_CONFIG_PATTERN_HELP))),
            };
        }
        if tab != Tab::Checkout && tab.keys().iter().any(|&key| settings.local(key)) {
            body = body.child(
                text_button(
                    "repo-config-inherit",
                    if reset {
                        tr!(REPO_CONFIG_UNDO)
                    } else {
                        tr!(REPO_CONFIG_INHERIT)
                    },
                    false,
                )
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.edit_config(cx, |f| {
                        if !f.reset.remove(&tab) {
                            f.reset.insert(tab);
                        }
                    })
                })),
            );
        }
        body
    }
}

impl DesktopView {
    pub(super) fn open_repository_config(
        &mut self,
        id: WorktreeId,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = self.workspace.repo(id) else {
            return;
        };
        let target = repo.target.clone();
        let root = target.root.clone();
        let fields = BTreeMap::from(
            [
                (Name, msg::COMMIT_FORM_NAME),
                (Email, msg::REPO_CONFIG_EMAIL),
                (Program, msg::REPO_CONFIG_PROGRAM),
                (SigningKey, msg::REPO_CONFIG_KEY),
                (Groups, msg::REPO_CONFIG_GROUPS),
                (Singles, msg::REPO_CONFIG_SINGLES),
            ]
            .map(|(key, hint)| {
                (
                    key,
                    cx.new(|cx| TextField::new(hint, String::new(), false, cx)),
                )
            }),
        );
        let token = fields[&Name].entity_id();
        self.open_confirmation(
            Dialog::RepositoryConfig(Box::new(Form {
                target,
                tab: Tab::User,
                settings: None,
                fields,
                choices: Changes::new(),
                reset: BTreeSet::new(),
                encoding_open: false,
                remember: false,
                saving: false,
                error: None,
            })),
            w,
            cx,
        );
        let task = cx.background_spawn(async move { Settings::load(&root) });
        cx.spawn_in(w, async move |weak, cx| {
            let result = task.await;
            let _ = cx.update(|w, cx| {
                let _ = weak.update(cx, |v, cx| {
                    let Some(Overlay::Dialog(Dialog::RepositoryConfig(f))) = &mut v.overlay else {
                        return;
                    };
                    if f.fields[&Name].entity_id() != token {
                        return;
                    }
                    match result {
                        Ok(settings) => {
                            for (&key, field) in &f.fields {
                                field.update(cx, |input, cx| {
                                    input.restore_text(settings.value(key).to_owned(), cx)
                                });
                            }
                            f.settings = Some(Arc::new(settings));
                            f.fields[&Name].focus_handle(cx).focus(w, cx);
                        }
                        Err(e) => f.error = Some(e),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn edit_config(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Form)) {
        if let Some(Overlay::Dialog(Dialog::RepositoryConfig(form))) = &mut self.overlay
            && !form.saving
        {
            form.error = None;
            edit(form);
            cx.notify();
        }
    }

    fn save_repository_config(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::RepositoryConfig(f))) = &self.overlay else {
            return;
        };
        if f.saving
            || self
                .workspace
                .repo(f.target.id)
                .is_none_or(|repo| repo.target != f.target)
            || !self.repo_git_ready(f.target.id)
        {
            return;
        }
        let Some(settings) = f.settings.clone() else {
            return;
        };
        let changes = f.changes(cx);
        if changes.is_empty() {
            self.close_overlay(w, cx);
            return;
        }
        let remember = f.remember;
        let token = f.fields[&Name].entity_id();
        self.edit_config(cx, |form| form.saving = true);
        let task = cx.background_spawn(async move { settings.save(changes, remember) });
        cx.spawn_in(w, async move |weak, cx| {
            let result = task.await;
            let _ = cx.update(|w, cx| {
                let _ = weak.update(cx, |v, cx| {
                    let Some(Overlay::Dialog(Dialog::RepositoryConfig(f))) = &mut v.overlay else {
                        return;
                    };
                    if f.fields[&Name].entity_id() != token {
                        return;
                    }
                    f.saving = false;
                    match result {
                        Ok(()) => {
                            let refresh = remember || v.workspace.selected == Some(f.target.id);
                            v.close_overlay(w, cx);
                            if refresh {
                                v.dispatch(Action::RefreshActive, cx);
                            }
                            v.notice = Some(tr!(REPO_CONFIG_SAVED).into());
                        }
                        Err(e) => f.error = Some(e),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(super) fn repository_config_dialog(
        &self,
        f: &Form,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut tabs = div().flex().flex_wrap().gap(px(4.));
        for (tab, label) in [
            (Tab::User, tr!(REPO_CONFIG_USER)),
            (Tab::Checkout, tr!(BRANCH_MENU_CHECKOUT)),
            (Tab::Pull, tr!(WORKFLOW_PULL)),
            (Tab::Push, tr!(WORKFLOW_PUSH)),
            (Tab::Signing, tr!(UPDATE_SIGNING)),
            (Tab::Tags, tr!(REPO_CONFIG_TAGS)),
        ] {
            tabs = tabs.child(
                admin::segmented_option_tab(("repo-tab", tab as usize), label, f.tab == tab)
                    .flex_none()
                    .h(px(32.))
                    .px(px(12.))
                    .text_size(px(13.))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.edit_config(cx, |f| {
                            f.tab = tab;
                            f.encoding_open = false;
                        })
                    })),
            );
        }
        let usable = f.settings.is_some()
            && self.repo_git_ready(f.target.id)
            && self
                .workspace
                .repo(f.target.id)
                .is_some_and(|r| r.target == f.target);
        let mut dialog = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(dialog_heading(tr!(WORKFLOW_REPO_SETTINGS)))
            .child(
                elide(githalo::platform::path_text(&f.target.root))
                    .text_ellipsis_start()
                    .text_color(rgb(theme().muted))
                    .text_size(px(12.)),
            );
        if f.saving {
            return dialog.child(tr!(REPO_CONFIG_PENDING));
        }
        if let Some(settings) = &f.settings {
            dialog = dialog.child(tabs).child(
                div()
                    .id(("repo-config-body", f.tab as usize))
                    .h((height - px(312.)).clamp(px(96.), px(360.)))
                    .overflow_y_scroll()
                    .child(f.body(settings, self.default_pull_strategy, cx)),
            );
            if f.tab != Tab::Checkout {
                dialog = dialog.child(
                    div()
                        .border_t_1()
                        .border_color(rgb(theme().border))
                        .pt(px(8.))
                        .flex()
                        .flex_col()
                        .child(f.check("repo-remember", tr!(REPO_CONFIG_REMEMBER), None, false, cx))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(theme().muted))
                                .child(if f.remember {
                                    tr!(REPO_CONFIG_GLOBAL)
                                } else {
                                    tr!(REPO_CONFIG_LOCAL)
                                }),
                        ),
                );
            }
        } else if f.error.is_none() {
            dialog = dialog.child(tr!(COMMON_LOADING_ACTION));
        }
        dialog
            .when_some(f.error.clone(), |d, e| {
                d.child(
                    div()
                        .id("repo-settings-error")
                        .max_h(px(64.))
                        .overflow_y_scroll()
                        .text_color(rgb(theme().error))
                        .child(e),
                )
            })
            .child(self.review_buttons(
                "save-repo-config",
                tr!(COMMON_SAVE),
                usable,
                Self::save_repository_config,
                cx,
            ))
    }
}

use super::{
    DesktopView,
    components::*,
    overlay::{Dialog, dialog_heading},
};
use githalo::{
    git_env::{GitProbeResult, probe_git_executable},
    tr, tr_format,
    updater::git_windows::{self, Outcome, Version},
};
use gpui::{Context, Div, FontWeight, Role, div, prelude::*, px, rgb};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct GitUpdate {
    latest: Option<Version>,
    last_check: Option<Instant>,
    dismissed: Option<Version>,
    // Whether the pending executable probe should trigger a release check.
    requested: Option<Check>,
    checking: bool,
    installing: bool,
    message: Option<String>,
}

#[derive(Clone, Copy)]
enum Check {
    Automatic,
    Manual,
}

impl DesktopView {
    fn default_git(&self) -> Option<&GitProbeResult> {
        self.git_probe_cache.as_ref()?.as_ref().ok()
    }

    fn available_git(&self) -> Option<Version> {
        let current = Version::installed(self.default_git()?)?;
        self.git_update.latest.filter(|&latest| latest > current)
    }

    pub(super) fn maybe_check_git_update(&mut self, cx: &mut Context<Self>) {
        if self.auto_check_updates
            && self
                .git_update
                .last_check
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(86400))
        {
            self.request_git_check(Check::Automatic, cx);
        }
    }

    fn request_git_check(&mut self, check: Check, cx: &mut Context<Self>) {
        if self.git_update.checking
            || self.git_update.installing
            || self.git_update.requested.is_some()
        {
            return;
        }
        self.git_update.requested = Some(check);
        self.git_update.message = None;
        if matches!(check, Check::Manual) {
            self.git_update.dismissed = None;
        }
        if !self.git_probing {
            self.refresh_global_git_probe(cx);
        }
        cx.notify();
    }

    pub(super) fn git_update_probe_ready(&mut self, cx: &mut Context<Self>) {
        match self.git_update.requested.take() {
            None => return,
            Some(Check::Automatic) if !self.auto_check_updates => return,
            _ => {}
        }
        self.git_update.last_check = Some(Instant::now());
        if self.default_git().and_then(Version::installed).is_none() {
            return;
        }
        self.git_update.checking = true;
        let (tx, rx) = async_channel::bounded(1);
        let _ = std::thread::Builder::new()
            .name("git-windows-release".into())
            .spawn(move || {
                let _ = tx.send_blocking(git_windows::latest());
            });
        cx.spawn(async move |view, cx| {
            let result = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(tr!(UPDATER_UPDATE_CHECK_FAILED_UPDATER).into()));
            let _ = view.update(cx, |view, cx| {
                view.git_update.checking = false;
                match result {
                    Ok(version) => view.git_update.latest = Some(version),
                    Err(error) => {
                        view.git_update.latest = None;
                        view.git_update.message = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_git_update(&mut self, cx: &mut Context<Self>) {
        let Some(latest) = self.available_git() else {
            return;
        };
        let Some(info) = self.default_git().cloned() else {
            return;
        };
        if self.git_update.installing
            || self.git_update.checking
            || self.git_probing
            || self.workspace.has_active_writes()
            || !info.supports_windows_update
        {
            return;
        }
        let path = self.git_path.clone();
        let executable = info.executable.clone();
        self.git_update.installing = true;
        self.git_update.message = None;
        cx.notify();
        // The native prompt can remain open indefinitely. Keep the GPUI pool free.
        let (tx, rx) = async_channel::bounded(1);
        let _ = std::thread::Builder::new()
            .name("git-windows-update".into())
            .spawn(move || {
                let _ = tx.send_blocking(git_windows::launch(&info, latest));
            });
        cx.spawn(async move |view, cx| {
            let outcome = rx.recv().await.unwrap_or(Outcome::Failed);
            // Exit code 2 only means the installer was started. Wait for the
            // configured executable to actually report the new version.
            if outcome == Outcome::Started {
                for _ in 0..24 {
                    cx.background_executor().timer(Duration::from_secs(5)).await;
                    if view.update(cx, |v, _| v.git_path == path).ok() != Some(true) {
                        break;
                    }
                    let raw = executable.clone();
                    let result = cx
                        .background_spawn(async move { probe_git_executable(raw.to_str()?).ok() })
                        .await;
                    if result
                        .as_ref()
                        .and_then(Version::installed)
                        .is_some_and(|v| v >= latest)
                    {
                        let _ = view.update(cx, |v, cx| {
                            v.git_update.installing = false;
                            if v.git_path == path {
                                v.git_probe_cache = None;
                                v.refresh_global_git_probe(cx);
                                v.notice = Some(tr!(GFW_UPDATED).into());
                            }
                            cx.notify();
                        });
                        return;
                    }
                }
            }
            let _ = view.update(cx, |v, cx| {
                v.git_update.installing = false;
                if v.git_path == path {
                    let message = match outcome {
                        Outcome::Declined => tr!(GFW_DECLINED),
                        Outcome::Started => tr!(GFW_VERIFY),
                        Outcome::NoUpdate => tr!(GFW_NO_CHANGE),
                        Outcome::Manual => tr!(GFW_MANUAL),
                        Outcome::Failed => tr!(GFW_FAILED),
                    };
                    v.git_update.message = Some(message.into());
                    v.notice = Some(message.into());
                    v.refresh_global_git_probe(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn git_version_hint(&self, info: &GitProbeResult) -> Option<String> {
        let installed = Version::installed(info)?;
        let latest = self.git_update.latest?;
        Some(if installed < latest {
            tr_format!(GfwAvailable, latest)
        } else {
            tr_format!(GfwCurrent, latest)
        })
    }

    pub(super) fn git_update_pill(&self, cx: &mut Context<Self>) -> Option<Div> {
        let latest = self.available_git()?;
        if self.git_update.dismissed == Some(latest) {
            return None;
        }
        let label = if self.git_update.installing {
            tr!(GFW_RUNNING).to_owned()
        } else {
            tr_format!(GfwNotice, latest)
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .flex_shrink_0()
                .child(
                    div()
                        .id("git-update-notice")
                        .role(Role::Button)
                        .tab_index(0)
                        .aria_label(label.clone())
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .h(px(20.))
                        .px(px(8.))
                        .rounded(px(4.))
                        .bg(rgb(theme().brand_bg))
                        .text_color(rgb(theme().brand_text))
                        .button_feedback()
                        .child(icon_sized(Icon::DownloadTray, theme().brand_text, 12.))
                        .child(label)
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.open_confirmation(Dialog::GitWindowsUpdate, window, cx);
                        })),
                )
                .when(!self.git_update.installing, |row| {
                    row.child(
                        icon_button("dismiss-git-update", Icon::Close, tr!(WINDOW_DISMISS))
                            .size(px(16.))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.git_update.dismissed = Some(latest);
                                cx.notify();
                            })),
                    )
                }),
        )
    }

    pub(super) fn git_update_row(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let available = self.available_git().is_some();
        let supported = self
            .default_git()
            .is_some_and(|info| info.supports_windows_update);
        let busy = self.git_probing || self.git_update.checking || self.git_update.installing;
        let writing = self.workspace.has_active_writes();
        let summary = if self.git_update.installing {
            tr!(GFW_RUNNING).into()
        } else if busy {
            tr!(GFW_CHECKING).into()
        } else if let Some(info) = self.default_git() {
            self.git_version_hint(info).unwrap_or_else(|| {
                if Version::installed(info).is_some() {
                    tr!(GFW_CHECK_HINT)
                } else {
                    tr!(GFW_UNSUPPORTED)
                }
                .into()
            })
        } else if self.git_probe_cache.is_some() {
            tr!(GFW_UNSUPPORTED).into()
        } else {
            tr!(GFW_CHECK_HINT).into()
        };
        let hint = if !busy && available && !supported {
            Some(tr!(GFW_MANUAL))
        } else if !busy && available && writing {
            Some(tr!(GFW_BUSY))
        } else if let Some(message) = self.git_update.message.as_deref() {
            Some(message)
        } else {
            (!busy && available).then_some(tr!(GFW_WARNING))
        };
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(16.))
            .py(px(12.))
            .when(compact, |row| row.flex_col().items_start().px(px(0.)))
            .border_t_1()
            .border_color(rgb(theme().border))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .when(!compact, |col| {
                        col.flex_1().child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(tr!(GFW_TITLE)),
                        )
                    })
                    .when_some(
                        self.default_git().and_then(Version::installed),
                        |col, installed| {
                            col.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme().muted))
                                    .child(tr_format!(GfwInstalled, installed)),
                            )
                        },
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(if available {
                                theme().brand_text
                            } else {
                                theme().muted
                            }))
                            .child(summary),
                    )
                    .when_some(hint, |col, text| {
                        col.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(theme().warning))
                                .child(text.to_owned()),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(
                        command_button(
                            "check-git-update",
                            tr!(SETTINGS_CHECK_NOW_ACTION),
                            false,
                            !busy,
                        )
                        .on_click(
                            cx.listener(|v, _, _, cx| v.request_git_check(Check::Manual, cx)),
                        ),
                    )
                    .when(available && supported, |row| {
                        row.child(
                            command_button(
                                "install-git-update",
                                tr!(GFW_UPDATE),
                                true,
                                !busy && !writing,
                            )
                            .on_click(cx.listener(|v, _, _, cx| v.start_git_update(cx))),
                        )
                    })
                    .when(available || self.git_update.message.is_some(), |row| {
                        row.child(
                            text_button("git-release-notes", tr!(GFW_RELEASES), false)
                                .on_click(|_, _, cx| cx.open_url(git_windows::RELEASES)),
                        )
                    }),
            )
    }

    pub(super) fn git_update_dialog(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(dialog_heading(tr!(GFW_TITLE)))
            .when_some(self.default_git(), |col, info| {
                col.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(theme().muted))
                        .child(
                            githalo::platform::display_path(&info.executable)
                                .display()
                                .to_string(),
                        ),
                )
            })
            .child(self.git_update_row(true, cx))
            .child(
                div().flex().justify_end().child(
                    text_button("close-git-update", tr!(COMMON_CLOSE), false)
                        .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
                ),
            )
    }
}

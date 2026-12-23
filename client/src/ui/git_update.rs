use super::{DesktopView, admin::SettingsSection, components::*};
use githalo::{
    git_env::{GitProbeResult, probe_git_executable},
    tr, tr_format,
    updater::git_windows::{self, Outcome, Progress, Version},
};
use gpui::{
    Context, Div, FontWeight, PromptButton, PromptLevel, Role, Window, div, prelude::*, px, rgb,
};
use std::time::{Duration, Instant};

const CHECK_INTERVAL: Duration = Duration::from_secs(86_400);

#[derive(Default)]
pub(super) struct GitUpdate {
    latest: Option<Version>,
    last_check: Option<Instant>,
    dismissed: Option<Version>,
    // Whether the pending executable probe should trigger a release check.
    requested: Option<Check>,
    checking: bool,
    confirming: Option<ConfirmedInstall>,
    confirmed: Option<ConfirmedInstall>,
    progress: Option<InstallProgress>,
    message: Option<UpdateMessage>,
}

struct ConfirmedInstall {
    path: String,
    git: GitProbeResult,
    latest: Version,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    Automatic,
    Manual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VersionStatus {
    Unsupported,
    Outdated,
    UpToDate,
}

impl VersionStatus {
    fn classify(installed: Version, latest: Option<Version>) -> Option<Self> {
        if installed < Version::MINIMUM {
            return Some(Self::Unsupported);
        }
        // A successful local probe alone cannot establish that Git is current.
        Some(if installed < latest? {
            Self::Outdated
        } else {
            Self::UpToDate
        })
    }

    fn badge(self) -> Div {
        let t = theme();
        match self {
            Self::Unsupported => pill(
                tr!(GFW_STATUS_UNSUPPORTED),
                t.danger_bg,
                t.danger_border,
                t.error,
            ),
            Self::Outdated => pill(
                tr!(GFW_STATUS_OUTDATED),
                t.warn_bg,
                t.warn_border,
                t.warning,
            ),
            Self::UpToDate => pill(
                tr!(GFW_STATUS_CURRENT),
                t.success_bg,
                t.success_border,
                t.success,
            ),
        }
    }
}

struct GitUpdateRow<'a> {
    installed: Option<Version>,
    status: Option<VersionStatus>,
    summary: String,
    download_percent: Option<u8>,
    hint: Option<&'a str>,
    busy: bool,
    offer_install: bool,
    install_enabled: bool,
    show_configure: bool,
    manual_update: bool,
    show_releases: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InstallProgress {
    CheckingGit,
    Preparing,
    FetchingRelease(usize, usize),
    Connecting(usize, usize),
    Downloading(u8),
    VerifyingPackage,
    Installing,
    Verifying,
}

impl InstallProgress {
    fn label(self) -> String {
        match self {
            Self::CheckingGit => tr!(GFW_CHECKING_BEFORE_INSTALL).into(),
            Self::Preparing => tr!(GFW_PREPARING).into(),
            Self::FetchingRelease(attempt, total) => tr_format!(GfwFetchingRelease, attempt, total),
            Self::Connecting(attempt, total) => tr_format!(GfwConnecting, attempt, total),
            Self::Downloading(percent) => tr_format!(GfwDownloadProgress, percent),
            Self::VerifyingPackage => tr!(GFW_VERIFYING_PACKAGE).into(),
            Self::Installing => tr!(GFW_INSTALLING).into(),
            Self::Verifying => tr!(GFW_VERIFYING).into(),
        }
    }
}

enum InstallEvent {
    Progress(Progress),
    Finished(Outcome),
}

struct InstallCompletion {
    notice: String,
    probe_published: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum UpdateMessage {
    Updated,
    Cancelled,
    Error(String),
}

impl UpdateMessage {
    fn text(&self) -> &str {
        match self {
            Self::Updated => tr!(GFW_UPDATED),
            Self::Cancelled => tr!(GFW_CANCELLED),
            Self::Error(error) => error,
        }
    }
}

pub(super) fn version_warning(git: &GitProbeResult) -> Option<String> {
    let installed = Version::installed(git)?;
    (installed < Version::MINIMUM).then(|| {
        tr_format!(
            GfwVersionWarning,
            installed,
            minimum = Version::MINIMUM.base_version()
        )
    })
}

impl GitUpdate {
    pub(super) fn target_changed(&mut self) {
        self.message = None;
        self.dismissed = None;
    }

    pub(super) fn busy(&self) -> bool {
        self.confirming.is_some()
            || self.requested.is_some()
            || self.checking
            || self.progress.is_some()
    }

    fn available_version(&self, git: Option<&GitProbeResult>) -> Option<Version> {
        let current = Version::installed(git?)?;
        self.latest
            .filter(|&latest| latest >= Version::MINIMUM && latest > current)
    }

    fn install_offer(&self, git: Option<&GitProbeResult>) -> Option<Version> {
        self.available_version(git.filter(|info| info.supports_windows_update))
    }

    fn row<'a>(
        &'a self,
        probe: Option<&'a Result<GitProbeResult, String>>,
        probing: bool,
        writing: bool,
    ) -> GitUpdateRow<'a> {
        let git = probe.and_then(|result| result.as_ref().ok());
        let installed = git.and_then(Version::installed);
        let updating = self.busy();
        let busy = probing || updating;
        // Reopening Preferences refreshes git.exe. Keep the last result visible
        // while validating the cached version, but keep actions disabled.
        let show_checking =
            updating || (probing && (installed.is_none() || self.message.is_none()));
        let available = self.available_version(git).is_some();
        let offer_install = self.install_offer(git).is_some();
        let invalid = !busy && probe.is_some() && installed.is_none();
        let manual_update = !busy && available && !offer_install;
        let status = installed
            .filter(|_| !show_checking)
            .and_then(|current| VersionStatus::classify(current, self.latest));
        let summary = if let Some(progress) = self.progress {
            progress.label()
        } else if show_checking {
            tr!(GFW_CHECKING).into()
        } else if matches!(probe, Some(Err(_))) {
            tr!(GFW_UNAVAILABLE).into()
        } else if invalid {
            tr!(GFW_UNRECOGNIZED).into()
        } else if let Some(latest) = self.latest.filter(|_| installed.is_some()) {
            if available {
                tr_format!(GfwAvailable, latest)
            } else {
                tr_format!(GfwCurrent, latest)
            }
        } else if matches!(self.message, Some(UpdateMessage::Error(_))) {
            String::new()
        } else {
            tr!(GFW_CHECK_HINT).into()
        };
        let hint = if show_checking {
            None
        } else if let Some(Err(error)) = probe {
            Some(error.as_str())
        } else if invalid {
            None
        } else if let Some(message) = &self.message {
            Some(message.text())
        } else if manual_update {
            Some(tr!(GFW_MANUAL))
        } else if available && writing {
            Some(tr!(GFW_BUSY))
        } else {
            available.then_some(tr!(GFW_WARNING))
        };
        GitUpdateRow {
            installed,
            status,
            summary,
            download_percent: match self.progress {
                Some(InstallProgress::Downloading(percent)) => Some(percent),
                _ => None,
            },
            hint,
            busy,
            offer_install,
            install_enabled: offer_install && !busy && !writing,
            show_configure: invalid || manual_update,
            manual_update,
            show_releases: invalid
                || available
                || self.message.is_some()
                || status == Some(VersionStatus::Unsupported),
        }
    }

    fn minimum_warning(&self, git: Option<&GitProbeResult>) -> Option<String> {
        git.filter(|_| self.progress.is_none())
            .and_then(version_warning)
    }

    fn status_label(&self, available: Option<Version>) -> Option<String> {
        if let Some(progress) = self.progress {
            return Some(progress.label());
        }
        let latest = available.filter(|v| Some(*v) != self.dismissed)?;
        Some(tr_format!(GfwNotice, latest))
    }

    fn automatic_due(&self, enabled: bool, now: Instant) -> bool {
        enabled
            && !self.busy()
            && self
                .last_check
                .is_none_or(|last| now.saturating_duration_since(last) >= CHECK_INTERVAL)
    }

    fn begin_check(&mut self, check: Check) -> bool {
        if self.busy() {
            return false;
        }
        self.requested = Some(check);
        self.message = None;
        if check == Check::Manual {
            self.dismissed = None;
        }
        true
    }

    fn probe_completed(&mut self, enabled: bool, detected: bool, now: Instant) -> Option<Check> {
        if !detected && self.progress.is_none() {
            self.latest = None;
            self.message = None;
        }
        let check = self.requested.take()?;
        if check == Check::Automatic && !enabled {
            return None;
        }
        self.last_check = Some(now);
        self.checking = detected;
        detected.then_some(check)
    }

    fn finish_check(&mut self, check: Check, enabled: bool, result: Result<Version, String>) {
        self.checking = false;
        if check == Check::Automatic && !enabled {
            return;
        }
        match result {
            Ok(version) => self.latest = Some(version),
            Err(error) => {
                self.latest = None;
                self.message = Some(UpdateMessage::Error(error));
            }
        }
    }

    fn begin_confirmation(
        &mut self,
        path: &str,
        git: Option<&GitProbeResult>,
        probing: bool,
        writing: bool,
    ) -> Option<Version> {
        if self.busy() || probing || writing {
            return None;
        }
        let latest = self.install_offer(git)?;
        self.confirming = Some(ConfirmedInstall {
            path: path.to_owned(),
            git: git?.clone(),
            latest,
        });
        Some(latest)
    }

    fn answer_confirmation(&mut self, accepted: bool) -> bool {
        // Consume the prompt once, even when the user dismissed it.
        let Some(request) = self.confirming.take() else {
            return false;
        };
        if !accepted || !self.begin_install() {
            return false;
        }
        self.confirmed = Some(request);
        self.progress = Some(InstallProgress::CheckingGit);
        true
    }

    fn take_ready_install(
        &mut self,
        probing: bool,
        writing: bool,
        path: &str,
        git: Option<&GitProbeResult>,
    ) -> Option<ConfirmedInstall> {
        // Returning from the Windows prompt can start a fresh executable probe.
        // Keep consent until it completes, but never transfer it to a different Git.
        if probing {
            return None;
        }
        let request = self.confirmed.take()?;
        let reason = if request.path != path
            || git != Some(&request.git)
            || self.install_offer(git) != Some(request.latest)
        {
            tr!(GFW_TARGET_CHANGED)
        } else if writing {
            tr!(GFW_BUSY)
        } else {
            self.progress = Some(InstallProgress::Preparing);
            return Some(request);
        };
        self.progress = None;
        self.message = Some(UpdateMessage::Error(reason.into()));
        None
    }

    fn begin_install(&mut self) -> bool {
        if self.busy() {
            return false;
        }
        self.progress = Some(InstallProgress::Preparing);
        self.message = None;
        true
    }

    fn report_progress(&mut self, progress: Progress) {
        if self.progress.is_some() {
            self.progress = Some(match progress {
                Progress::FetchingRelease(attempt, total) => {
                    InstallProgress::FetchingRelease(attempt, total)
                }
                Progress::Connecting(attempt, total) => InstallProgress::Connecting(attempt, total),
                Progress::Downloading(percent) => InstallProgress::Downloading(percent),
                Progress::VerifyingPackage => InstallProgress::VerifyingPackage,
                Progress::Installing => InstallProgress::Installing,
            });
        }
    }

    fn finish_install(
        &mut self,
        outcome: Outcome,
        installed: Option<GitProbeResult>,
        latest: Version,
        cache: Option<&mut Option<Result<GitProbeResult, String>>>,
    ) -> InstallCompletion {
        self.progress = None;
        let installed_version = installed.as_ref().and_then(Version::installed);
        let message = install_result_message(outcome, installed_version, latest);
        let notice = message.text().to_owned();
        let mut probe_published = false;
        if let Some(cache) = cache {
            if message == UpdateMessage::Updated
                && let Some(installed) = installed
            {
                *cache = Some(Ok(installed));
                probe_published = true;
            }
            self.message = Some(message);
        }
        InstallCompletion {
            notice,
            probe_published,
        }
    }
}

impl DesktopView {
    fn default_git(&self) -> Option<&GitProbeResult> {
        self.git_probe_cache.as_ref()?.as_ref().ok()
    }

    fn available_git(&self) -> Option<Version> {
        self.git_update.available_version(self.default_git())
    }

    pub(super) fn maybe_check_git_update(&mut self, cx: &mut Context<Self>) {
        if self
            .git_update
            .automatic_due(self.auto_check_updates, Instant::now())
        {
            self.request_git_check(Check::Automatic, cx);
        }
    }

    pub(super) fn check_saved_git(&mut self, cx: &mut Context<Self>) {
        self.settings_section = SettingsSection::Updates;
        self.request_git_check(Check::Manual, cx);
    }

    fn request_git_check(&mut self, check: Check, cx: &mut Context<Self>) {
        if !self.git_update.begin_check(check) {
            return;
        }
        if !self.git_probing {
            self.refresh_global_git_probe(cx);
        }
        cx.notify();
    }

    pub(super) fn git_update_probe_ready(&mut self, cx: &mut Context<Self>) {
        self.start_confirmed_git_update(cx);
        let detected = self.default_git().and_then(Version::installed).is_some();
        let Some(check) =
            self.git_update
                .probe_completed(self.auto_check_updates, detected, Instant::now())
        else {
            return;
        };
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
                view.git_update
                    .finish_check(check, view.auto_check_updates, result);
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_git_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(latest) = self.git_update.begin_confirmation(
            &self.git_path,
            self.git_probe_cache.as_ref().and_then(|r| r.as_ref().ok()),
            self.git_probing,
            self.workspace.has_active_writes(),
        ) else {
            return;
        };
        cx.notify();
        let answer = window.prompt(
            PromptLevel::Warning,
            &tr_format!(GfwConfirm, latest),
            Some(tr!(GFW_WARNING)),
            &[
                PromptButton::cancel(tr!(COMMON_CANCEL)),
                PromptButton::ok(tr!(GFW_INSTALL)),
            ],
            cx,
        );
        cx.spawn(async move |view, cx| {
            let accepted = answer.await.ok() == Some(1);
            let _ = view.update(cx, |v, cx| {
                if v.git_update.answer_confirmation(accepted) {
                    v.start_confirmed_git_update(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_confirmed_git_update(&mut self, cx: &mut Context<Self>) {
        let Some(ConfirmedInstall {
            path,
            git: info,
            latest,
        }) = self.git_update.take_ready_install(
            self.git_probing,
            self.workspace.has_active_writes(),
            &self.git_path,
            self.git_probe_cache.as_ref().and_then(|r| r.as_ref().ok()),
        )
        else {
            return;
        };
        let executable = info.executable.clone();
        let is_system_default = info.is_system_default;
        cx.notify();
        // The native updater is a blocking process. Keep the GPUI pool free.
        let (tx, rx) = async_channel::bounded(8);
        let _ = std::thread::Builder::new()
            .name("git-windows-update".into())
            .spawn(move || {
                let outcome = git_windows::install(&info, latest, |progress| {
                    let _ = tx.send_blocking(InstallEvent::Progress(progress));
                });
                let _ = tx.send_blocking(InstallEvent::Finished(outcome));
            });
        cx.spawn(async move |view, cx| {
            let outcome = loop {
                match rx.recv().await {
                    Ok(InstallEvent::Progress(progress)) => {
                        if view
                            .update(cx, |v, cx| {
                                v.git_update.report_progress(progress);
                                cx.notify();
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                    Ok(InstallEvent::Finished(outcome)) => break outcome,
                    Err(_) => break Outcome::Failed(tr!(GFW_FAILED).into()),
                }
            };
            let installed = if outcome == Outcome::Installed {
                if view
                    .update(cx, |v, cx| {
                        v.git_update.progress = Some(InstallProgress::Verifying);
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
                cx.background_spawn(async move {
                    let mut installed = probe_git_executable(executable.to_str()?).ok()?;
                    installed.is_system_default = is_system_default;
                    Some(installed)
                })
                .await
            } else {
                None
            };
            let _ = view.update(cx, |v, cx| {
                let same_path = v.git_path == path;
                let refresh =
                    same_path && matches!(outcome, Outcome::Installed | Outcome::NoUpdate);
                let completion = v.git_update.finish_install(
                    outcome,
                    installed,
                    latest,
                    same_path.then_some(&mut v.git_probe_cache),
                );
                v.notice = Some(completion.notice);
                if completion.probe_published {
                    // A concurrent settings probe may still hold the old version.
                    v.git_probe_seq = v.git_probe_seq.wrapping_add(1);
                    v.git_probing = false;
                    v.refresh_git_path_preview(cx);
                    if let Some(probe) = v.default_git() {
                        v.watch_git_file(v.git_probe_seq, None, &probe.executable, cx);
                    }
                    v.git_access_changed(true, cx);
                } else if refresh {
                    v.refresh_global_git_probe(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn git_update_pill(&self, cx: &mut Context<Self>) -> Option<Div> {
        let progress = self.git_update.progress;
        let latest = self.available_git();
        let repo_warning = self
            .active_worktree()
            .filter(|_| progress.is_none())
            .and_then(|target| self.git_access.version_warning(&target.root));
        let scoped = repo_warning.is_some();
        let warning = repo_warning
            .map(|warning| tr_format!(GfwRepoWarning, warning))
            .or_else(|| self.git_update.minimum_warning(self.default_git()));
        let (bg, fg) = if warning.is_some() {
            (theme().warn_bg, theme().warning)
        } else {
            (theme().brand_bg, theme().brand_text)
        };
        let dismissible = latest.filter(|_| progress.is_none() && warning.is_none());
        let label = warning.or_else(|| self.git_update.status_label(latest))?;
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
                        .bg(rgb(bg))
                        .text_color(rgb(fg))
                        .button_feedback()
                        .child(icon_sized(Icon::DownloadToLine, fg, 12.))
                        .child(label)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if scoped {
                                // Updates operates on the default Git, never on a repo override.
                                cx.open_url(git_windows::DOWNLOAD_PAGE);
                                return;
                            }
                            view.settings_section = SettingsSection::Updates;
                            view.open_settings_dialog(window, cx);
                        })),
                )
                .when_some(dismissible, |row, latest| {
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

    pub(super) fn git_update_row(&self, cx: &mut Context<Self>) -> Div {
        let writing = self.workspace.has_active_writes();
        let state = self
            .git_update
            .row(self.git_probe_cache.as_ref(), self.git_probing, writing);
        div()
            .flex()
            .items_center()
            .when(state.manual_update, |row| row.flex_col().items_start())
            .gap(px(12.))
            .px(px(16.))
            .py(px(12.))
            .border_t_1()
            .border_color(rgb(theme().border))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .when(state.manual_update, |col| col.w_full())
                    .when(!state.manual_update, |col| col.flex_1())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(8.))
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(tr!(GFW_TITLE))
                            .when_some(state.status, |row, status| row.child(status.badge())),
                    )
                    .when_some(state.installed, |col, installed| {
                        col.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(theme().muted))
                                .child(tr_format!(GfwInstalled, installed)),
                        )
                    })
                    .when_some(
                        self.default_git().filter(|_| state.manual_update),
                        |col, git| {
                            let path = githalo::platform::display_path(&git.executable)
                                .display()
                                .to_string();
                            col.child(
                                elide(path.clone())
                                    .id("manual-git-path")
                                    .tooltip(tooltip(path))
                                    .text_size(px(11.))
                                    .text_color(rgb(theme().muted)),
                            )
                        },
                    )
                    .when(state.status == Some(VersionStatus::Unsupported), |col| {
                        col.child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(theme().error))
                                .child(tr_format!(
                                    GfwMinimum,
                                    minimum = Version::MINIMUM.base_version()
                                )),
                        )
                    })
                    .when(!state.summary.is_empty(), |col| {
                        col.child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(
                                    if state.show_configure && state.installed.is_none() {
                                        theme().error
                                    } else {
                                        theme().muted
                                    },
                                ))
                                .child(state.summary),
                        )
                    })
                    .when_some(state.download_percent, |col, percent| {
                        col.child(
                            div()
                                .h(px(4.))
                                .rounded(px(2.))
                                .bg(rgb(theme().border))
                                .child(
                                    div()
                                        .h_full()
                                        .rounded(px(2.))
                                        .bg(rgb(theme().brand))
                                        .w(gpui::relative(f32::from(percent) / 100.)),
                                ),
                        )
                    })
                    .when_some(state.hint, |col, text| {
                        col.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(match self.git_update.message {
                                    _ if state.show_configure && state.installed.is_none() => {
                                        theme().muted
                                    }
                                    Some(UpdateMessage::Error(_)) => theme().error,
                                    Some(UpdateMessage::Updated) => theme().success,
                                    Some(UpdateMessage::Cancelled) => theme().muted,
                                    _ => theme().warning,
                                }))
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
                            !state.busy,
                        )
                        .on_click(
                            cx.listener(|v, _, _, cx| v.request_git_check(Check::Manual, cx)),
                        ),
                    )
                    .when(state.manual_update, |row| {
                        row.child(
                            text_button("download-git", tr!(GFW_DOWNLOAD), true)
                                .on_click(|_, _, cx| cx.open_url(git_windows::DOWNLOAD_PAGE)),
                        )
                    })
                    .when(state.show_configure, |row| {
                        row.child(
                            text_button(
                                "configure-git-update",
                                tr!(SETTINGS_CONFIGURE_ACTION),
                                false,
                            )
                            .on_click(cx.listener(
                                |view, _, window, cx| {
                                    view.open_git_path_dialog(None, true, window, cx);
                                },
                            )),
                        )
                    })
                    .when(state.offer_install, |row| {
                        row.child(
                            command_button(
                                "install-git-update",
                                tr!(GFW_UPDATE),
                                true,
                                state.install_enabled,
                            )
                            .when(state.install_enabled, |button| {
                                button.on_click(
                                    cx.listener(|v, _, w, cx| v.confirm_git_update(w, cx)),
                                )
                            }),
                        )
                    })
                    .when(state.show_releases, |row| {
                        row.child(
                            text_button("git-release-notes", tr!(GFW_RELEASES), false)
                                .on_click(|_, _, cx| cx.open_url(git_windows::RELEASES)),
                        )
                    }),
            )
    }
}

fn install_result_message(
    outcome: Outcome,
    installed: Option<Version>,
    latest: Version,
) -> UpdateMessage {
    let error = match outcome {
        Outcome::Installed if installed.is_some_and(|v| v >= latest) => {
            return UpdateMessage::Updated;
        }
        Outcome::Cancelled => return UpdateMessage::Cancelled,
        Outcome::Installed => tr!(GFW_VERIFY).into(),
        Outcome::NoUpdate => tr!(GFW_NO_CHANGE).into(),
        Outcome::Manual => tr!(GFW_MANUAL).into(),
        Outcome::Failed(error) => error,
    };
    UpdateMessage::Error(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git_probe(version_line: &str) -> GitProbeResult {
        GitProbeResult {
            supports_windows_update: true,
            executable: Default::default(),
            version_line: version_line.to_owned(),
            is_system_default: true,
        }
    }

    fn version(version_line: &str) -> Version {
        Version::installed(&git_probe(version_line)).unwrap()
    }

    #[test]
    fn startup_and_path_selection_warn_below_the_floor_without_a_network_check() {
        let mut update = GitUpdate::default();
        let old = git_probe("git version 2.30.2.windows.1");
        assert_eq!(update.probe_completed(false, true, Instant::now()), None);
        assert!(!update.automatic_due(false, Instant::now()));
        let warning = version_warning(&old).unwrap();
        assert!(warning.contains("2.30.2.windows.1") && warning.contains("2.43.0"));
        assert_eq!(update.minimum_warning(Some(&old)), Some(warning));
        assert!(update.minimum_warning(None).is_none());
        for line in [
            "git version 2.43.0.windows.1",
            "git version 2.46.0.windows.1",
            "git version 2.30.2",
        ] {
            let git = git_probe(line);
            assert_eq!(version_warning(&git), None, "{line}");
            assert_eq!(update.minimum_warning(Some(&git)), None);
        }
        assert!(version_warning(&git_probe("git version 2.42.9.windows.99")).is_some());
    }

    #[test]
    fn verified_upgrade_clears_the_minimum_warning_from_the_live_cache() {
        for line in [
            "git version 2.43.0.windows.1",
            "git version 2.56.1.windows.2",
        ] {
            let old = git_probe("git version 2.30.2.windows.1");
            let new = git_probe(line);
            let latest = Version::installed(&new).unwrap();
            let mut cache = Some(Ok(old.clone()));
            let mut update = GitUpdate {
                latest: Some(latest),
                ..Default::default()
            };
            assert!(update.minimum_warning(Some(&old)).is_some());
            assert!(update.begin_install());
            update.report_progress(Progress::Installing);
            let result =
                update.finish_install(Outcome::Installed, Some(new), latest, Some(&mut cache));
            assert!(result.probe_published);
            let current = cache.as_ref().unwrap().as_ref().unwrap();
            assert_eq!(Version::installed(current), Some(latest));
            assert_eq!(update.minimum_warning(Some(current)), None);
            assert_eq!(
                update.status_label(update.available_version(Some(current))),
                None
            );
            let row = update.row(cache.as_ref(), false, false);
            assert_eq!(row.status, Some(VersionStatus::UpToDate));
            assert_eq!(row.hint, Some(tr!(GFW_UPDATED)));
        }
    }

    #[test]
    fn downgrading_after_a_verified_install_replaces_success_with_a_version_warning() {
        let old = git_probe("git version 2.42.9.windows.1");
        let mut update = started_update(&old);
        let latest = update.latest.unwrap();
        let mut cache = Some(Ok(old.clone()));
        update.finish_install(
            Outcome::Installed,
            Some(git_probe("git version 2.56.1.windows.2")),
            latest,
            Some(&mut cache),
        );
        assert_eq!(
            update.row(cache.as_ref(), false, false).hint,
            Some(tr!(GFW_UPDATED))
        );
        update.target_changed();
        let probe = Ok(old.clone());
        let row = update.row(Some(&probe), false, false);
        assert_eq!(row.status, Some(VersionStatus::Unsupported));
        assert_eq!(row.hint, Some(tr!(GFW_WARNING)));
        assert!(row.install_enabled);
        assert!(
            update
                .minimum_warning(Some(&old))
                .unwrap()
                .contains("2.43.0")
        );
    }

    #[test]
    fn manual_check_upgrades_unsupported_git_even_with_automatic_checks_disabled() {
        let old = git_probe("git version 2.30.2.windows.1");
        let latest = version("git version 2.56.1.windows.2");
        let mut update = GitUpdate::default();
        assert!(update.begin_check(Check::Manual));
        assert_eq!(
            update.probe_completed(false, true, Instant::now()),
            Some(Check::Manual)
        );
        update.finish_check(Check::Manual, false, Ok(latest));
        let mut cache = Some(Ok(old.clone()));
        let row = update.row(cache.as_ref(), false, false);
        assert_eq!(row.status, Some(VersionStatus::Unsupported));
        assert!(row.install_enabled && !row.manual_update);
        assert_eq!(
            update.begin_confirmation("", Some(&old), false, false),
            Some(latest)
        );
        assert!(update.answer_confirmation(true));
        let job = update
            .take_ready_install(false, false, "", Some(&old))
            .unwrap();
        assert_eq!(job.git, old);
        assert_eq!(job.latest, latest);
        assert_eq!(update.minimum_warning(Some(&old)), None);
        let installed = git_probe("git version 2.56.1.windows.2");
        update.finish_install(
            Outcome::Installed,
            Some(installed.clone()),
            latest,
            Some(&mut cache),
        );
        assert_eq!(update.minimum_warning(Some(&installed)), None);
        assert_eq!(
            update.row(cache.as_ref(), false, false).status,
            Some(VersionStatus::UpToDate)
        );
    }

    #[test]
    fn unsupported_bundled_git_offers_download_and_configuration_without_overwriting_it() {
        let mut git = git_probe("git version 2.30.2.windows.1");
        git.supports_windows_update = false;
        let probe = Ok(git.clone());
        let mut update = GitUpdate {
            latest: Some(version("git version 2.56.1.windows.2")),
            ..Default::default()
        };
        let row = update.row(Some(&probe), false, false);
        assert_eq!(row.status, Some(VersionStatus::Unsupported));
        assert!(row.manual_update && row.show_configure && row.show_releases);
        assert_eq!(row.hint, Some(tr!(GFW_MANUAL)));
        assert!(!row.offer_install && !row.install_enabled);
        assert_eq!(
            update.begin_confirmation("", Some(&git), false, false),
            None
        );
    }

    #[test]
    fn updates_distinguishes_the_minimum_from_the_latest_windows_build() {
        use VersionStatus::*;
        assert_eq!(Version::MINIMUM.base_version(), "2.43.0");
        let update = GitUpdate {
            latest: Some(version("git version 2.56.1.windows.10")),
            ..GitUpdate::default()
        };
        for (line, status, offer) in [
            ("git version 2.42.9.windows.99", Unsupported, true),
            ("git version 2.43.0.windows.1", Outdated, true),
            ("git version 2.46.1.windows.1", Outdated, true),
            ("git version 2.56.1.windows.2", Outdated, true),
            ("git version 2.56.1.windows.10", UpToDate, false),
            ("git version 2.56.2.windows.1", UpToDate, false),
        ] {
            let probe = Ok(git_probe(line));
            let row = update.row(Some(&probe), false, false);
            assert_eq!(row.status, Some(status), "{line}");
            assert_eq!(row.offer_install, offer, "{line}");
            assert_eq!(row.show_releases, offer, "{line}");
            assert!(!row.busy && !row.show_configure);
        }
    }

    #[test]
    fn the_minimum_is_known_offline_but_currency_requires_a_release_check() {
        let current = Ok(git_probe("git version 2.43.0.windows.1"));
        let old = Ok(git_probe("git version 2.42.0.windows.1"));
        let mut update = GitUpdate::default();
        assert_eq!(update.row(Some(&current), false, false).status, None);
        assert_eq!(
            update.row(Some(&old), false, false).status,
            Some(VersionStatus::Unsupported)
        );
        update.latest = Some(version("git version 2.43.0.windows.1"));
        assert_eq!(
            update.row(Some(&current), false, false).status,
            Some(VersionStatus::UpToDate)
        );
        assert!(update.begin_check(Check::Manual));
        assert_eq!(
            update.probe_completed(false, true, Instant::now()),
            Some(Check::Manual)
        );
        assert!(update.row(Some(&current), false, false).busy);
        update.finish_check(Check::Manual, false, Err("Offline".into()));
        let row = update.row(Some(&current), false, false);
        assert_eq!(row.status, None);
        assert_eq!(row.hint, Some("Offline"));
        assert!(!row.busy && !row.offer_install);
        let row = update.row(Some(&old), false, false);
        assert_eq!(row.status, Some(VersionStatus::Unsupported));
        assert!(row.show_releases && !row.offer_install);
    }

    #[test]
    fn failed_certificate_check_shows_the_reason_once_and_allows_retry() {
        let probe = Ok(git_probe("git version 2.46.0.windows.1"));
        let mut update = GitUpdate::default();
        let error = tr_format!(
            UpdaterUpdateCheckFailed,
            value = tr_format!(UpdaterTlsRevocationCheck, code = "0x80092012")
        );
        assert!(update.begin_check(Check::Manual));
        assert_eq!(
            update.probe_completed(false, true, Instant::now()),
            Some(Check::Manual)
        );
        update.finish_check(Check::Manual, false, Err(error.clone()));
        let row = update.row(Some(&probe), false, false);
        assert_eq!(row.hint, Some(error.as_str()));
        assert!(row.summary.is_empty());
        assert!(row.show_releases && !row.busy && !row.offer_install);
        assert!(row.status.is_none() && row.installed.is_some());
        assert!(update.begin_check(Check::Manual));
        let row = update.row(Some(&probe), false, false);
        assert!(row.busy && row.hint.is_none());
    }

    #[test]
    fn missing_git_clears_stale_results_skips_the_network_and_allows_rechecking() {
        let missing = Err(tr!(GIT_PATH_GIT_NOT_FOUND).to_owned());
        let latest = version("git version 2.56.1.windows.2");
        let mut update = GitUpdate {
            latest: Some(latest),
            message: Some(UpdateMessage::Updated),
            ..GitUpdate::default()
        };
        let now = Instant::now();
        assert!(update.begin_check(Check::Automatic));
        assert_eq!(update.probe_completed(true, false, now), None);
        assert!(!update.automatic_due(true, now));
        let row = update.row(Some(&missing), false, false);
        assert!(row.installed.is_none() && row.status.is_none());
        assert_eq!(row.summary, tr!(GFW_UNAVAILABLE));
        assert_eq!(row.hint, Some(tr!(GIT_PATH_GIT_NOT_FOUND)));
        assert!(row.show_configure && row.show_releases);
        assert!(!row.busy && !row.offer_install);
        assert_eq!(update.status_label(update.available_version(None)), None);

        assert!(update.begin_check(Check::Manual));
        assert_eq!(update.probe_completed(true, false, now), None);
        assert!(!update.busy());
        let restored = Ok(git_probe("git version 2.46.1.windows.1"));
        assert_eq!(update.row(Some(&restored), false, false).status, None);
        assert!(update.begin_check(Check::Manual));
        assert_eq!(update.probe_completed(true, true, now), Some(Check::Manual));
        update.finish_check(Check::Manual, true, Ok(latest));
        let row = update.row(Some(&restored), false, false);
        assert_eq!(row.status, Some(VersionStatus::Outdated));
        assert!(row.offer_install && !row.show_configure);
    }

    #[test]
    fn other_git_distributions_and_portable_copies_do_not_offer_setup() {
        let update = GitUpdate {
            latest: Some(version("git version 2.56.1.windows.2")),
            ..GitUpdate::default()
        };
        let other = Ok(git_probe("git version 2.47.0"));
        let row = update.row(Some(&other), false, false);
        assert_eq!(row.status, None);
        assert_eq!(row.summary, tr!(GFW_UNRECOGNIZED));
        assert!(row.show_configure && !row.offer_install);

        let mut portable = git_probe("git version 2.46.1.windows.1");
        portable.supports_windows_update = false;
        let probe = Ok(portable);
        let row = update.row(Some(&probe), false, false);
        assert_eq!(row.status, Some(VersionStatus::Outdated));
        assert_eq!(row.hint, Some(tr!(GFW_MANUAL)));
        assert!(row.show_releases && !row.offer_install);
    }

    #[test]
    fn automatic_check_runs_at_startup_and_after_the_daily_interval() {
        let now = Instant::now();
        let mut update = GitUpdate::default();
        assert!(!update.automatic_due(false, now));
        assert!(update.automatic_due(true, now));
        assert!(update.begin_check(Check::Automatic));
        assert!(!update.begin_check(Check::Manual));
        assert_eq!(
            update.probe_completed(true, true, now),
            Some(Check::Automatic)
        );
        assert!(!update.automatic_due(true, now + 2 * CHECK_INTERVAL));
        update.finish_check(Check::Automatic, true, Err("Network unavailable".into()));
        assert!(!update.busy());
        assert_eq!(
            update.message.as_ref().unwrap().text(),
            "Network unavailable"
        );
        assert!(!update.automatic_due(true, now + CHECK_INTERVAL - Duration::from_secs(1)));
        assert!(update.automatic_due(true, now + CHECK_INTERVAL));
    }

    #[test]
    fn disabling_automatic_checks_does_not_block_manual_checks() {
        let now = Instant::now();
        let mut update = GitUpdate::default();
        assert!(update.begin_check(Check::Automatic));
        assert_eq!(update.probe_completed(false, true, now), None);
        assert!(update.last_check.is_none());
        assert!(update.begin_check(Check::Manual));
        assert_eq!(
            update.probe_completed(false, true, now),
            Some(Check::Manual)
        );
        update.finish_check(Check::Manual, false, Err("Network unavailable".into()));
        assert_eq!(update.message.unwrap().text(), "Network unavailable");
    }

    #[test]
    fn only_a_verified_installation_is_successful() {
        let previous = version("git version 2.56.1.windows.1");
        let target = version("git version 2.56.1.windows.2");
        assert_eq!(
            install_result_message(Outcome::Installed, Some(target), target),
            UpdateMessage::Updated
        );
        assert_eq!(
            install_result_message(Outcome::Installed, Some(previous), target).text(),
            tr!(GFW_VERIFY)
        );
        assert_eq!(
            install_result_message(Outcome::Installed, None, target).text(),
            tr!(GFW_VERIFY)
        );
    }

    #[test]
    fn successful_install_publishes_version_and_removes_update_indicators() {
        let previous = git_probe("git version 2.56.1.windows.1");
        let installed = git_probe("git version 2.56.1.windows.2");
        let target = Version::installed(&installed).unwrap();
        let mut cache = Some(Ok(previous));
        let mut update = GitUpdate {
            latest: Some(target),
            ..GitUpdate::default()
        };
        let git = cache.as_ref().and_then(|result| result.as_ref().ok());
        assert_eq!(update.install_offer(git), Some(target));
        assert_eq!(
            update.status_label(update.available_version(git)),
            Some(tr_format!(GfwNotice, latest = target))
        );
        assert!(update.begin_install());
        update.report_progress(Progress::Installing);

        let completion = update.finish_install(
            Outcome::Installed,
            Some(installed.clone()),
            target,
            Some(&mut cache),
        );
        assert!(completion.probe_published);
        assert_eq!(completion.notice, tr!(GFW_UPDATED));
        assert_eq!(cache, Some(Ok(installed)));
        assert_eq!(update.progress, None);
        assert!(!update.busy());

        let git = cache.as_ref().and_then(|result| result.as_ref().ok());
        assert_eq!(git.and_then(Version::installed), Some(target));
        let row = update.row(cache.as_ref(), false, false);
        assert_eq!(row.status, Some(VersionStatus::UpToDate));
        assert_eq!(row.hint, Some(tr!(GFW_UPDATED)));
        assert!(!row.offer_install && !row.busy);
        assert_eq!(update.install_offer(git), None);
        assert_eq!(update.status_label(update.available_version(git)), None);
    }

    #[test]
    fn successful_setup_without_a_matching_version_keeps_the_update_offer() {
        let previous = git_probe("git version 2.56.1.windows.1");
        let target = version("git version 2.56.1.windows.2");
        let mut cache = Some(Ok(previous.clone()));
        let mut update = GitUpdate {
            latest: Some(target),
            ..GitUpdate::default()
        };
        assert!(update.begin_install());

        let completion =
            update.finish_install(Outcome::Installed, Some(previous), target, Some(&mut cache));
        assert!(!completion.probe_published);
        assert_eq!(completion.notice, tr!(GFW_VERIFY));
        assert_eq!(update.progress, None);
        let git = cache.as_ref().and_then(|result| result.as_ref().ok());
        assert_eq!(update.install_offer(git), Some(target));
        assert!(update.status_label(update.available_version(git)).is_some());
    }

    #[test]
    fn repeated_clicks_and_probe_callbacks_dispatch_only_one_install_job() {
        let git = git_probe("git version 2.46.0.windows.1");
        let probe = Ok(git.clone());
        let latest = version("git version 2.56.1.windows.2");
        let mut update = GitUpdate {
            latest: Some(latest),
            ..Default::default()
        };
        let click =
            |update: &mut GitUpdate| update.begin_confirmation("", Some(&git), false, false);
        assert_eq!(click(&mut update), Some(latest));
        assert!(update.row(Some(&probe), false, false).busy);
        assert_eq!(click(&mut update), None);
        assert!(!update.begin_check(Check::Automatic));
        assert!(
            update
                .take_ready_install(false, false, "", Some(&git))
                .is_none()
        );
        assert!(update.answer_confirmation(true));
        assert!(!update.answer_confirmation(true));
        assert!(
            update
                .take_ready_install(true, false, "", Some(&git))
                .is_none()
        );
        assert_eq!(click(&mut update), None);

        // Collect the jobs that would spawn the download and Setup worker.
        let mut jobs = Vec::new();
        jobs.extend(update.take_ready_install(false, false, "", Some(&git)));
        assert_eq!(jobs.len(), 1);
        for stage in [
            Progress::FetchingRelease(1, 3),
            Progress::Connecting(1, 3),
            Progress::Downloading(42),
            Progress::VerifyingPackage,
            Progress::Installing,
        ] {
            update.report_progress(stage);
            assert!(update.row(Some(&probe), false, false).busy);
            assert_eq!(click(&mut update), None);
            assert!(!update.answer_confirmation(true));
            jobs.extend(update.take_ready_install(false, false, "", Some(&git)));
        }
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].latest, latest);
        assert_eq!(jobs[0].git, git);
    }

    #[test]
    fn reopening_preferences_after_background_completion_keeps_the_outcome_and_clears_progress() {
        let old = git_probe("git version 2.46.0.windows.1");
        let new = git_probe("git version 2.56.1.windows.2");
        for (outcome, expected, success) in [
            (Outcome::Installed, tr!(GFW_UPDATED), true),
            (
                Outcome::Failed("Setup failed (4)".into()),
                "Setup failed (4)",
                false,
            ),
            (Outcome::Cancelled, tr!(GFW_CANCELLED), false),
        ] {
            let mut update = started_update(&old);
            let mut cache = Some(Ok(old.clone()));
            update.report_progress(Progress::Downloading(72));
            assert_eq!(
                update.row(cache.as_ref(), false, false).download_percent,
                Some(72)
            );
            // Preferences has been closed. Completion is delivered to the main view.
            update.report_progress(Progress::Installing);
            let completion = update.finish_install(
                outcome,
                success.then(|| new.clone()),
                update.latest.unwrap(),
                Some(&mut cache),
            );
            assert_eq!(completion.notice, expected);
            update.report_progress(Progress::Downloading(99));
            let current = if success { &new } else { &old };
            assert_eq!(cache.as_ref().unwrap().as_ref().unwrap(), current);
            for probing in [true, false] {
                if !probing {
                    assert_eq!(update.probe_completed(false, true, Instant::now()), None);
                }
                let row = update.row(cache.as_ref(), probing, false);
                assert_eq!(row.hint, Some(expected));
                assert_eq!(row.download_percent, None);
                assert_eq!(row.installed, Version::installed(current));
                assert_eq!(
                    row.status,
                    Some(if success {
                        VersionStatus::UpToDate
                    } else {
                        VersionStatus::Outdated
                    })
                );
                assert_eq!(row.busy, probing);
                assert_eq!(row.offer_install, !success);
                assert_eq!(row.install_enabled, !success && !probing);
            }
            assert_eq!(update.progress, None);
            assert_eq!(
                update
                    .status_label(update.available_version(Some(current)))
                    .is_none(),
                success
            );
            assert_eq!(
                update
                    .begin_confirmation("", Some(current), false, false)
                    .is_some(),
                !success
            );
        }
    }

    #[test]
    fn reopening_preferences_keeps_the_latest_download_percentage_and_blocks_reentry() {
        let git = git_probe("git version 2.46.0.windows.1");
        let probe = Ok(git.clone());
        let mut update = started_update(&git);
        update.report_progress(Progress::Downloading(23));
        assert_eq!(
            update.row(Some(&probe), false, false).download_percent,
            Some(23)
        );

        // The worker continues while the Preferences row is gone.
        update.report_progress(Progress::Downloading(67));
        let label = tr_format!(GfwDownloadProgress, percent = 67);
        assert_eq!(update.status_label(None).as_deref(), Some(label.as_str()));
        for probing in [true, false] {
            if !probing {
                assert_eq!(update.probe_completed(true, true, Instant::now()), None);
            }
            let reopened = update.row(Some(&probe), probing, false);
            assert_eq!(reopened.summary, label);
            assert_eq!(reopened.download_percent, Some(67));
            assert!(reopened.busy && reopened.offer_install && !reopened.install_enabled);
            assert!(!update.begin_check(Check::Manual));
            assert!(
                update
                    .begin_confirmation("", Some(&git), probing, false)
                    .is_none()
            );
            assert!(
                update
                    .take_ready_install(probing, false, "", Some(&git))
                    .is_none()
            );
        }
        update.report_progress(Progress::Downloading(81));
        assert_eq!(
            update.row(Some(&probe), false, false).download_percent,
            Some(81)
        );
    }

    #[test]
    fn reopening_preferences_during_setup_keeps_installing_even_if_git_temporarily_disappears() {
        let git = git_probe("git version 2.46.0.windows.1");
        let mut update = started_update(&git);
        update.report_progress(Progress::Downloading(100));
        assert_eq!(update.row(None, false, false).download_percent, Some(100));
        update.report_progress(Progress::Installing);

        // Opening Preferences on Updates probes git.exe, which Setup may be replacing.
        for probe in [Err("git.exe unavailable".into()), Ok(git.clone())] {
            let current = probe.as_ref().ok();
            assert!(
                update
                    .take_ready_install(false, false, "", current)
                    .is_none()
            );
            assert_eq!(
                update.probe_completed(true, current.is_some(), Instant::now()),
                None
            );
            let reopened = update.row(Some(&probe), false, false);
            assert_eq!(reopened.summary, tr!(GFW_INSTALLING));
            assert_eq!(reopened.download_percent, None);
            assert!(reopened.busy && !reopened.install_enabled && !reopened.show_configure);
            assert_eq!(reopened.offer_install, current.is_some());
            assert_eq!(reopened.hint, None);
            assert!(!update.begin_check(Check::Manual));
            assert!(
                update
                    .begin_confirmation("", current, false, false)
                    .is_none()
            );
        }
    }

    fn started_update(git: &GitProbeResult) -> GitUpdate {
        let latest = version("git version 2.56.1.windows.2");
        let mut update = GitUpdate {
            latest: Some(latest),
            ..Default::default()
        };
        assert_eq!(
            update.begin_confirmation("", Some(git), false, false),
            Some(latest)
        );
        assert!(update.answer_confirmation(true));
        assert!(
            update
                .take_ready_install(false, false, "", Some(git))
                .is_some()
        );
        update
    }

    #[test]
    fn dismissing_the_prompt_does_not_leave_an_install_queued() {
        let git = git_probe("git version 2.46.0.windows.1");
        let latest = version("git version 2.56.1.windows.2");
        let mut update = GitUpdate {
            latest: Some(latest),
            ..Default::default()
        };
        assert_eq!(
            update.begin_confirmation("", Some(&git), false, false),
            Some(latest)
        );
        assert!(!update.answer_confirmation(false));
        assert!(!update.busy());
        assert!(!update.answer_confirmation(true));
        assert!(
            update
                .take_ready_install(false, false, "", Some(&git))
                .is_none()
        );
        assert_eq!(
            update.begin_confirmation("", Some(&git), false, false),
            Some(latest)
        );
    }

    #[test]
    fn uac_cancellation_is_visible_and_requires_a_new_confirmation_to_retry() {
        let git = git_probe("git version 2.46.0.windows.1");
        let mut cache = Some(Ok(git.clone()));
        let mut update = started_update(&git);
        let latest = update.latest.unwrap();
        update.report_progress(Progress::Installing);
        let result = update.finish_install(Outcome::Cancelled, None, latest, Some(&mut cache));
        assert_eq!(result.notice, tr!(GFW_CANCELLED));
        assert!(!result.probe_published);
        update.report_progress(Progress::Installing);
        assert_eq!(update.progress, None);
        let row = update.row(cache.as_ref(), false, false);
        assert_eq!(row.hint, Some(tr!(GFW_CANCELLED)));
        assert_eq!(row.installed, Version::installed(&git));
        assert!(row.install_enabled);
        assert!(!update.answer_confirmation(true));
        assert!(
            update
                .take_ready_install(false, false, "", Some(&git))
                .is_none()
        );
        assert_eq!(
            update.begin_confirmation("", Some(&git), false, false),
            Some(latest)
        );
        assert!(update.answer_confirmation(true));
        assert!(update.message.is_none());
        assert!(
            update
                .take_ready_install(false, false, "", Some(&git))
                .is_some()
        );
        assert!(
            update
                .take_ready_install(false, false, "", Some(&git))
                .is_none()
        );
    }

    #[test]
    fn one_confirmation_starts_once_even_if_window_activation_rechecks_git() {
        let git = git_probe("git version 2.46.0.windows.1");
        let latest = version("git version 2.56.1.windows.2");
        for probing in [true, false] {
            let mut update = GitUpdate {
                latest: Some(latest),
                ..Default::default()
            };
            assert_eq!(
                update.begin_confirmation("", Some(&git), false, false),
                Some(latest)
            );
            assert!(update.answer_confirmation(true));
            if probing {
                assert!(
                    update
                        .take_ready_install(true, false, "", Some(&git))
                        .is_none()
                );
                assert!(update.busy());
                assert_eq!(
                    update.status_label(None).as_deref(),
                    Some(tr!(GFW_CHECKING_BEFORE_INSTALL))
                );
                assert!(!update.begin_check(Check::Automatic));
                assert!(!update.begin_install());
            }
            let request = update
                .take_ready_install(false, false, "", Some(&git))
                .unwrap();
            assert_eq!(request.git, git);
            assert_eq!(request.latest, latest);
            assert_eq!(update.progress, Some(InstallProgress::Preparing));
            assert!(
                update
                    .take_ready_install(false, false, "", Some(&git))
                    .is_none()
            );
        }
    }

    #[test]
    fn a_changed_target_or_active_write_stops_the_confirmed_install_with_a_reason() {
        let git = git_probe("git version 2.46.0.windows.1");
        let latest = version("git version 2.56.1.windows.2");
        let mut other = git.clone();
        other.executable = r"C:\Other\git.exe".into();
        for (writing, path, current, expected) in [
            (true, "", Some(&git), tr!(GFW_BUSY)),
            (false, "other", Some(&git), tr!(GFW_TARGET_CHANGED)),
            (false, "", Some(&other), tr!(GFW_TARGET_CHANGED)),
            (false, "", None, tr!(GFW_TARGET_CHANGED)),
        ] {
            let mut update = GitUpdate {
                latest: Some(latest),
                ..Default::default()
            };
            assert_eq!(
                update.begin_confirmation("", Some(&git), false, false),
                Some(latest)
            );
            assert!(update.answer_confirmation(true));
            assert!(
                update
                    .take_ready_install(false, writing, path, current)
                    .is_none()
            );
            assert!(!update.busy());
            assert_eq!(update.message.as_ref().unwrap().text(), expected);
            assert!(
                update
                    .take_ready_install(false, false, "", Some(&git))
                    .is_none()
            );
        }
    }

    #[test]
    fn installer_connection_attempts_and_certificate_error_are_visible_and_retryable() {
        let probe = Ok(git_probe("git version 2.46.0.windows.1"));
        let latest = version("git version 2.56.1.windows.2");
        let mut update = GitUpdate {
            latest: Some(latest),
            ..Default::default()
        };
        assert!(update.begin_install());
        for event in [
            Progress::FetchingRelease(1, 3),
            Progress::Connecting(1, 3),
            Progress::Downloading(28),
            Progress::Connecting(2, 3),
        ] {
            update.report_progress(event);
            let row = update.row(Some(&probe), false, false);
            assert!(row.busy);
            assert_eq!(Some(row.summary), update.status_label(None));
        }
        assert_eq!(update.progress, Some(InstallProgress::Connecting(2, 3)));
        let error = tr_format!(
            UpdaterPackageDownloadFailed,
            value = tr_format!(UpdaterTlsRevocationCheck, code = "0x80092012")
        );
        let mut cache = Some(probe);
        let result = update.finish_install(
            Outcome::Failed(error.clone()),
            None,
            latest,
            Some(&mut cache),
        );
        assert_eq!(result.notice, error);
        let row = update.row(cache.as_ref(), false, false);
        assert_eq!(row.hint, Some(error.as_str()));
        assert!(!row.busy && row.offer_install);
        assert!(update.begin_install());
        assert!(update.message.is_none());
    }

    #[test]
    fn download_error_clears_progress_and_retry_starts_fresh() {
        let target = version("git version 2.56.1.windows.2");
        let mut update = GitUpdate {
            latest: Some(target),
            ..GitUpdate::default()
        };
        assert!(update.begin_install());
        update.report_progress(Progress::Downloading(48));
        assert_eq!(update.progress, Some(InstallProgress::Downloading(48)));
        assert!(!update.begin_install());

        assert_eq!(
            update
                .finish_install(
                    Outcome::Failed("Download failed".into()),
                    None,
                    target,
                    None
                )
                .notice,
            "Download failed"
        );
        update.report_progress(Progress::Downloading(49));
        assert_eq!(update.progress, None);
        assert!(!update.busy());
        assert_eq!(update.latest, Some(target));
        assert!(update.begin_install());
        assert_eq!(update.progress, Some(InstallProgress::Preparing));
        assert!(update.message.is_none());
        update.report_progress(Progress::Downloading(2));
        assert_eq!(update.progress, Some(InstallProgress::Downloading(2)));
    }

    #[test]
    fn setup_error_shows_the_reason_clears_progress_and_allows_retry() {
        let previous = git_probe("git version 2.56.1.windows.1");
        let target = version("git version 2.56.1.windows.2");
        let mut cache = Some(Ok(previous.clone()));
        let mut update = GitUpdate {
            latest: Some(target),
            ..GitUpdate::default()
        };
        assert!(update.begin_install());
        update.report_progress(Progress::Installing);
        assert_eq!(update.progress, Some(InstallProgress::Installing));
        assert!(update.busy());

        let error = tr_format!(
            GfwSetupExitFailed,
            code = 4,
            reason = tr!(GFW_SETUP_EXIT_INSTALLATION)
        );
        let completion = update.finish_install(
            Outcome::Failed(error.clone()),
            None,
            target,
            Some(&mut cache),
        );
        assert_eq!(completion.notice, error);
        assert!(!completion.probe_published);
        assert_eq!(update.message, Some(UpdateMessage::Error(error)));
        assert_eq!(update.progress, None);
        assert_eq!(cache, Some(Ok(previous)));
        assert!(!update.busy());
        let git = cache.as_ref().and_then(|result| result.as_ref().ok());
        assert_eq!(update.install_offer(git), Some(target));
        assert_eq!(
            update.status_label(update.available_version(git)),
            Some(tr_format!(GfwNotice, latest = target))
        );

        assert!(update.begin_install());
        assert_eq!(update.progress, Some(InstallProgress::Preparing));
        assert!(update.message.is_none());
    }

    #[test]
    fn setup_cancellation_automatically_clears_progress_and_allows_retry() {
        let target = version("git version 2.56.1.windows.2");
        let mut cache = Some(Ok(git_probe("git version 2.56.1.windows.1")));
        let mut update = GitUpdate {
            latest: Some(target),
            ..GitUpdate::default()
        };
        assert!(update.begin_install());
        update.report_progress(Progress::Installing);
        assert_eq!(update.progress, Some(InstallProgress::Installing));
        assert!(!update.begin_install());

        assert_eq!(
            update
                .finish_install(Outcome::Cancelled, None, target, Some(&mut cache))
                .notice,
            tr!(GFW_CANCELLED),
        );
        assert_eq!(update.progress, None);
        assert!(!update.busy());
        assert_eq!(update.latest, Some(target));
        assert!(update.begin_install());
        assert!(update.message.is_none());
        update.report_progress(Progress::Installing);
        assert_eq!(
            update
                .finish_install(
                    Outcome::Installed,
                    Some(git_probe("git version 2.56.1.windows.2")),
                    target,
                    Some(&mut cache)
                )
                .notice,
            tr!(GFW_UPDATED),
        );
        assert!(!update.busy());
    }
}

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
    progress: Option<InstallProgress>,
    message: Option<UpdateMessage>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    Automatic,
    Manual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InstallProgress {
    Preparing,
    Downloading(u8),
    VerifyingPackage,
    Installing,
    Verifying,
}

impl InstallProgress {
    fn label(self) -> String {
        match self {
            Self::Preparing => tr!(GFW_PREPARING).into(),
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

impl GitUpdate {
    fn busy(&self) -> bool {
        self.requested.is_some() || self.checking || self.progress.is_some()
    }

    fn available_version(&self, git: Option<&GitProbeResult>) -> Option<Version> {
        let current = Version::installed(git?)?;
        self.latest.filter(|&latest| latest > current)
    }

    fn install_offer(&self, git: Option<&GitProbeResult>) -> Option<Version> {
        self.available_version(git.filter(|info| info.supports_windows_update))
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

    fn probe_completed(&mut self, enabled: bool, supported: bool, now: Instant) -> Option<Check> {
        let check = self.requested.take()?;
        if check == Check::Automatic && !enabled {
            return None;
        }
        self.last_check = Some(now);
        self.checking = supported;
        supported.then_some(check)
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
        let supported = self.default_git().and_then(Version::installed).is_some();
        let Some(check) =
            self.git_update
                .probe_completed(self.auto_check_updates, supported, Instant::now())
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

    fn confirm_git_update(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(latest) = self.available_git() else {
            return;
        };
        let path = self.git_path.clone();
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
            if answer.await.ok() == Some(1) {
                let _ = view.update(cx, |v, cx| {
                    if v.git_path == path && v.available_git() == Some(latest) {
                        v.start_git_update(cx);
                    }
                });
            }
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
        if self.git_probing
            || self.workspace.has_active_writes()
            || !info.supports_windows_update
            || !self.git_update.begin_install()
        {
            return;
        }
        let path = self.git_path.clone();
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
                } else if refresh {
                    v.refresh_global_git_probe(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn git_version_hint(&self, info: &GitProbeResult) -> Option<String> {
        let installed = Version::installed(info)?;
        let latest = self.git_update.latest?;
        Some(if installed < latest {
            tr_format!(GfwAvailable, latest)
        } else {
            tr_format!(GfwCurrent, latest)
        })
    }

    pub(super) fn git_update_pill(&self, cx: &mut Context<Self>) -> Option<Div> {
        let progress = self.git_update.progress;
        let latest = self.available_git();
        let label = self.git_update.status_label(latest)?;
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
                            view.settings_section = SettingsSection::Updates;
                            view.open_settings_dialog(window, cx);
                        })),
                )
                .when_some(latest.filter(|_| progress.is_none()), |row, latest| {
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
        let available = self.available_git().is_some();
        let offer_install = self.git_update.install_offer(self.default_git()).is_some();
        let supported = self
            .default_git()
            .is_some_and(|info| info.supports_windows_update);
        let progress = self.git_update.progress;
        let busy = self.git_probing || self.git_update.busy();
        let writing = self.workspace.has_active_writes();
        let summary = if let Some(progress) = progress {
            progress.label()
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
        let hint = if let Some(message) = &self.git_update.message {
            Some(message.text())
        } else if !busy && available && !supported {
            Some(tr!(GFW_MANUAL))
        } else if !busy && available && writing {
            Some(tr!(GFW_BUSY))
        } else {
            (!busy && available).then_some(tr!(GFW_WARNING))
        };
        div()
            .flex()
            .items_center()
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
                    .flex_1()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(tr!(GFW_TITLE)),
                    )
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
                    .when_some(
                        match progress {
                            Some(InstallProgress::Downloading(percent)) => Some(percent),
                            _ => None,
                        },
                        |col, percent| {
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
                        },
                    )
                    .when_some(hint, |col, text| {
                        col.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(match self.git_update.message {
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
                            !busy,
                        )
                        .on_click(
                            cx.listener(|v, _, _, cx| v.request_git_check(Check::Manual, cx)),
                        ),
                    )
                    .when(offer_install, |row| {
                        row.child(
                            command_button(
                                "install-git-update",
                                tr!(GFW_UPDATE),
                                true,
                                !busy && !writing,
                            )
                            .on_click(cx.listener(|v, _, w, cx| v.confirm_git_update(w, cx))),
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

//! Keep the process-global locale in its own test binary so this test cannot
//! race with the rest of the suite, including tests that run Git workers.
use githalo::history_ops::{self, ResetMode};
use githalo::i18n::{GROUP_NAME, LanguagePreference, Locale, apply_preference, current_locale};
use githalo::merge_ops::MergeMode;
use githalo::registry::Registry;
use githalo::workspace::{GroupView, RepoRow, Workspace};
use githalo::worktree::{SyncStatus, WorktreeId, WorktreeTarget};
use githalo::{cherry_pick, diff_apply, git, rebase_ops, tr, tr_format};

#[test]
fn nested_discovery_uses_the_same_action_in_the_banner_and_status_hint() {
    let locale = Locale::EnUs;
    let action = tr!(SIDEBAR_ADD_REPOS_ACTION, locale);
    assert_eq!(action, "Add Repos…");
    let name = "Проект A";
    for (count, noun, pronoun, tooltip_start) in [
        (1, "repository", "it", "Add the detected repository"),
        (3, "repositories", "them", "Add detected repositories"),
    ] {
        let banner = tr_format!(in locale, SidebarNestedReposDetected, count);
        assert_eq!(banner, format!("{count} nested {noun} detected"));
        assert_eq!(
            tr_format!(in locale, SidebarNestedDetectionHint, count, name, action),
            format!("{banner} in “{name}”. Click “{action}” to review {pronoun}.")
        );
        assert_eq!(
            tr_format!(in locale, SidebarAddReposTooltip, count),
            format!(
                "{tooltip_start} to GitHalo for independent management. No files or Git configuration will be modified."
            )
        );
    }
}

#[test]
fn nested_dialog_distinguishes_detected_and_selected_counts() {
    let locale = Locale::EnUs;
    for (total, noun) in [(1, "Repository"), (2, "Repositories")] {
        assert_eq!(
            tr_format!(in locale, DialogAddNestedRepositories, total),
            format!("Add Nested {noun}")
        );
        assert_eq!(
            tr_format!(in locale, UiNestedIgnoreDetected, count = total),
            format!("Ignore Detected {noun}")
        );
        assert_eq!(
            tr_format!(in locale, UiNestedGitRepositoriesFound, total, folder_name = "Folder"),
            format!("{total} Git {noun} Found in “Folder”")
        );
        for selected_count in 0..=total {
            assert_eq!(
                tr_format!(in locale, UiNestedAddSelected, selected_count),
                format!("Add Selected ({selected_count})")
            );
        }
    }
}

#[test]
fn legacy_languages_fall_back_to_english_for_commit_previews_groups_and_access_errors() {
    assert_eq!(current_locale(), Locale::EnUs);
    assert_eq!(GROUP_NAME.get(), "Group name");
    for unsupported in ["", "unknown", "qaa-ZZ", "C", "POSIX"] {
        assert_eq!(
            LanguagePreference::from_key(unsupported),
            LanguagePreference::EnUs
        );
    }
    assert_eq!(
        LanguagePreference::from_key("system"),
        LanguagePreference::System
    );
    assert_eq!(tr_format!(DiffCount, diff_count = 1), "1 difference");
    assert_eq!(tr_format!(DiffCount, diff_count = 0), "0 differences");
    assert_eq!(
        tr_format!(in Locale::EnUs, DiffCount, diff_count = 2),
        "2 differences"
    );
    let dir = tempfile::tempdir().unwrap();
    let mut registry = Registry::open(&dir.path().join("workspace.sqlite3")).unwrap();
    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: dir.path().join("中文路径"),
        path_revision: 1,
    };
    let (mut workspace, _updates) = Workspace::new(dir.path().join("test.sqlite3"));
    for id in [None, Some(registry.create_group("未分组").unwrap())] {
        workspace.groups.push(GroupView {
            id,
            name: "未分组".into(),
            expanded: true,
            members: vec![target.id],
        });
    }
    workspace.repos.push(RepoRow::test_with_status(
        target.clone(),
        SyncStatus::DetachedHead {
            head_oid: "ab".repeat(20),
        },
    ));
    let diff = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new\n";
    let preview = format!("{diff}\n… Large diff. Showing only the first 512 KiB …");

    for language in [
        LanguagePreference::EnUs,
        LanguagePreference::from_key("zh-CN"),
        LanguagePreference::System,
    ] {
        apply_preference(language);
        assert_eq!(current_locale(), Locale::EnUs);
        assert_eq!(tr!(SIDEBAR_ADD_REPOS_ACTION), "Add Repos…");
        assert_eq!(
            tr_format!(SidebarNestedReposDetected, count = 1),
            "1 nested repository detected"
        );
        workspace.message = Some("Old message".into());
        workspace.daily.error = Some("pre-commit: 代码检查".into());
        workspace.on_language_changed();
        assert!(workspace.message.is_none());
        assert_eq!(
            workspace.daily.error.as_deref(),
            Some("pre-commit: 代码检查")
        );
        assert_eq!(workspace.groups[0].name, "Ungrouped");
        assert_eq!(workspace.groups[1].name, "未分组");
        assert_eq!(workspace.repos[0].issue.as_deref(), Some("Detached HEAD"));
        let access = git::discover(&target.root).unwrap_err();
        assert!(access.starts_with("Unable to access "), "{access}");
        assert!(access.contains("中文路径"));
        assert_eq!(GROUP_NAME.get(), "Group name");
        assert!(std::ptr::eq(
            GROUP_NAME.get(),
            GROUP_NAME.in_locale(current_locale())
        ));
        assert_eq!(
            registry.create_group("  ").unwrap_err().to_string(),
            "Enter a group name"
        );
        for label in [
            ResetMode::Soft.label(),
            ResetMode::Mixed.label(),
            ResetMode::Hard.label(),
            ResetMode::Keep.label(),
            MergeMode::Default.label(),
            MergeMode::Squash.label(),
            cherry_pick::preview(&target, "bad").unwrap_err().as_str(),
            history_ops::preview_reset(&target, "bad")
                .unwrap_err()
                .as_str(),
            history_ops::preview_revert(&target, "bad")
                .unwrap_err()
                .as_str(),
            rebase_ops::preview_interactive(&target, "bad")
                .unwrap_err()
                .as_str(),
        ] {
            assert!(label.is_ascii(), "{label}");
        }
        assert!(!diff_apply::is_diff_applicable(&preview));
        assert!(diff_apply::apply_diff_block_to_bytes(b"new\n", &preview, 0, false).is_err());
        let mut evaluations = 0;
        let message = tr_format!(
            OperationCreatedTag,
            commit = {
                evaluations += 1;
                "abcd"
            },
            name = "版本一"
        );
        assert_eq!(evaluations, 1);
        assert_eq!(message, "Created tag 版本一 at abcd");
    }
}

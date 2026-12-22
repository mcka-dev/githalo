//! Local Git operations, persisted repository groups, and the desktop workspace state.

/// Keep packaged Windows builds separate from the upstream and development profiles.
pub const PROFILE_DIR: &str = if cfg!(all(windows, feature = "windows-package")) {
    "GitHalo-mcka-dev"
} else {
    "githalo"
};

pub mod branch_ops;
pub mod cherry_pick;
pub mod clean;
pub mod code_style;
pub mod conflict_ops;
pub mod cross_history;
pub mod diff_apply;
pub mod git;
pub mod git_env;
pub mod gravatar;
pub mod history;
pub mod history_ops;
pub mod i18n;
#[cfg(feature = "desktop")]
pub mod image_diff;
pub mod inspection;
pub mod markdown;
pub mod merge_ops;
pub mod nested;
pub mod platform;
pub mod project_files;
pub mod proxy;
pub mod rebase_ops;
pub mod registry;
pub mod repo_admin;
pub mod repository_settings;
pub mod reviews;
pub mod shelf;
pub mod staging;
pub mod stash;
pub mod submodule;
pub mod syntax;
mod text_encoding;
pub mod theme;
pub mod updater;
pub mod window_placement;
pub mod workflows;
pub mod workspace;
pub mod worktree;
pub mod wsl;

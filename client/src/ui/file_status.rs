use super::components::{elide, theme};
use githalo::{staging::ChangeKind, tr};
use gpui::{Div, Pixels, SharedString, Styled, relative};

pub(super) fn change_status(kind: &ChangeKind) -> (&'static str, String, u32) {
    let (mark, text, color) = match kind {
        ChangeKind::Added => ("A", tr!(COMMIT_ADDED), theme().success),
        ChangeKind::Modified => ("M", tr!(COMMIT_MODIFIED), theme().link),
        ChangeKind::Deleted => ("D", tr!(COMMIT_DELETED), theme().error),
        ChangeKind::Renamed => ("R", tr!(COMMIT_RENAMED), theme().warning),
        ChangeKind::Copied => ("C", tr!(COMMIT_COPIED), theme().warning),
        ChangeKind::TypeChanged => ("T", tr!(COMMIT_TYPE_CHANGED), theme().warning),
        ChangeKind::Untracked => ("U", tr!(COMMON_UNTRACKED), theme().untracked_fg),
        ChangeKind::Conflicted(code) => {
            return (
                "!",
                format!("{} {code}", tr!(COMMIT_CONFLICTED)),
                theme().error,
            );
        }
    };
    (mark, text.into(), color)
}

pub(super) fn revision_status(status: &str) -> (String, u32) {
    let kind = match status.as_bytes().first() {
        Some(b'A') => ChangeKind::Added,
        Some(b'M') => ChangeKind::Modified,
        Some(b'D') => ChangeKind::Deleted,
        Some(b'R') => ChangeKind::Renamed,
        Some(b'C') => ChangeKind::Copied,
        Some(b'T') => ChangeKind::TypeChanged,
        Some(b'U') => return (tr!(COMMIT_CONFLICTED).into(), theme().error),
        _ => return (status.into(), theme().muted),
    };
    let (_, label, color) = change_status(&kind);
    (label, color)
}

pub(super) fn state_cell(text: impl Into<SharedString>, width: Pixels, fraction: f32) -> Div {
    elide(text)
        .w(width)
        .max_w(relative(fraction))
        .flex_shrink_0()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_statuses_share_working_tree_labels_and_colors() {
        for (code, kind) in [
            ("A", ChangeKind::Added),
            ("M", ChangeKind::Modified),
            ("M75", ChangeKind::Modified),
            ("D", ChangeKind::Deleted),
            ("R100", ChangeKind::Renamed),
            ("C92", ChangeKind::Copied),
            ("T", ChangeKind::TypeChanged),
        ] {
            let (_, label, color) = change_status(&kind);
            assert_eq!(revision_status(code), (label, color));
        }
        assert_eq!(
            revision_status("U"),
            (tr!(COMMIT_CONFLICTED).into(), theme().error)
        );
        assert_eq!(revision_status("X"), ("X".into(), theme().muted));
    }
}

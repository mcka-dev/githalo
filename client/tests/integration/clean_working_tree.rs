use std::{fs, path::Path, process::Command};

use githalo::{
    clean::{self, CleanOptions},
    git,
    worktree::{WorktreeId, WorktreeTarget},
};

fn git_command(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn fixture() -> (tempfile::TempDir, WorktreeTarget) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    git_command(root, &["init", "--quiet"]);
    fs::write(root.join(".gitignore"), "*.ignored\n/ignored-dir/\n").unwrap();
    fs::write(root.join("tracked.txt"), "staged").unwrap();
    git_command(root, &["add", ".gitignore", "tracked.txt"]);
    fs::write(root.join("tracked.txt"), "modified").unwrap();
    fs::write(root.join("normal.txt"), "untracked").unwrap();
    fs::write(root.join("local.ignored"), "ignored").unwrap();
    fs::create_dir(root.join("normal-dir")).unwrap();
    fs::create_dir(root.join("ignored-dir")).unwrap();
    fs::write(root.join("normal-dir/file.txt"), "normal").unwrap();
    fs::write(root.join("ignored-dir/file.txt"), "ignored").unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    git_command(&root.join("nested"), &["init", "--quiet"]);
    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: git::discover(root).unwrap(),
        path_revision: 0,
    };
    (temp, target)
}

#[test]
fn clean_working_tree_honors_both_options_and_preserves_tracked_files_and_nested_repositories() {
    for ignored_only in [false, true] {
        for directories in [false, true] {
            let (_temp, target) = fixture();
            let root = &target.root;
            let index = fs::read(root.join(".git/index")).unwrap();
            let preview = clean::preview(
                target.clone(),
                CleanOptions {
                    ignored_only,
                    directories,
                },
            )
            .unwrap();
            assert!(preview.changed_paths().contains(if ignored_only {
                "local.ignored"
            } else {
                "normal.txt"
            }));
            assert!(root.join("normal.txt").exists());
            assert!(root.join("local.ignored").exists());

            clean::execute(&preview).unwrap();

            assert_eq!(root.join("normal.txt").exists(), ignored_only);
            assert_eq!(
                root.join("normal-dir/file.txt").exists(),
                ignored_only || !directories
            );
            assert_eq!(root.join("local.ignored").exists(), !ignored_only);
            assert_eq!(
                root.join("ignored-dir/file.txt").exists(),
                !ignored_only || !directories
            );
            assert!(root.join("nested/.git").is_dir());
            assert_eq!(fs::read(root.join("tracked.txt")).unwrap(), b"modified");
            assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
        }
    }
}

#[test]
fn clean_rejects_a_stale_preview_and_keeps_all_candidates() {
    let (_temp, target) = fixture();
    let preview = clean::preview(target.clone(), CleanOptions::default()).unwrap();
    fs::write(target.root.join("new.txt"), "new").unwrap();
    assert!(clean::execute(&preview).is_err());
    assert!(target.root.join("normal.txt").exists());
    assert!(target.root.join("new.txt").exists());
}

#[test]
fn clean_rejects_a_replacement_checkout_at_the_same_path() {
    let (_temp, target) = fixture();
    let preview = clean::preview(target.clone(), CleanOptions::default()).unwrap();
    let saved = tempfile::tempdir_in(target.root.parent().unwrap()).unwrap();
    fs::rename(target.root.join(".git"), saved.path().join("git")).unwrap();
    git_command(&target.root, &["init", "--quiet"]);
    assert!(clean::execute(&preview).is_err());
    assert!(target.root.join("normal.txt").exists());
}

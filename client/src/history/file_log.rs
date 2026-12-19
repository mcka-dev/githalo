use super::*;

pub struct FileLogEntry {
    pub commit: Commit,
    pub change: ChangedFile,
    pub graph_parents: Vec<String>,
}

/// File changes and their ancestry as displayed in the file log.
pub fn file_log_at(root: &Path, revision: &str, path: &Path) -> Result<Vec<FileLogEntry>, String> {
    verify_worktree_path(path)?;
    let head;
    let revision = if revision == "HEAD" {
        let output = read_command(root)
            .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
            .git_output()
            .map_err(|error| error.to_string())?;
        if output.status.code() == Some(1) && output.stderr.is_empty() {
            return Ok(Vec::new());
        }
        if !output.status.success() {
            return Err(crate::git::failure(tr!(GIT_HISTORY_READ_FAILED), &output));
        }
        head = String::from_utf8_lossy(&output.stdout).into_owned();
        head.trim()
    } else {
        revision
    };
    if !is_oid(revision.as_bytes()) {
        return Err(tr!(REVISION_INVALID_COMMIT_REVISION).into());
    }

    let data = bounded_changes_output(
        read_command(root)
            .args([
                "log",
                "--follow",
                "--topo-order",
                "--name-status",
                "--no-decorate",
                "--no-notes",
                "--no-show-signature",
                "--no-color",
                "-z",
                "--max-count=150",
            ])
            .arg(format!(
                "--format=%x00{}",
                COMMIT_LOG_FORMAT.trim_start_matches("--format=")
            ))
            .args([revision, "--"])
            .arg(crate::platform::git_path(path)),
    )?;
    if data.is_empty() {
        return Ok(Vec::new());
    }

    let ParsedFileLog {
        mut commits,
        changes,
        paths,
    } = parse_file_log(&data, path)?;
    drop(data);
    let graph_parents = projected_parents(root, revision, &paths, &commits)?;
    let mut refs = read_commit_refs(root);
    for commit in &mut commits {
        commit.refs = refs.remove(&commit.oid).unwrap_or_default();
    }
    mark_unpushed(root, &mut commits);
    Ok(commits
        .into_iter()
        .zip(changes)
        .zip(graph_parents)
        .map(|((commit, change), graph_parents)| FileLogEntry {
            commit,
            change,
            graph_parents,
        })
        .collect())
}

struct ParsedFileLog {
    commits: Vec<Commit>,
    changes: Vec<ChangedFile>,
    paths: HashSet<PathBuf>,
}

fn parse_file_log(data: &[u8], path: &Path) -> Result<ParsedFileLog, String> {
    let mut commits = Vec::new();
    let mut changes = Vec::new();
    let mut current_path = path.to_path_buf();
    let mut paths = HashSet::from([current_path.clone()]);
    let mut records = fields(data);
    // The leading NUL in the format separates commit headers from name-status records.
    if records.next() != Some(&b""[..]) {
        return Err(tr!(REVISION_GIT_RETURNED_INCOMPLETE_FILE_HISTORY_RECORD).into());
    }
    while let Some(oid) = records.next() {
        if !is_oid(oid) {
            return Err(tr!(REVISION_INVALID_COMMIT_ID).into());
        }
        let commit = file_history_commit(oid, &mut records)?;
        let mut change = None;
        while let Some(code) = records.next().filter(|code| !code.is_empty()) {
            let code = code.strip_prefix(b"\n").unwrap_or(code);
            let file = parse_name_status_record(code, &mut records)?;
            if file.path == current_path {
                change = Some(file);
            }
        }
        let Some(change) = change else { continue };
        if let Some(old) = &change.previous_path {
            paths.insert(old.clone());
            current_path.clone_from(old);
        }
        commits.push(commit);
        changes.push(change);
    }
    Ok(ParsedFileLog {
        commits,
        changes,
        paths,
    })
}

fn projected_parents(
    root: &Path,
    revision: &str,
    paths: &HashSet<PathBuf>,
    commits: &[Commit],
) -> Result<Vec<Vec<String>>, String> {
    if commits.len() < 2 {
        return Ok(vec![Vec::new(); commits.len()]);
    }
    // --follow preserves the real parents for content diffs. The graph needs edges
    // through the omitted commits, across every name used by the selected file.
    let data = bounded_changes_output(
        read_command(root)
            .args([
                "log",
                "--full-history",
                "--parents",
                "--topo-order",
                "--no-decorate",
                "--no-notes",
                "--no-show-signature",
                "--no-color",
                "--format=%H %P",
                revision,
                "--",
            ])
            .args(paths.iter().map(|path| crate::platform::git_path(path))),
    )?;
    let topology = std::str::from_utf8(&data).map_err(|_| tr!(REVISION_INVALID_COMMIT_ID))?;
    let visible: HashMap<_, _> = commits
        .iter()
        .enumerate()
        .map(|(index, commit)| (commit.oid.as_str(), index))
        .collect();
    let mut nearest: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut graph_parents = vec![Vec::new(); commits.len()];
    for line in topology.lines().rev() {
        let mut oids = line.split_ascii_whitespace();
        let Some(oid) = oids.next() else { continue };
        let mut parents = Vec::new();
        for parent in oids.filter_map(|parent| nearest.get(parent)).flatten() {
            if !parents.contains(parent) {
                parents.push(*parent);
            }
        }
        if let Some(&index) = visible.get(oid) {
            graph_parents[index] = parents
                .into_iter()
                .map(|i| commits[i].oid.clone())
                .collect();
            nearest.insert(oid, vec![index]);
        } else if !parents.is_empty() {
            nearest.insert(oid, parents);
        }
    }
    Ok(graph_parents)
}

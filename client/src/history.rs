use crate::tr;
use crate::tr_format;
use crate::wsl::GitCommandExt as _;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ffi::{OsStr, OsString},
    io::{BufRead, BufReader, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};

use crate::git::{self, is_oid, os_string, read_command};
use crate::i18n::CommitTimeFormat;
use crate::project_files::{MAX_PREVIEW_BYTES, ProjectFileContent};

mod file_log;
mod paging;
pub use file_log::{FileLogEntry, file_log_at};
pub use paging::{HistoryMove, HistoryWindow};

pub const RECENT_LIMIT: usize = 200;
const PATCH_LIMIT: u64 = 512 * 1024;
/// 完整上下文文件对比（`--unified=999999`）的单次最大预览字节上限，防止巨型压缩文件耗尽内存或阻塞。
pub const FULL_FILE_PATCH_LIMIT: u64 = 4 * 1024 * 1024;
/// OID, parents, author, short date, timestamp, subject and author email.
pub const COMMIT_LOG_FORMAT: &str = "--format=%H%x00%P%x00%an%x00%as%x00%at%x00%s%x00%ae";

/// Diff 查询参数（完整上下文与忽略空白变更）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DiffQueryOptions {
    pub full_context: bool,
    pub ignore_whitespace: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CommitRefKind {
    Head,
    LocalBranch,
    RemoteBranch,
    Tag,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitRef {
    pub name: String,
    pub kind: CommitRefKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub oid: String,
    pub parents: Vec<String>,
    pub subject: String,
    pub author: String,
    pub author_email: String,
    pub gravatar: Option<crate::gravatar::GravatarId>,
    pub date: String,
    /// 提交作者 Unix 时间戳（秒，来自 Git `%at`；缺省时回退到 `date`）。
    pub timestamp: Option<i64>,
    pub refs: Vec<CommitRef>,
    /// True when no locally known remote-tracking branch contains this commit.
    pub is_unpushed: bool,
    /// Only set on rows inserted from the active stash reflog.
    pub stash: Option<crate::stash::StashPart>,
}

impl Commit {
    pub fn allows_commit_commands(&self, allow_stash_commands: bool) -> bool {
        self.stash.is_none() || allow_stash_commands
    }

    /// Consume the fields following the object ID in COMMIT_LOG_FORMAT.
    pub(crate) fn from_log_fields<'a>(
        oid: String,
        fields: &mut impl Iterator<Item = &'a [u8]>,
        incomplete: &str,
    ) -> Result<Self, String> {
        let mut next = || {
            fields
                .next()
                .map(|value| String::from_utf8_lossy(value).into_owned())
                .ok_or_else(|| incomplete.to_owned())
        };
        let parents = next()?.split_whitespace().map(String::from).collect();
        let author = next()?;
        let date = next()?;
        let timestamp = next()?.trim().parse().ok();
        let subject = next()?;
        let author_email = next()?;
        Ok(Self {
            oid,
            parents,
            author,
            date,
            timestamp,
            subject,
            gravatar: crate::gravatar::GravatarId::from_email(&author_email),
            author_email,
            refs: Vec::new(),
            is_unpushed: false,
            stash: None,
        })
    }
}

fn format_fallback_relative_label(
    fallback_date: &str,
    today: chrono::NaiveDate,
    locale: crate::i18n::Locale,
) -> Option<String> {
    let commit_date = chrono::NaiveDate::parse_from_str(fallback_date.trim(), "%Y-%m-%d").ok()?;
    let diff = today.signed_duration_since(commit_date).num_days();
    if diff == 0 {
        Some(tr!(TIME_TODAY, locale).to_owned())
    } else if diff == 1 {
        Some(tr!(TIME_YESTERDAY, locale).to_owned())
    } else if (2..7).contains(&diff) {
        Some(tr_format!(in locale, TimeDaysAgo, diff))
    } else {
        None
    }
}

fn format_minutes_ago(mins: i64, locale: crate::i18n::Locale) -> String {
    let mins = mins as usize;
    tr_format!(in locale, TimeMinutesAgo, mins)
}

/// 根据给定当前时间与语言，将提交时间戳格式化为分档精细时间文本：
/// `刚刚` / `N 分钟前` / `今天 HH:MM` / `昨天 HH:MM` / `YYYY-MM-DD HH:MM`。
pub fn format_commit_time_with_now<Tz: chrono::TimeZone>(
    timestamp: Option<i64>,
    fallback_date: &str,
    now: &chrono::DateTime<Tz>,
    locale: crate::i18n::Locale,
) -> String
where
    Tz::Offset: std::fmt::Display,
{
    if let Some(ts) = timestamp
        && let Some(utc) = chrono::DateTime::from_timestamp(ts, 0)
    {
        let dt = utc.with_timezone(&now.timezone());
        let elapsed_secs = now.timestamp() - ts;
        let day_diff = now
            .date_naive()
            .signed_duration_since(dt.date_naive())
            .num_days();
        if (0..60).contains(&elapsed_secs) {
            return tr!(TIME_JUST_NOW, locale).to_owned();
        } else if (60..3600).contains(&elapsed_secs) {
            return format_minutes_ago(elapsed_secs / 60, locale);
        } else if elapsed_secs >= 3600 && day_diff == 0 {
            return tr_format!(in locale, RevisionToday, time = dt.format("%H:%M"));
        } else if elapsed_secs >= 3600 && day_diff == 1 {
            return tr_format!(in locale, RevisionYesterday, time = dt.format("%H:%M"));
        } else {
            return dt.format("%Y-%m-%d %H:%M").to_string();
        }
    }
    format_fallback_relative_label(fallback_date, now.date_naive(), locale)
        .unwrap_or_else(|| fallback_date.to_owned())
}

/// 使用当前界面语言与本地时区格式化提交的列表显示时间。
pub fn format_commit_time(
    commit: &Commit,
    now: &chrono::DateTime<chrono::Local>,
    format: CommitTimeFormat,
) -> String {
    match format {
        CommitTimeFormat::Relative => format_commit_time_with_now(
            commit.timestamp,
            &commit.date,
            now,
            crate::i18n::current_locale(),
        ),
        CommitTimeFormat::Absolute => format_commit_short_datetime(commit),
    }
}

/// 在指定时区下格式化完整秒级日期时间（`YYYY-MM-DD HH:MM:SS`），用于悬停提示与无障碍文本。
pub fn format_commit_exact_datetime_with_tz<Tz: chrono::TimeZone>(
    timestamp: Option<i64>,
    fallback_date: &str,
    tz: &Tz,
) -> String
where
    Tz::Offset: std::fmt::Display,
{
    if let Some(ts) = timestamp
        && let Some(utc) = chrono::DateTime::from_timestamp(ts, 0)
    {
        return utc
            .with_timezone(tz)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
    }
    fallback_date.to_owned()
}

/// 使用本地时区格式化提交的完整秒级日期时间。
pub fn format_commit_exact_datetime(commit: &Commit) -> String {
    format_commit_exact_datetime_with_tz(commit.timestamp, &commit.date, &chrono::Local)
}

/// 格式化为紧凑的日期时间（`YYYY-MM-DD HH:MM`），适合弹窗/下拉历史条目。
pub fn format_commit_short_datetime(commit: &Commit) -> String {
    if let Some(ts) = commit.timestamp
        && let Some(utc) = chrono::DateTime::from_timestamp(ts, 0)
    {
        return utc
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
            .to_string();
    }
    commit.date.clone()
}

/// 格式化提交详情面板中的完整时间（完整秒级时间配简洁相对标签，不重复时分）。
pub fn format_commit_detail_time_with_now<Tz: chrono::TimeZone>(
    timestamp: Option<i64>,
    fallback_date: &str,
    now: &chrono::DateTime<Tz>,
    locale: crate::i18n::Locale,
) -> String
where
    Tz::Offset: std::fmt::Display,
{
    if let Some(ts) = timestamp
        && let Some(utc) = chrono::DateTime::from_timestamp(ts, 0)
    {
        let dt = utc.with_timezone(&now.timezone());
        let exact = dt.format("%Y-%m-%d %H:%M:%S");
        let elapsed_secs = now.timestamp() - ts;
        let day_diff = now
            .date_naive()
            .signed_duration_since(dt.date_naive())
            .num_days();
        return if (0..60).contains(&elapsed_secs) {
            format!("{exact} · {}", tr!(TIME_JUST_NOW, locale))
        } else if (60..3600).contains(&elapsed_secs) {
            format!(
                "{exact} · {}",
                format_minutes_ago(elapsed_secs / 60, locale)
            )
        } else if elapsed_secs >= 3600 && day_diff == 0 {
            format!("{exact} · {}", tr!(TIME_TODAY, locale))
        } else if elapsed_secs >= 3600 && day_diff == 1 {
            format!("{exact} · {}", tr!(TIME_YESTERDAY, locale))
        } else {
            exact.to_string()
        };
    }
    if let Some(rel) = format_fallback_relative_label(fallback_date, now.date_naive(), locale) {
        format!("{fallback_date} · {rel}")
    } else {
        fallback_date.to_owned()
    }
}

/// 使用当前界面语言与本地时区格式化提交详情面板的时间文本。
pub fn format_commit_detail_time(
    commit: &Commit,
    now: &chrono::DateTime<chrono::Local>,
    format: CommitTimeFormat,
) -> String {
    match format {
        CommitTimeFormat::Relative => format_commit_detail_time_with_now(
            commit.timestamp,
            &commit.date,
            now,
            crate::i18n::current_locale(),
        ),
        CommitTimeFormat::Absolute => format_commit_exact_datetime(commit),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: PathBuf,
    pub status: String,
    pub previous_path: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitChangesBundle {
    pub files: Vec<ChangedFile>,
    pub bodies: BTreeMap<String, String>,
    pub contiguous: bool,
    pub parent_groups: Vec<ParentChangesGroup>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingCommitParent {
    pub oid: String,
    pub shallow: bool,
}

/// Readable commit metadata paired with the availability of its comparison.
pub struct CommitChangesView {
    pub bundle: CommitChangesBundle,
    pub missing_parent: Option<MissingCommitParent>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParentChangesGroup {
    pub parent_oid: String,
    pub parent_index: usize,
    pub files: Vec<ChangedFile>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalCompareDiff {
    pub left_oid: Option<String>,
    pub left_label: String,
    pub right_label: String,
    pub local_path: PathBuf,
    pub diff: String,
    pub left_exists: bool,
    pub right_exists: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameLine {
    pub oid: String,
    pub author: String,
    pub date: String,
    pub summary: String,
    pub line_number: usize,
    pub content: String,
}

fn run(cmd: &mut Command) -> Result<Vec<u8>, String> {
    crate::git::checked(cmd, tr!(GIT_HISTORY_READ_FAILED))
}

fn run_with_stdin(cmd: &mut Command, input: &[u8]) -> Result<Vec<u8>, String> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.git_spawn().map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().expect("piped Git stdin");
    let mut stdout = child.stdout.take().expect("piped Git stdout");
    let mut stderr = child.stderr.take().expect("piped Git stderr");
    let (status, out, err) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            let _ = stdin.write_all(input);
        });
        let err_reader = scope.spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf);
            buf
        });
        let mut out = Vec::new();
        let read_res = stdout.read_to_end(&mut out);
        let _ = writer.join();
        let err = err_reader.join().unwrap_or_default();
        let status = read_res.and_then(|_| child.wait());
        (status, out, err)
    });
    let mut output = std::process::Output {
        status: status.map_err(|e| e.to_string())?,
        stdout: out,
        stderr: err,
    };
    if crate::wsl::is_wsl_command(cmd) {
        crate::wsl::normalize_failure_output(&mut output);
    }
    if !output.status.success() {
        return Err(crate::git::failure(tr!(GIT_HISTORY_READ_FAILED), &output));
    }
    crate::git::diagnostics::report(cmd, &output.stderr);
    Ok(output.stdout)
}

fn fields(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    data.strip_suffix(b"\0").unwrap_or(data).split(|c| *c == 0)
}

pub fn recent(root: &Path) -> Result<Vec<Commit>, String> {
    recent_with_limit(root, RECENT_LIMIT)
}

pub fn commit_message(root: &Path, oid: &str) -> Result<String, String> {
    if !is_oid(oid.as_bytes()) {
        return Err(tr!(INVALID_COMMIT_ID).into());
    }
    let bytes = run(read_command(root).args([
        "show",
        "--no-patch",
        "--no-show-signature",
        "--format=%B",
        oid,
        "--",
    ]))?;
    Ok(String::from_utf8_lossy(&bytes)
        .trim_end_matches(['\r', '\n'])
        .to_owned())
}

/// Only reuse adds the configured prefix. Amend and copying keep the original message.
pub fn message_for_commit(root: &Path, oid: &str) -> Result<String, String> {
    let message = commit_message(root, oid)?;
    let Some(value) = git::config_values(root, OsStr::new("log.useCommitMessage.prefix"))?.pop()
    else {
        return Ok(message);
    };
    let mut prefix = value
        .into_string()
        .map_err(|_| tr!(GIT_RETURNED_INVALID_CONFIGURATION_ENTRY).to_owned())?;
    if prefix.is_empty() {
        return Ok(message);
    }
    prefix.push_str(&message);
    Ok(prefix)
}

/// Check the locally recorded remote-tracking refs without contacting a remote.
pub fn on_remote_tracking_branch(root: &Path, oid: &str) -> Result<bool, String> {
    if !is_oid(oid.as_bytes()) {
        return Err(tr!(INVALID_COMMIT_ID).into());
    }
    let refs = run(read_command(root).args([
        "for-each-ref",
        "--count=1",
        "--format=%(refname)",
        "--contains",
        oid,
        "refs/remotes/",
    ]))?;
    Ok(!refs.is_empty())
}

pub fn recent_with_limit(root: &Path, limit: usize) -> Result<Vec<Commit>, String> {
    recent_for_branch(root, limit, None)
}

/// A dynamic log scope. The wildcard cannot collide with a literal Git ref.
/// Include a detached HEAD, but exclude tips found only on remotes.
pub const REFLOG_HISTORY: &str = "HEAD\n--reflog";
pub const LOCAL_HISTORY: &str = "HEAD\nrefs/heads/*";

// A Git ref cannot contain a newline. Keep a single endpoint compatible with saved tabs.
pub fn toggle_log_ref(current: Option<&str>, reference: &str) -> Option<String> {
    let current = current.filter(|&s| s != LOCAL_HISTORY && s != REFLOG_HISTORY);
    let mut refs: Vec<_> = current.into_iter().flat_map(str::lines).collect();
    if refs.contains(&reference) {
        refs.retain(|r| *r != reference);
    } else {
        refs.push(reference);
    }
    refs.sort_unstable();
    refs.dedup();
    (!refs.is_empty()).then(|| refs.join("\n"))
}

fn resolve_log_refs(root: &Path, refs: &str) -> Result<Vec<u8>, String> {
    let mut queries = String::new();
    for name in refs.lines() {
        if !(name == "HEAD" || name.starts_with("refs/") || is_oid(name.as_bytes())) {
            return Err(tr!(REVISION_INVALID_BRANCH_COMMIT_ID).into());
        }
        queries.push_str(name);
        queries.push_str("^{commit}\n");
    }
    let mut resolve = read_command(root);
    resolve.args(["cat-file", "--batch-check=%(objectname)"]);
    let data = run_with_stdin(&mut resolve, queries.as_bytes())?;
    // A deleted ref must not turn a restricted query into an unrestricted log.
    let mut endpoints = Vec::with_capacity(data.len());
    for line in data.split(|b| *b == b'\n').filter(|oid| is_oid(oid)) {
        endpoints.extend_from_slice(line);
        endpoints.push(b'\n');
    }
    Ok(endpoints)
}

pub fn recent_for_branch(
    root: &Path,
    limit: usize,
    branch_ref: Option<&str>,
) -> Result<Vec<Commit>, String> {
    read_range(root, 0, limit.max(1), branch_ref)
}

fn read_range(
    root: &Path,
    skip: usize,
    limit: usize,
    branch_ref: Option<&str>,
) -> Result<Vec<Commit>, String> {
    let mut cmd = read_command(root);
    cmd.args([
        "log",
        "--topo-order",
        "--no-show-signature",
        "--no-color",
        "-z",
    ])
    .arg(format!("--skip={skip}"))
    .arg(format!("--max-count={limit}"))
    .arg(COMMIT_LOG_FORMAT);
    let Some(endpoints) = log_endpoints(root, branch_ref, &mut cmd)? else {
        return Ok(Vec::new());
    };
    read_log(root, cmd, endpoints)
}

// None means no matching tips. An empty input means tips are already on the command line.
fn log_endpoints(
    root: &Path,
    branch_ref: Option<&str>,
    cmd: &mut Command,
) -> Result<Option<Vec<u8>>, String> {
    if branch_ref == Some(REFLOG_HISTORY) {
        cmd.args(["--reflog", "--"]);
        return Ok(Some(Vec::new()));
    }
    let local = branch_ref == Some(LOCAL_HISTORY);
    let branch_ref = branch_ref.filter(|_| !local);
    if let Some(refs) = branch_ref.filter(|s| s.contains('\n')) {
        let verified = resolve_log_refs(root, refs)?;
        if verified.is_empty() {
            return Ok(None);
        }
        cmd.arg("--stdin");
        return Ok(Some(verified));
    } else if let Some(reference) = branch_ref.map(str::trim).filter(|s| !s.is_empty()) {
        if reference.starts_with('-') {
            return Err(tr!(REVISION_INVALID_BRANCH_COMMIT_ID).into());
        }
        let verified = read_command(root)
            .args([
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{reference}^{{commit}}"),
            ])
            .git_output()
            .map_err(|e| e.to_string())?;
        if !verified.status.success() {
            if verified.status.code() != Some(1) {
                return Err(crate::git::failure(tr!(GIT_HISTORY_READ_FAILED), &verified));
            }
            return Ok(None);
        }
        let oid = std::str::from_utf8(&verified.stdout)
            .map_err(|_| tr!(REVISION_INVALID_BRANCH_COMMIT_ID))?
            .trim();
        if !is_oid(oid.as_bytes()) {
            return Err(tr!(REVISION_INVALID_BRANCH_COMMIT_ID).into());
        }
        cmd.arg(oid);
    } else {
        cmd.arg("--branches");
        if !local {
            cmd.args(["--remotes", "--glob=refs/githalo/reviews/*"]);
        }
        // Explicit endpoints also include detached HEADs and upstreams mapped outside refs/remotes.
        let upstream = (!local).then_some("@{upstream}^{commit}");
        for revision in std::iter::once("HEAD^{commit}").chain(upstream) {
            let result = read_command(root)
                .args(["rev-parse", "--verify", "--quiet", revision])
                .git_output()
                .map_err(|e| e.to_string())?;
            if result.status.success() {
                let oid = std::str::from_utf8(&result.stdout)
                    .map_err(|_| tr!(REVISION_INVALID_COMMIT_ID))?
                    .trim();
                if !is_oid(oid.as_bytes()) {
                    return Err(tr!(REVISION_INVALID_COMMIT_ID).into());
                }
                cmd.arg(oid);
            }
        }
    }
    cmd.arg("--");
    Ok(Some(Vec::new()))
}

fn read_log(root: &Path, mut cmd: Command, endpoints: Vec<u8>) -> Result<Vec<Commit>, String> {
    // Decoration is independent of the verified log endpoint. Neither read runs
    // on the UI thread, and an unavailable decoration must not hide the history.
    let (data, mut refs_by_oid) = std::thread::scope(|scope| {
        let refs = scope.spawn(|| read_commit_refs(root));
        let data = if endpoints.is_empty() {
            run(&mut cmd)
        } else {
            run_with_stdin(&mut cmd, &endpoints)
        };
        (data, refs.join().unwrap_or_default())
    });
    let data = data?;
    let mut commits = parse_commit_log(&data)?;
    for commit in &mut commits {
        commit.refs = refs_by_oid.remove(&commit.oid).unwrap_or_default();
    }
    mark_unpushed(root, &mut commits);
    Ok(commits)
}

// Read the snapshots in one process without walking their ancestry or decorating refs.
pub(crate) fn snapshot_commits(root: &Path, revisions: &[u8]) -> Result<Vec<Commit>, String> {
    let mut cmd = read_command(root);
    cmd.args([
        "log",
        "--no-walk=unsorted",
        "--no-show-signature",
        "--no-color",
        "--no-notes",
        "-z",
        COMMIT_LOG_FORMAT,
        "--stdin",
    ]);
    parse_commit_log(&run_with_stdin(&mut cmd, revisions)?)
}

fn parse_commit_log(data: &[u8]) -> Result<Vec<Commit>, String> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let mut iter = fields(data);
    let mut commits = Vec::new();
    while let Some(oid) = iter.next() {
        let commit = Commit::from_log_fields(
            String::from_utf8_lossy(oid).into_owned(),
            &mut iter,
            tr!(REVISION_GIT_RETURNED_INCOMPLETE_COMMIT_RECORD),
        )?;
        commits.push(commit);
    }
    Ok(commits)
}

fn mark_unpushed(root: &Path, commits: &mut [Commit]) {
    if commits.is_empty() {
        return;
    }
    let mut input = String::new();
    let mut visible = HashMap::with_capacity(commits.len());
    for (index, commit) in commits.iter().enumerate() {
        input.push_str(&commit.oid);
        input.push('\n');
        visible.insert(commit.oid.as_str(), index);
    }
    let mut command = read_command(root);
    let Ok(mut child) = command
        .args(["rev-list", "--not", "--remotes", "--not", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .git_spawn()
        .inspect_err(|err| {
            crate::git::diagnostics::background_error(root, &tr_format!(GitFailedRunGit, err))
        })
    else {
        return;
    };
    let mut stdin = child.stdin.take().expect("piped Git stdin");
    let stdout = child.stdout.take().expect("piped Git stdout");
    let mut unpushed = Vec::new();
    let stderr = child.stderr.take().expect("piped Git stderr");
    // The walk can include ancestors beyond the loaded page. Keep only matching rows.
    let succeeded = std::thread::scope(|scope| {
        let reader_err = scope.spawn(move || crate::git::diagnostics::drain(stderr));
        let writer = scope.spawn(move || stdin.write_all(input.as_bytes()));
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let read = loop {
            match reader.read_line(&mut line) {
                Ok(0) => break true,
                Ok(_) => {
                    if let Some(index) = visible.remove(line.trim_end()) {
                        unpushed.push(index);
                        if visible.is_empty() {
                            // All requested OIDs were emitted. Avoid walking older local history.
                            break true;
                        }
                    }
                    line.clear();
                }
                Err(_) => {
                    let _ = child.kill();
                    break false;
                }
            }
        };
        // Git for Windows can forward stdout to a grandchild. Close the pipe before
        // waiting so that a writer blocked on a full pipe can exit as well.
        drop(reader);
        let status = child.wait();
        let stderr = reader_err.join().unwrap_or_default();
        if read && visible.is_empty() {
            return true;
        }
        match status {
            Ok(status) if status.success() => {
                crate::git::diagnostics::report(&command, &stderr);
                read && writer.join().is_ok_and(|r| r.is_ok())
            }
            other => {
                let error = match other {
                    Ok(status) => {
                        crate::git::failure_detail(tr!(GIT_HISTORY_READ_FAILED), status, &stderr)
                    }
                    Err(err) => tr_format!(GitFailedRunGit, err),
                };
                crate::git::diagnostics::background_error(root, &error);
                false
            }
        }
    });
    if succeeded {
        for index in unpushed {
            commits[index].is_unpushed = true;
        }
    }
}

fn read_commit_refs(root: &Path) -> HashMap<String, Vec<CommitRef>> {
    let mut map: HashMap<String, Vec<CommitRef>> = HashMap::new();
    let Ok(output) = run(read_command(root).args([
        "for-each-ref",
        "--format=%(refname)%00%(objectname)%00%(*objectname)%00%(symref)%00%(HEAD)%00",
        "--",
        "refs/heads",
        "refs/remotes",
        "refs/tags",
    ]))
    .inspect_err(|error| crate::git::diagnostics::background_error(root, error)) else {
        return map;
    };

    let mut remaining = output.as_slice();
    while !remaining.is_empty() {
        let Some((refname, tail)) = split_nul(remaining) else {
            break;
        };
        let Some((oid, tail)) = split_nul(tail) else {
            break;
        };
        let Some((peeled, tail)) = split_nul(tail) else {
            break;
        };
        let Some((symref, tail)) = split_nul(tail) else {
            break;
        };
        let Some((head, tail)) = split_nul(tail) else {
            break;
        };
        remaining = tail
            .strip_prefix(b"\n")
            .or_else(|| tail.strip_prefix(b"\r\n"))
            .unwrap_or(tail);

        if !symref.is_empty() {
            continue;
        }
        let target_oid = if is_oid(peeled) { peeled } else { oid };
        if !is_oid(target_oid) {
            continue;
        }
        let refname_str = String::from_utf8_lossy(refname);
        let entry = if let Some(name) = refname_str.strip_prefix("refs/heads/") {
            let kind = if head == b"*" {
                CommitRefKind::Head
            } else {
                CommitRefKind::LocalBranch
            };
            CommitRef {
                name: name.to_owned(),
                kind,
            }
        } else if let Some(name) = refname_str.strip_prefix("refs/remotes/") {
            CommitRef {
                name: name.to_owned(),
                kind: CommitRefKind::RemoteBranch,
            }
        } else if let Some(name) = refname_str.strip_prefix("refs/tags/") {
            CommitRef {
                name: name.to_owned(),
                kind: CommitRefKind::Tag,
            }
        } else {
            continue;
        };
        let oid_str = String::from_utf8_lossy(target_oid).into_owned();
        map.entry(oid_str).or_default().push(entry);
    }

    if !map
        .values()
        .flatten()
        .any(|r| r.kind == CommitRefKind::Head)
        && let Ok(out) = read_command(root)
            .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
            .git_output()
        && out.status.success()
    {
        let oid = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if is_oid(oid.as_bytes()) {
            map.entry(oid).or_default().push(CommitRef {
                name: "HEAD".into(),
                kind: CommitRefKind::Head,
            });
        }
    }

    for refs in map.values_mut() {
        refs.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.name.cmp(&b.name)));
    }
    map
}

/// List all local branches, remote-tracking branches, and tags that contain `oid`,
/// sorted by priority: current HEAD branch -> local branches -> remote branches -> tags.
pub fn containing_refs(root: &Path, oid: &str) -> Result<Vec<CommitRef>, String> {
    if !is_oid(oid.as_bytes()) {
        return Err(tr!(INVALID_COMMIT_ID).into());
    }
    let mut cmd = read_command(root);
    cmd.args([
        "for-each-ref",
        &format!("--contains={oid}"),
        "--format=%(refname)%00%(symref)%00%(HEAD)%00",
        "--",
        "refs/heads",
        "refs/remotes",
        "refs/tags",
    ]);
    let data = run(&mut cmd)?;
    let mut refs = Vec::new();
    let mut remaining = data.as_slice();
    while !remaining.is_empty() {
        let Some((refname, tail)) = split_nul(remaining) else {
            break;
        };
        let Some((symref, tail)) = split_nul(tail) else {
            break;
        };
        let Some((head, tail)) = split_nul(tail) else {
            break;
        };
        remaining = tail
            .strip_prefix(b"\n")
            .or_else(|| tail.strip_prefix(b"\r\n"))
            .unwrap_or(tail);
        if !symref.is_empty() {
            continue;
        }
        let refname_str = String::from_utf8_lossy(refname);
        let entry = if let Some(name) = refname_str.strip_prefix("refs/heads/") {
            let kind = if head == b"*" {
                CommitRefKind::Head
            } else {
                CommitRefKind::LocalBranch
            };
            CommitRef {
                name: name.to_owned(),
                kind,
            }
        } else if let Some(name) = refname_str.strip_prefix("refs/remotes/") {
            CommitRef {
                name: name.to_owned(),
                kind: CommitRefKind::RemoteBranch,
            }
        } else if let Some(name) = refname_str.strip_prefix("refs/tags/") {
            CommitRef {
                name: name.to_owned(),
                kind: CommitRefKind::Tag,
            }
        } else {
            continue;
        };
        refs.push(entry);
    }
    refs.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.name.cmp(&b.name)));
    Ok(refs)
}

fn split_nul(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let pos = data.iter().position(|&b| b == 0)?;
    Some((&data[..pos], &data[pos + 1..]))
}

pub(crate) fn diff_tree(root: &Path) -> Command {
    diff_tree_from(read_command(root))
}

fn diff_tree_from(mut cmd: Command) -> Command {
    cmd.args([
        "-c",
        "diff.suppressBlankEmpty=false",
        "diff-tree",
        "--root",
        "--no-commit-id",
        "-r",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--ignore-submodules=none",
        "--find-renames",
    ]);
    cmd
}

// Read the stored first parent. A shallow boundary must not be presented as a root commit.
fn comparison(root: &Path, oid: &str) -> Result<Command, String> {
    match comparison_view(root, oid)? {
        Comparison::Ready(command) => Ok(command),
        Comparison::MissingParent { .. } => Err(missing_parent_error()),
    }
}

enum Comparison {
    Ready(Command),
    MissingParent {
        parent: MissingCommitParent,
        object: Vec<u8>,
    },
}

fn missing_parent_error() -> String {
    tr!(REVISION_CANNOT_COMPARE_CHANGES_BECAUSE_PARENT_COMMIT_MISSING).into()
}

fn comparison_view(root: &Path, oid: &str) -> Result<Comparison, String> {
    comparison_using(root, oid, read_command(root))
}

fn comparison_using(root: &Path, oid: &str, cmd: Command) -> Result<Comparison, String> {
    if !is_oid(oid.as_bytes()) {
        return Err(tr!(INVALID_COMMIT_ID).into());
    }
    let object = run(read_command(root).args(["cat-file", "commit", oid]))?;
    let parent = object
        .split(|b| *b == b'\n')
        .take_while(|line| !line.is_empty())
        .find_map(|line| line.strip_prefix(b"parent "));
    let mut cmd = diff_tree_from(cmd);
    if let Some(raw) = parent {
        let parent =
            std::str::from_utf8(raw).map_err(|_| tr!(REVISION_INVALID_PARENT_COMMIT_ID))?;
        if !is_oid(parent.as_bytes()) {
            return Err(tr!(REVISION_INVALID_PARENT_COMMIT_ID).into());
        }
        let exists = read_command(root)
            .args(["cat-file", "-e", parent])
            .git_output()
            .map_err(|e| e.to_string())?;
        if !exists.status.success() {
            return Ok(Comparison::MissingParent {
                parent: MissingCommitParent {
                    oid: parent.to_owned(),
                    shallow: is_shallow_boundary(root, oid),
                },
                object,
            });
        }
        cmd.arg(parent);
    }
    cmd.arg(oid);
    Ok(Comparison::Ready(cmd))
}

pub(crate) fn is_shallow_boundary(root: &Path, oid: &str) -> bool {
    let data = run(read_command(root).args(["rev-parse", "--git-path", "shallow"]))
        .and_then(|output| crate::git::canonical_path_for(root, &output))
        .ok()
        .and_then(|path| std::fs::read(path).ok());
    data.is_some_and(|data| {
        data.split(|&byte| byte == b'\n').any(|line| {
            line.strip_suffix(b"\r")
                .unwrap_or(line)
                .eq_ignore_ascii_case(oid.as_bytes())
        })
    })
}

pub fn changed_files(root: &Path, oid: &str) -> Result<Vec<ChangedFile>, String> {
    changed_files_from(&mut comparison(root, oid)?)
}

struct CommitMetaBatch {
    first_parents: HashMap<String, Option<String>>,
    bodies: BTreeMap<String, String>,
}

/// Read first-parent OIDs (for all `oids`) and commit bodies (only for the first 40 commits) in
/// at most two `git log --stdin` processes, avoiding per-commit `cat-file` spawn storms and
/// unnecessary body allocation for large multi-commit selections.
fn read_commit_meta_batch(
    root: &Path,
    oids: &[String],
    include_bodies: bool,
) -> Result<CommitMetaBatch, String> {
    let mut first_parents = HashMap::with_capacity(oids.len());
    let mut bodies = BTreeMap::new();
    for oid in oids {
        if !is_oid(oid.as_bytes()) {
            return Err(tr!(INVALID_COMMIT_ID).into());
        }
    }
    if oids.is_empty() {
        return Ok(CommitMetaBatch {
            first_parents,
            bodies,
        });
    }

    let mut run_chunk = |slice: &[String], with_body: bool| -> Result<(), String> {
        if slice.is_empty() {
            return Ok(());
        }
        let mut stdin_buf = String::with_capacity(slice.len() * 42);
        for oid in slice {
            stdin_buf.push_str(oid);
            stdin_buf.push('\n');
        }
        let mut cmd = read_command(root);
        let format = if with_body {
            "--format=%H%x00%P%x00%b"
        } else {
            "--format=%H%x00%P"
        };
        cmd.args([
            "log",
            "--no-walk=unsorted",
            "--no-show-signature",
            "--no-color",
            "-z",
            format,
            "--stdin",
        ]);
        let data = run_with_stdin(&mut cmd, stdin_buf.as_bytes())?;
        let mut iter = fields(&data);
        while let Some(oid_bytes) = iter.next() {
            let Some(parents_bytes) = iter.next() else {
                break;
            };
            let body_bytes = if with_body { iter.next() } else { None };
            let oid = String::from_utf8_lossy(oid_bytes).trim().to_owned();
            if oid.is_empty() {
                continue;
            }
            let first_parent = std::str::from_utf8(parents_bytes)
                .ok()
                .and_then(|s| s.split_whitespace().next())
                .filter(|p| is_oid(p.as_bytes()))
                .map(str::to_owned);
            first_parents.insert(oid.clone(), first_parent);
            if let Some(raw_body) = body_bytes {
                let body = String::from_utf8_lossy(raw_body).trim().to_owned();
                if !body.is_empty() {
                    bodies.insert(oid, body);
                }
            }
        }
        Ok(())
    };

    if include_bodies {
        let split_at = oids.len().min(40);
        run_chunk(&oids[..split_at], true)?;
        run_chunk(&oids[split_at..], false)?;
    } else {
        run_chunk(oids, false)?;
    }

    Ok(CommitMetaBatch {
        first_parents,
        bodies,
    })
}

/// Build `<oid> <first_parent>\n` (or `<oid>\n` for root commits) input for `git diff-tree --stdin`
/// so merge commits compare strictly against their first parent.
/// `reverse_order = false` emits oldest -> newest; `true` emits newest -> oldest (for reverse apply).
fn build_diff_tree_stdin(
    oids: &[String],
    first_parents: &HashMap<String, Option<String>>,
    reverse_order: bool,
) -> Vec<u8> {
    let mut input = String::with_capacity(oids.len() * 84);
    let mut push_oid = |oid: &String| {
        input.push_str(oid);
        if let Some(Some(parent)) = first_parents.get(oid) {
            input.push(' ');
            input.push_str(parent);
        }
        input.push('\n');
    };
    if reverse_order {
        for oid in oids {
            push_oid(oid);
        }
    } else {
        for oid in oids.iter().rev() {
            push_oid(oid);
        }
    }
    input.into_bytes()
}

fn empty_tree_oid(root: &Path) -> Result<String, String> {
    let mut cmd = read_command(root);
    cmd.args(["hash-object", "-t", "tree", "--stdin"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let out = cmd.git_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(crate::git::failure(
            tr!(REVISION_FAILED_COMPUTE_EMPTY_TREE_ID),
            &out,
        ));
    }
    let oid = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !is_oid(oid.as_bytes()) {
        return Err(tr!(REVISION_FAILED_COMPUTE_EMPTY_TREE_ID).into());
    }
    Ok(oid)
}

/// Check whether `oids` (ordered newest -> oldest) form a closed contiguous commit range
/// `base..newest` whose exact commit set equals `oids`. Returns `Some(base_tree_or_commit)` when true.
fn contiguous_range_base(
    root: &Path,
    oids: &[String],
    oldest_parent: Option<&str>,
) -> Result<Option<String>, String> {
    if oids.len() < 2 {
        return Ok(None);
    }
    let newest = &oids[0];
    let mut cmd = read_command(root);
    cmd.args(["rev-list", "--no-commit-header"])
        .arg(format!("--max-count={}", oids.len() + 1));
    if let Some(base) = oldest_parent {
        cmd.arg(format!("{base}..{newest}"));
    } else {
        cmd.arg(newest);
    }
    let Ok(data) = run(&mut cmd) else {
        return Ok(None);
    };
    let listed: Vec<&str> = std::str::from_utf8(&data)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if listed.len() != oids.len() {
        return Ok(None);
    }
    let expected: HashSet<&str> = oids.iter().map(String::as_str).collect();
    if listed.iter().all(|oid| expected.contains(oid)) {
        match oldest_parent {
            Some(base) => Ok(Some(base.to_owned())),
            None => Ok(Some(empty_tree_oid(root)?)),
        }
    } else {
        Ok(None)
    }
}

/// Merge a flat sequence of changed files ordered oldest -> newest across multiple non-contiguous commits.
fn merge_changed_files_flat(files: Vec<ChangedFile>) -> Vec<ChangedFile> {
    let mut by_path: BTreeMap<PathBuf, ChangedFile> = BTreeMap::new();
    for file in files {
        if let Some(prev) = &file.previous_path
            && let Some(existing) = by_path.remove(prev)
        {
            let status = if existing.status.starts_with('A') {
                "A".to_owned()
            } else {
                file.status.clone()
            };
            let previous_path = if existing.status.starts_with('A') {
                None
            } else {
                existing.previous_path.or(file.previous_path.clone())
            };
            by_path.insert(
                file.path.clone(),
                ChangedFile {
                    path: file.path,
                    status,
                    previous_path,
                },
            );
            continue;
        }
        if let Some(existing) = by_path.get_mut(&file.path) {
            match (
                existing.status.as_bytes().first(),
                file.status.as_bytes().first(),
            ) {
                (Some(b'A'), Some(b'D')) => {
                    existing.status = "M".to_owned();
                }
                (Some(b'A'), _) => {}
                (Some(b'D'), Some(b'A')) => {
                    existing.status = "M".to_owned();
                }
                _ => {
                    existing.status = file.status;
                }
            }
        } else {
            by_path.insert(file.path.clone(), file);
        }
    }
    by_path.into_values().collect()
}

/// A single walk produces the message and the exact first-parent file list,
/// including renames, empty commits and merges. The NUL after the body belongs
/// to `-z`; only the separator *before the status* may be stripped.
pub(crate) fn single_commit_changes(
    root: &Path,
    oid: &str,
    speculative: Option<&dyn Fn() -> bool>,
) -> Result<CommitChangesBundle, String> {
    let view = single_commit_view(root, oid, speculative)?;
    if view.missing_parent.is_some() {
        return Err(missing_parent_error());
    }
    Ok(view.bundle)
}

fn single_commit_view(
    root: &Path,
    oid: &str,
    speculative: Option<&dyn Fn() -> bool>,
) -> Result<CommitChangesView, String> {
    if !is_oid(oid.as_bytes()) {
        return Err(tr!(INVALID_COMMIT_ID).into());
    }
    let mut cmd = read_command(root);
    cmd.args([
        "-c",
        "log.showRoot=false",
        "log",
        "--no-walk=unsorted",
        "--no-show-signature",
        "--no-notes",
        "--no-color",
        "--no-decorate",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=none",
        "--find-renames",
        "--first-parent",
        "--name-status",
        "-z",
        "--format=%H%x00%P%x00%b",
        oid,
        "--",
    ]);
    let data = match speculative {
        Some(current) => speculative_log(&mut cmd, current).ok_or_else(String::new)?,
        None => match bounded_changes_output(&mut cmd) {
            Ok(data) => data,
            Err(error) => {
                let Ok(Comparison::MissingParent { parent, object }) = comparison_view(root, oid)
                else {
                    return Err(error);
                };
                return Ok(commit_changes_view(
                    oid,
                    raw_commit_body(&object),
                    Vec::new(),
                    Some(parent),
                ));
            }
        },
    };
    let invalid = || tr!(REVISION_GIT_RETURNED_INCOMPLETE_COMMIT_RECORD).to_owned();
    let (hash, rest) = split_nul(&data).ok_or_else(invalid)?;
    let (parents, rest) = split_nul(rest).ok_or_else(invalid)?;
    let (body, rest) = split_nul(rest).ok_or_else(invalid)?;
    if !hash.eq_ignore_ascii_case(oid.as_bytes()) {
        return Err(invalid());
    }
    // log treats a shallow boundary as a root. Only the stored header can
    // prove it is really a root, or supply the actual first parent.
    let (files, missing_parent) = if parents.is_empty() {
        if speculative.is_some() {
            return Err(String::new());
        }
        match comparison_view(root, oid)? {
            Comparison::Ready(mut cmd) => (changed_files_from(&mut cmd)?, None),
            Comparison::MissingParent { parent, .. } => (Vec::new(), Some(parent)),
        }
    } else {
        let rows = rest
            .strip_prefix(b"\r\n")
            .or_else(|| rest.strip_prefix(b"\n"))
            .unwrap_or(rest);
        if speculative.is_some() && rows.iter().filter(|&&b| b == 0).take(4097).count() > 4096 {
            return Err(String::new());
        }
        (parse_name_status_z(rows)?, None)
    };
    Ok(commit_changes_view(oid, body, files, missing_parent))
}

// Even a no-patch log can fail to format a commit with a missing parent.
fn raw_commit_body(object: &[u8]) -> &[u8] {
    let Some(header_end) = object.windows(2).position(|pair| pair == b"\n\n") else {
        return &[];
    };
    let message = &object[header_end + 2..];
    let mut body_start = 0;
    let mut subject_started = false;
    for line in message.split_inclusive(|&byte| byte == b'\n') {
        body_start += line.len();
        let blank = line.iter().all(u8::is_ascii_whitespace);
        if blank && subject_started {
            break;
        }
        subject_started |= !blank;
    }
    &message[body_start..]
}

fn commit_changes_view(
    oid: &str,
    body: &[u8],
    files: Vec<ChangedFile>,
    missing_parent: Option<MissingCommitParent>,
) -> CommitChangesView {
    let mut bodies = BTreeMap::new();
    let body = String::from_utf8_lossy(body);
    if !body.trim().is_empty() {
        bodies.insert(oid.to_owned(), body.trim().to_owned());
    }
    CommitChangesView {
        bundle: CommitChangesBundle {
            files,
            bodies,
            contiguous: true,
            parent_groups: Vec::new(),
        },
        missing_parent,
    }
}

pub fn changes_for_display(
    root: &Path,
    oids: &[String],
    include_parents: bool,
) -> Result<CommitChangesView, String> {
    if let [oid] = oids {
        let mut view = single_commit_view(root, oid, None)?;
        if include_parents && view.missing_parent.is_none() {
            view.bundle.parent_groups = changed_files_to_parents(root, oid).unwrap_or_default();
        }
        return Ok(view);
    }
    Ok(CommitChangesView {
        bundle: changed_files_for_commits(root, oids)?,
        missing_parent: None,
    })
}

// Never install a partial file list. Context actions operate on the complete
// set of paths, so truncating at an arbitrary record could change their scope.
fn bounded_changes_output(cmd: &mut Command) -> Result<Vec<u8>, String> {
    let (bytes, truncated) = crate::git::read_bounded(
        cmd.stdin(Stdio::null()),
        32 * 1024 * 1024,
        tr!(GIT_HISTORY_READ_FAILED),
    )?;
    if truncated {
        return Err(tr!(REVISION_CHANGE_LIST_TOO_LARGE).into());
    }
    Ok(bytes)
}

/// Speculative reads must never wait indefinitely for partial clones, slow
/// mounts or particularly expensive rename detection. Failure is a cache miss.
fn speculative_log(cmd: &mut Command, current: &dyn Fn() -> bool) -> Option<Vec<u8>> {
    use std::time::{Duration, Instant};
    const LIMIT: u64 = 256 * 1024;
    let mut child = cmd
        .env("GIT_NO_LAZY_FETCH", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .git_spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let started = Instant::now();
    std::thread::scope(|scope| {
        let reader = scope.spawn(move || {
            let mut bytes = Vec::new();
            stdout.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
            (bytes.len() as u64 <= LIMIT).then_some(bytes)
        });
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return reader.join().ok().flatten(),
                Ok(Some(_)) => return None,
                Ok(None) if current() && started.elapsed() < Duration::from_millis(300) => {
                    std::thread::sleep(Duration::from_millis(3));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
    })
}

/// Load aggregated changed files and commit message bodies for one or more selected commits
/// (`oids` ordered newest -> oldest).
pub fn changed_files_for_commits(
    root: &Path,
    oids: &[String],
) -> Result<CommitChangesBundle, String> {
    if oids.is_empty() {
        return Ok(CommitChangesBundle::default());
    }
    if let [oid] = oids {
        return single_commit_changes(root, oid, None);
    }
    let meta = read_commit_meta_batch(root, oids, true)?;
    let oldest = oids.last().expect("at least two oids");
    let oldest_parent = meta.first_parents.get(oldest).and_then(|p| p.as_deref());
    if let Some(base) = contiguous_range_base(root, oids, oldest_parent)? {
        let mut cmd = diff_tree(root);
        cmd.args([&base, &oids[0]]);
        let files = changed_files_from(&mut cmd)?;
        return Ok(CommitChangesBundle {
            files,
            bodies: meta.bodies,
            contiguous: true,
            parent_groups: Vec::new(),
        });
    }
    // Single-process batch diff-tree across all non-contiguous commits in oldest -> newest order.
    let stdin_data = build_diff_tree_stdin(oids, &meta.first_parents, false);
    let mut cmd = diff_tree(root);
    cmd.args(["--name-status", "-z", "--stdin"]);
    let raw = run_with_stdin(&mut cmd, &stdin_data).map_err(|err| {
        if err.contains("bad object") || err.contains("Invalid revision") {
            tr!(REVISION_CANNOT_COMPARE_CHANGES_BECAUSE_PARENT_COMMIT_MISSING).to_owned()
        } else {
            err
        }
    })?;
    let flat_files = parse_name_status_z(&raw)?;
    Ok(CommitChangesBundle {
        files: merge_changed_files_flat(flat_files),
        bodies: meta.bodies,
        contiguous: false,
        parent_groups: Vec::new(),
    })
}

/// Load unified diff for `file` across one or more selected commits (`oids` ordered newest -> oldest).
pub fn file_diff_for_commits(
    root: &Path,
    oids: &[String],
    file: &ChangedFile,
) -> Result<String, String> {
    file_diff_for_commits_with_context(root, oids, file, false)
}

/// 与 `file_diff_for_commits` 相同，当 `full_context` 为 `true` 时拉取完整文件上下文（`--unified=999999`，上限 4 MiB）。
pub fn file_diff_for_commits_with_context(
    root: &Path,
    oids: &[String],
    file: &ChangedFile,
    full_context: bool,
) -> Result<String, String> {
    file_diff_for_commits_with_options(
        root,
        oids,
        file,
        DiffQueryOptions {
            full_context,
            ignore_whitespace: false,
        },
    )
}

/// 按给定 [`DiffQueryOptions`] 读取一个或多个连续/非连续提交的文件差异。
pub fn file_diff_for_commits_with_options(
    root: &Path,
    oids: &[String],
    file: &ChangedFile,
    options: DiffQueryOptions,
) -> Result<String, String> {
    if oids.is_empty() {
        return Ok(String::new());
    }
    if oids.len() == 1 {
        return file_diff_with_options(root, &oids[0], file, options);
    }
    let meta = read_commit_meta_batch(root, oids, false)?;
    let oldest = oids.last().expect("at least two oids");
    let oldest_parent = meta.first_parents.get(oldest).and_then(|p| p.as_deref());
    if let Some(base) = contiguous_range_base(root, oids, oldest_parent)? {
        return compare_file_diff_with_options(root, &base, &oids[0], file, options);
    }
    // 非连续多提交聚合（每个提交各自独立输出补丁，不适用单一旧/新整文件上下文）。
    let stdin_data = build_diff_tree_stdin(oids, &meta.first_parents, false);
    let raw = explicit_read(root, |mut cmd| {
        cmd.args([
            "-c",
            "diff.suppressBlankEmpty=false",
            "diff-tree",
            "--root",
            "-r",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--ignore-submodules=none",
            "--find-renames",
            "--format=commit %h",
            "--stdin",
        ]);
        file_diff_from_with_stdin(
            root,
            &mut cmd,
            file,
            Some(&stdin_data),
            DiffQueryOptions {
                full_context: false,
                ignore_whitespace: options.ignore_whitespace,
            },
        )
    })?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    // When only one commit touched this file, strip the leading `commit <short>` banner so it
    // renders identically to a single-commit diff.
    let commit_headers = raw
        .lines()
        .filter(|line| line.starts_with("commit "))
        .count();
    if commit_headers == 1
        && let Some(idx) = raw.find("\ndiff --git ")
    {
        return Ok(raw[idx + 1..].to_owned());
    }
    Ok(raw)
}

pub(crate) fn changed_files_from(cmd: &mut Command) -> Result<Vec<ChangedFile>, String> {
    let data = bounded_changes_output(cmd.args(["--name-status", "-z", "--"]))?;
    parse_name_status_z(&data)
}

pub(crate) fn parse_name_status_z(data: &[u8]) -> Result<Vec<ChangedFile>, String> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let mut iter = fields(data);
    let mut result = Vec::new();
    while let Some(code) = iter.next() {
        if result.len() >= 200_000 {
            return Err(tr!(REVISION_CHANGE_LIST_TOO_LARGE).into());
        }
        result.push(parse_name_status_record(code, &mut iter)?);
    }
    Ok(result)
}

fn parse_name_status_record<'a>(
    code: &[u8],
    fields: &mut impl Iterator<Item = &'a [u8]>,
) -> Result<ChangedFile, String> {
    let status = std::str::from_utf8(code)
        .map_err(|_| tr!(REVISION_INVALID_GIT_FILE_STATUS))?
        .to_owned();
    let mut next_path =
        || os_string(fields.next().ok_or(tr!(REVISION_MISSING_GIT_FILE_PATH))?).map(PathBuf::from);
    let first = next_path()?;
    let (path, previous_path) = if status.starts_with(['R', 'C']) {
        (next_path()?, Some(first))
    } else {
        (first, None)
    };
    Ok(ChangedFile {
        path,
        status,
        previous_path,
    })
}

pub fn file_diff(root: &Path, oid: &str, file: &ChangedFile) -> Result<String, String> {
    file_diff_with_context(root, oid, file, false)
}

pub fn file_diff_with_context(
    root: &Path,
    oid: &str,
    file: &ChangedFile,
    full_context: bool,
) -> Result<String, String> {
    file_diff_with_options(
        root,
        oid,
        file,
        DiffQueryOptions {
            full_context,
            ignore_whitespace: false,
        },
    )
}

pub fn file_diff_with_options(
    root: &Path,
    oid: &str,
    file: &ChangedFile,
    options: DiffQueryOptions,
) -> Result<String, String> {
    if !is_oid(oid.as_bytes()) {
        return Err(tr!(INVALID_COMMIT_ID).into());
    }
    explicit_read(root, |cmd| {
        let Comparison::Ready(mut cmd) = comparison_using(root, oid, cmd)? else {
            return Err(missing_parent_error());
        };
        file_diff_from_with_options(root, &mut cmd, file, options)
    })
}

// A literal Git path also matches its descendants. Escape the first byte of the basename
// in a top-level glob so Git matches exactly this file, even across file/directory changes.
fn file_pathspec(path: &Path) -> Result<OsString, String> {
    let mut spec = b":(top,glob)".to_vec();
    let mut parts = path.components().peekable();
    if parts.peek().is_none() {
        return Err(tr!(COMMON_FILE_PATH_EMPTY).into());
    }
    while let Some(component) = parts.next() {
        let Component::Normal(name) = component else {
            return Err(tr!(COMMON_FILE_PATH_MUST_BE_INSIDE_WORKTREE).into());
        };
        let last = parts.peek().is_none();
        for (index, &byte) in name.as_encoded_bytes().iter().enumerate() {
            if (last && index == 0) || b"*?[\\".contains(&byte) {
                spec.push(b'\\');
            }
            spec.push(byte);
        }
        if !last {
            spec.push(b'/');
        }
    }
    os_string(&spec)
}

pub(crate) fn file_diff_from_with_options(
    root: &Path,
    cmd: &mut Command,
    file: &ChangedFile,
    options: DiffQueryOptions,
) -> Result<String, String> {
    file_diff_from_with_stdin(root, cmd, file, None, options)
}

fn file_diff_from_with_stdin(
    root: &Path,
    cmd: &mut Command,
    file: &ChangedFile,
    stdin_input: Option<&[u8]>,
    options: DiffQueryOptions,
) -> Result<String, String> {
    cmd.env_remove("GIT_LITERAL_PATHSPECS").arg("--patch");
    if options.full_context {
        cmd.arg("--unified=999999");
    }
    if options.ignore_whitespace {
        cmd.arg("--ignore-all-space");
    }
    cmd.arg("--");
    let limit = if options.full_context {
        FULL_FILE_PATCH_LIMIT
    } else {
        PATCH_LIMIT
    };
    if let Some(old) = &file.previous_path {
        cmd.arg(file_pathspec(old)?);
    }
    cmd.arg(file_pathspec(&file.path)?)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stdin_input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.git_spawn().map_err(|e| e.to_string())?;
    let stdin_pipe = child.stdin.take();
    let stdout = child.stdout.take().expect("piped Git stdout");
    let mut stderr = child.stderr.take().expect("piped Git stderr");
    let (result, error) = std::thread::scope(|scope| {
        let writer = stdin_input.and_then(|bytes| {
            stdin_pipe.map(|mut pipe| {
                scope.spawn(move || {
                    let _ = pipe.write_all(bytes);
                })
            })
        });
        let errors = scope.spawn(move || {
            let mut error = Vec::new();
            let _ = stderr.read_to_end(&mut error);
            error
        });
        let mut output = Vec::new();
        let read = stdout.take(limit + 1).read_to_end(&mut output);
        let truncated = output.len() as u64 > limit;
        if truncated || read.is_err() {
            let _ = child.kill();
        }
        if let Some(handle) = writer {
            let _ = handle.join();
        }
        let status = child.wait();
        let error = errors.join().unwrap_or_default();
        (read.and(status).map(|s| (s, truncated, output)), error)
    });
    let (status, truncated, mut data) = result.map_err(|e| e.to_string())?;
    if truncated {
        data.truncate(limit as usize);
        for part in crate::diff_apply::truncation_notice(options.full_context) {
            data.extend_from_slice(part.as_bytes());
        }
    } else if !status.success() {
        return Err(crate::git::failure_detail(
            tr!(GIT_HISTORY_READ_FAILED),
            status,
            &error,
        ));
    }
    crate::git::diagnostics::report(cmd, &error);
    Ok(crate::text_encoding::preview(root, &data))
}

fn verify_worktree_path(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err(tr!(COMMON_FILE_PATH_EMPTY).into());
    }
    for component in path.components() {
        if !matches!(component, Component::Normal(_)) {
            return Err(tr!(COMMON_FILE_PATH_MUST_BE_INSIDE_WORKTREE).into());
        }
    }
    Ok(())
}

/// List commits touching `path` (following renames) reachable from `HEAD`.
pub fn file_history(root: &Path, path: &Path) -> Result<Vec<Commit>, String> {
    file_history_at(root, "HEAD", path)
}

/// List commits touching `path` (following renames) reachable from `revision` (`"HEAD"` or commit OID).
pub fn file_history_at(root: &Path, revision: &str, path: &Path) -> Result<Vec<Commit>, String> {
    if revision != "HEAD" && !is_oid(revision.as_bytes()) {
        return Err(tr!(REVISION_INVALID_COMMIT_REVISION).into());
    }
    verify_worktree_path(path)?;
    let mut cmd = read_command(root);
    cmd.args([
        "log",
        "--follow",
        "--no-show-signature",
        "--no-color",
        "-z",
        "--max-count=150",
        COMMIT_LOG_FORMAT,
        revision,
        "--",
    ])
    .arg(crate::platform::git_path(path));
    let data = run(&mut cmd)?;
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let mut iter = fields(&data);
    let mut commits = Vec::new();
    while let Some(oid) = iter.next() {
        commits.push(file_history_commit(oid, &mut iter)?);
    }
    mark_unpushed(root, &mut commits);
    Ok(commits)
}

fn file_history_commit<'a>(
    oid: &[u8],
    fields: &mut impl Iterator<Item = &'a [u8]>,
) -> Result<Commit, String> {
    Commit::from_log_fields(
        String::from_utf8_lossy(oid).into_owned(),
        fields,
        tr!(REVISION_GIT_RETURNED_INCOMPLETE_FILE_HISTORY_RECORD),
    )
}

/// Annotate (blame) a file at `revision` (e.g. a commit OID or `"HEAD"`).
/// Uses `--porcelain` (not `--line-porcelain`) and streams stdout with hard row/byte caps
/// (15,000 lines / 16 MiB) so giant or minified files cannot exhaust memory.
pub fn file_blame(root: &Path, revision: &str, path: &Path) -> Result<Vec<BlameLine>, String> {
    const MAX_BLAME_LINES: usize = 15_000;
    const MAX_BLAME_BYTES: usize = 16 * 1024 * 1024;
    if revision != "HEAD" && !is_oid(revision.as_bytes()) {
        return Err(tr!(REVISION_INVALID_COMMIT_REVISION).into());
    }
    verify_worktree_path(path)?;
    let mut cmd = read_command(root);
    cmd.args(["blame", "--porcelain", revision, "--"])
        .arg(crate::platform::git_path(path))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.git_spawn().map_err(|e| e.to_string())?;
    let stdout = child.stdout.take().expect("piped Git stdout");
    let stderr = child.stderr.take().expect("piped Git stderr");

    // Cache commit metadata (`oid -> (author, date, summary)`) emitted on first occurrence.
    let mut commit_meta: HashMap<String, (String, String, String)> = HashMap::new();
    let mut lines: Vec<BlameLine> = Vec::new();
    let mut cur_oid = String::new();
    let mut cur_line: usize = 0;

    let (status_res, truncated, err_bytes) = std::thread::scope(|scope| {
        let err_handle = scope.spawn(move || crate::git::diagnostics::drain(stderr));
        let mut reader = std::io::BufReader::new(stdout);
        let mut raw_buf = Vec::new();
        let mut total_bytes = 0usize;
        let mut truncated = false;
        let mut io_err: Option<std::io::Error> = None;

        loop {
            raw_buf.clear();
            match std::io::BufRead::read_until(&mut reader, b'\n', &mut raw_buf) {
                Ok(0) => break,
                Ok(n) => {
                    total_bytes = total_bytes.saturating_add(n);
                    if total_bytes > MAX_BLAME_BYTES {
                        truncated = true;
                        break;
                    }
                    let line_bytes = raw_buf
                        .strip_suffix(b"\n")
                        .unwrap_or(&raw_buf)
                        .strip_suffix(b"\r")
                        .unwrap_or_else(|| raw_buf.strip_suffix(b"\n").unwrap_or(&raw_buf));
                    let raw = String::from_utf8_lossy(line_bytes);
                    if let Some(content) = raw.strip_prefix('\t') {
                        let (author, date, summary) = commit_meta
                            .get(&cur_oid)
                            .cloned()
                            .unwrap_or_else(|| (String::new(), String::new(), String::new()));
                        lines.push(BlameLine {
                            oid: cur_oid.clone(),
                            author,
                            date,
                            summary,
                            line_number: cur_line,
                            content: content.to_owned(),
                        });
                        if lines.len() >= MAX_BLAME_LINES {
                            truncated = true;
                            break;
                        }
                        continue;
                    }
                    if let Some(author) = raw.strip_prefix("author ") {
                        commit_meta.entry(cur_oid.clone()).or_default().0 = author.to_owned();
                    } else if let Some(ts) = raw.strip_prefix("author-time ") {
                        if let Ok(secs) = ts.trim().parse::<i64>() {
                            let date = chrono::DateTime::from_timestamp(secs, 0)
                                .map(|dt| dt.format("%Y-%m-%d").to_string())
                                .unwrap_or_default();
                            commit_meta.entry(cur_oid.clone()).or_default().1 = date;
                        }
                    } else if let Some(summary) = raw.strip_prefix("summary ") {
                        commit_meta.entry(cur_oid.clone()).or_default().2 = summary.to_owned();
                    } else {
                        let mut parts = raw.split_whitespace();
                        if let Some(first) = parts.next()
                            && is_oid(first.as_bytes())
                        {
                            cur_oid = first.to_owned();
                            let _orig = parts.next();
                            if let Some(final_line) =
                                parts.next().and_then(|s| s.parse::<usize>().ok())
                            {
                                cur_line = final_line;
                            }
                        }
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    io_err = Some(err);
                    break;
                }
            }
        }
        if truncated || io_err.is_some() {
            let _ = child.kill();
        }
        let status = child.wait();
        let err = err_handle.join().unwrap_or_default();
        (io_err.map(Err).unwrap_or(status), truncated, err)
    });

    let status = status_res.map_err(|e| e.to_string())?;
    if !truncated && !status.success() {
        return Err(crate::git::failure_detail(
            tr!(GIT_HISTORY_READ_FAILED),
            status,
            &err_bytes,
        ));
    }
    crate::git::diagnostics::report(&cmd, &err_bytes);
    Ok(lines)
}

/// List files changed between two arbitrary commits (`from_oid` -> `to_oid`).
pub fn compare_revisions(
    root: &Path,
    from_oid: &str,
    to_oid: &str,
) -> Result<Vec<ChangedFile>, String> {
    if !is_oid(from_oid.as_bytes()) || !is_oid(to_oid.as_bytes()) {
        return Err(tr!(REVISION_INVALID_COMMIT_ID_COMPARISON).into());
    }
    explicit_read(root, |cmd| {
        changed_files_from(diff_tree_from(cmd).args([from_oid, to_oid]))
    })
}

/// Read the unified diff for a single file between two arbitrary commits (`from_oid` -> `to_oid`).
pub fn compare_file_diff(
    root: &Path,
    from_oid: &str,
    to_oid: &str,
    file: &ChangedFile,
) -> Result<String, String> {
    compare_file_diff_with_context(root, from_oid, to_oid, file, false)
}

pub fn compare_file_diff_with_context(
    root: &Path,
    from_oid: &str,
    to_oid: &str,
    file: &ChangedFile,
    full_context: bool,
) -> Result<String, String> {
    compare_file_diff_with_options(
        root,
        from_oid,
        to_oid,
        file,
        DiffQueryOptions {
            full_context,
            ignore_whitespace: false,
        },
    )
}

pub fn compare_file_diff_with_options(
    root: &Path,
    from_oid: &str,
    to_oid: &str,
    file: &ChangedFile,
    options: DiffQueryOptions,
) -> Result<String, String> {
    if !is_oid(from_oid.as_bytes()) || !is_oid(to_oid.as_bytes()) {
        return Err(tr!(REVISION_INVALID_COMMIT_ID_COMPARISON).into());
    }
    explicit_read(root, |cmd| {
        file_diff_from_with_options(
            root,
            diff_tree_from(cmd).args([from_oid, to_oid]),
            file,
            options,
        )
    })
}

fn diff_working_tree_cmd(mut cmd: Command, from_oid: &str) -> Result<Command, String> {
    if !is_oid(from_oid.as_bytes()) {
        return Err(tr!(REVISION_INVALID_COMMIT_ID_COMPARISON).into());
    }
    cmd.args([
        "-c",
        "diff.suppressBlankEmpty=false",
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--ignore-submodules=none",
        "--find-renames",
        from_oid,
    ]);
    Ok(cmd)
}

/// List files differing between commit `from_oid` and the current working tree.
pub fn compare_with_working_tree(root: &Path, from_oid: &str) -> Result<Vec<ChangedFile>, String> {
    explicit_read(root, |cmd| {
        changed_files_from(&mut diff_working_tree_cmd(cmd, from_oid)?)
    })
}

/// Read the unified diff for a single file between commit `from_oid` and the current working tree.
pub fn compare_working_tree_file_diff(
    root: &Path,
    from_oid: &str,
    file: &ChangedFile,
) -> Result<String, String> {
    compare_working_tree_file_diff_with_options(root, from_oid, file, DiffQueryOptions::default())
}

pub fn compare_working_tree_file_diff_with_options(
    root: &Path,
    from_oid: &str,
    file: &ChangedFile,
    options: DiffQueryOptions,
) -> Result<String, String> {
    explicit_read(root, |cmd| {
        file_diff_from_with_options(
            root,
            &mut diff_working_tree_cmd(cmd, from_oid)?,
            file,
            options,
        )
    })
}

/// Return all parents of `oid` in stored commit header order.
pub(crate) fn commit_parents(root: &Path, oid: &str) -> Result<Vec<String>, String> {
    if !is_oid(oid.as_bytes()) {
        return Err(tr!(INVALID_COMMIT_ID).into());
    }
    let object = run(read_command(root).args(["cat-file", "commit", oid]))?;
    let mut parents = Vec::new();
    for line in object
        .split(|&b| b == b'\n')
        .take_while(|line| !line.is_empty())
    {
        if let Some(raw) = line.strip_prefix(b"parent ") {
            let parent =
                std::str::from_utf8(raw).map_err(|_| tr!(REVISION_INVALID_PARENT_COMMIT_ID))?;
            if !is_oid(parent.as_bytes()) {
                return Err(tr!(REVISION_INVALID_PARENT_COMMIT_ID).into());
            }
            parents.push(parent.to_owned());
        }
    }
    Ok(parents)
}

/// List changed files relative to every parent of a merge commit (`parents.len() > 1`).
pub fn changed_files_to_parents(root: &Path, oid: &str) -> Result<Vec<ParentChangesGroup>, String> {
    let parents = commit_parents(root, oid)?;
    if parents.len() <= 1 {
        return Ok(Vec::new());
    }
    let mut groups = Vec::with_capacity(parents.len());
    for (idx, parent_oid) in parents.into_iter().enumerate() {
        let mut cmd = diff_tree(root);
        cmd.args([&parent_oid, oid]);
        let files = changed_files_from(&mut cmd)?;
        groups.push(ParentChangesGroup {
            parent_oid,
            parent_index: idx + 1,
            files,
        });
    }
    Ok(groups)
}

/// Read the unified diff for `file` between a specific `parent_oid` and `oid`.
pub fn file_diff_to_parent(
    root: &Path,
    parent_oid: &str,
    oid: &str,
    file: &ChangedFile,
) -> Result<String, String> {
    file_diff_to_parent_with_context(root, parent_oid, oid, file, false)
}

pub fn file_diff_to_parent_with_context(
    root: &Path,
    parent_oid: &str,
    oid: &str,
    file: &ChangedFile,
    full_context: bool,
) -> Result<String, String> {
    file_diff_to_parent_with_options(
        root,
        parent_oid,
        oid,
        file,
        DiffQueryOptions {
            full_context,
            ignore_whitespace: false,
        },
    )
}

pub fn file_diff_to_parent_with_options(
    root: &Path,
    parent_oid: &str,
    oid: &str,
    file: &ChangedFile,
    options: DiffQueryOptions,
) -> Result<String, String> {
    if !is_oid(parent_oid.as_bytes()) || !is_oid(oid.as_bytes()) {
        return Err(tr!(INVALID_COMMIT_ID).into());
    }
    compare_file_diff_with_options(root, parent_oid, oid, file, options)
}

/// Load aggregated changed files with optional per-parent groups for merge commits.
pub fn changed_files_for_commits_with_parents(
    root: &Path,
    oids: &[String],
    include_parents: bool,
) -> Result<CommitChangesBundle, String> {
    let mut bundle = changed_files_for_commits(root, oids)?;
    if include_parents && oids.len() == 1 {
        bundle.parent_groups = changed_files_to_parents(root, &oids[0]).unwrap_or_default();
    }
    Ok(bundle)
}

pub(crate) fn git_path_spec_arg(oid: &str, path: &Path) -> Result<OsString, String> {
    verify_worktree_path(path)?;
    let mut spec = OsString::from(oid);
    spec.push(":");
    let mut first = true;
    for component in path.components() {
        if let Component::Normal(part) = component {
            if !first {
                spec.push("/");
            }
            first = false;
            spec.push(part);
        }
    }
    Ok(spec)
}

pub(crate) fn revision_has_file(root: &Path, oid: &str, path: &Path) -> Result<bool, String> {
    let spec = git_path_spec_arg(oid, path)?;
    let out = read_command(root)
        .args(["cat-file", "-e"])
        .arg(spec)
        .git_output()
        .map_err(|e| e.to_string())?;
    Ok(out.status.success())
}

// Only explicit reads may fetch promised objects. Rebuild the command for each attempt.
fn explicit_read<T>(root: &Path, read: impl Fn(Command) -> Result<T, String>) -> Result<T, String> {
    match read(read_command(root)) {
        Ok(data) => Ok(data),
        Err(original) => retry_promised(root, read)?.ok_or(original),
    }
}

// A missing path and a missing promised blob need different recovery.
fn tree_has_blob(root: &Path, revision: &str, path: &Path) -> Result<bool, String> {
    let entry = run(read_command(root)
        .args(["ls-tree", "-z", revision, "--"])
        .arg(path))?;
    Ok(entry.split(|b| *b == b' ').nth(1) == Some(b"blob"))
}

pub(crate) enum BlobFailure {
    Missing(String),
    Download(String),
}

pub(crate) fn explicit_blob<T>(
    root: &Path,
    revision: &str,
    path: &Path,
    read: impl Fn(Command) -> Result<T, String>,
) -> Result<T, BlobFailure> {
    let original = match read(read_command(root)) {
        Ok(data) => return Ok(data),
        Err(e) => e,
    };
    if !tree_has_blob(root, revision, path).unwrap_or(false) {
        return Err(BlobFailure::Missing(original));
    }
    retry_promised(root, read)
        .map_err(BlobFailure::Download)?
        .ok_or(BlobFailure::Missing(original))
}

fn retry_promised<T>(
    root: &Path,
    read: impl Fn(Command) -> Result<T, String>,
) -> Result<Option<T>, String> {
    let config = git::run(read_command(root).args([
        "config",
        "--bool",
        "--get-regexp",
        r"^remote\..+\.promisor$",
    ]))?;
    let Some(remote) = config.stdout.split(|b| *b == b'\n').find_map(|row| {
        std::str::from_utf8(row)
            .ok()?
            .strip_prefix("remote.")?
            .strip_suffix(".promisor true")
    }) else {
        return Ok(None);
    };
    let identity = git::worktree_identity(root)?;
    let attempt = || {
        let mut cmd = git::read_remote_command(root, OsStr::new(remote))?;
        cmd.env("GIT_NO_LAZY_FETCH", "0");
        read(cmd)
    };
    if let Ok(data) = attempt() {
        return Ok(Some(data));
    }
    std::thread::sleep(std::time::Duration::from_millis(250));
    if identity != git::worktree_identity(root)? {
        return Err(tr!(TOOLS_BLOB_RETRY).into());
    }
    attempt().map(Some).map_err(|error| {
        format!(
            "{} {}",
            tr!(TOOLS_BLOB_RETRY),
            git::redact_urls_in_text(&error)
        )
    })
}

/// Read a file's snapshot content at a specific commit OID (read-only, capped at `MAX_PREVIEW_BYTES`).
pub fn file_content_at_revision(
    root: &Path,
    oid: &str,
    path: &Path,
) -> Result<ProjectFileContent, String> {
    if !is_oid(oid.as_bytes()) {
        return Err(tr!(INVALID_COMMIT_ID).into());
    }
    let spec = git_path_spec_arg(oid, path)?;
    // Check object size first to avoid buffering gigantic blobs.
    let size_out = explicit_blob(root, oid, path, |mut cmd| {
        let out = git::run(cmd.args(["cat-file", "-s"]).arg(&spec))?;
        if !out.status.success() {
            let task = tr_format!(
                RevisionDoesNotContainFile,
                value = oid.get(..8).unwrap_or(oid),
                path = path.display()
            );
            return Err(git::failure(&task, &out));
        }
        Ok(out)
    })
    .map_err(|error| match error {
        BlobFailure::Missing(e) | BlobFailure::Download(e) => e,
    })?;
    let total_bytes: u64 = String::from_utf8_lossy(&size_out.stdout)
        .trim()
        .parse()
        .unwrap_or(0);

    let (buf, truncated) = crate::git::read_bounded(
        read_command(root).args(["cat-file", "blob"]).arg(&spec),
        MAX_PREVIEW_BYTES,
        tr!(GIT_HISTORY_READ_FAILED),
    )?;
    let sample_len = buf.len().min(8192);
    let codec = crate::text_encoding::Codec::detect(root, &buf);
    if !codec.utf16() && buf[..sample_len].contains(&0) {
        return Ok(ProjectFileContent::Binary {
            total_bytes: total_bytes.max(buf.len() as u64),
        });
    }
    let content = codec.display(&buf);
    Ok(ProjectFileContent::Text {
        content,
        total_bytes: total_bytes.max(buf.len() as u64),
        truncated,
    })
}

pub(crate) fn read_blob_bounded(
    root: &Path,
    spec: &OsString,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    read_blob_command(read_command(root), spec, max_bytes)
}

pub(crate) fn read_blob_command(
    mut cmd: Command,
    spec: &OsString,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    crate::git::read_bounded(
        cmd.args(["cat-file", "blob"]).arg(spec),
        max_bytes,
        tr!(GIT_HISTORY_READ_FAILED),
    )
    .map(|(bytes, _)| bytes)
}

fn run_no_index_diff(
    root: &Path,
    left: &Path,
    right: &Path,
    display_left: &str,
    display_right: &str,
    options: DiffQueryOptions,
) -> Result<String, String> {
    let mut cmd = read_command(root);
    cmd.args([
        "-c",
        "diff.suppressBlankEmpty=false",
        "diff",
        "--no-index",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ]);
    if options.full_context {
        cmd.arg("--unified=999999");
    }
    if options.ignore_whitespace {
        cmd.arg("--ignore-all-space");
    }
    cmd.arg("--")
        .arg(crate::platform::git_path_for(root, left))
        .arg(crate::platform::git_path_for(root, right))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let limit = if options.full_context {
        FULL_FILE_PATCH_LIMIT
    } else {
        PATCH_LIMIT
    };
    let mut child = cmd.git_spawn().map_err(|e| e.to_string())?;
    let stdout = child.stdout.take().expect("piped Git stdout");
    let mut stderr = child.stderr.take().expect("piped Git stderr");
    let (res, err) = std::thread::scope(|scope| {
        let err_handle = scope.spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf);
            buf
        });
        let mut out = Vec::new();
        let read = stdout.take(limit + 1).read_to_end(&mut out);
        let truncated = out.len() as u64 > limit;
        if truncated || read.is_err() {
            let _ = child.kill();
        }
        let status = child.wait();
        let err = err_handle.join().unwrap_or_default();
        (read.and(status).map(|s| (s, truncated, out)), err)
    });
    let (status, truncated, mut data) = res.map_err(|e| e.to_string())?;
    // `git diff --no-index` exits 0 when identical and 1 when differences exist.
    if truncated {
        data.truncate(limit as usize);
        for part in crate::diff_apply::truncation_notice(options.full_context) {
            data.extend_from_slice(part.as_bytes());
        }
    } else if !matches!(status.code(), Some(0 | 1)) {
        return Err(crate::git::failure_detail(
            tr!(GIT_HISTORY_READ_FAILED),
            status,
            &err,
        ));
    }
    crate::git::diagnostics::report(&cmd, &err);
    let raw = crate::text_encoding::preview(root, &data);
    if raw.trim().is_empty() {
        return Ok(String::new());
    }
    // 仅在 diff 文件头阶段（进入 `@@ ` Hunk 正文之前）归一化临时路径，避免误篡改 Markdown/YAML 正文里的 `--- `/`+++ ` 行。
    let mut normalized = String::with_capacity(raw.len());
    let mut in_header = true;
    for line in raw.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            in_header = true;
            normalized.push_str(&format!("diff --git a/{display_left} b/{display_right}\n"));
        } else if in_header && line.starts_with("@@ ") {
            in_header = false;
            normalized.push_str(line);
        } else if in_header && line.starts_with("--- ") {
            let target = if left == Path::new("/dev/null") {
                "/dev/null".to_owned()
            } else {
                format!("a/{display_left}")
            };
            normalized.push_str(&format!("--- {target}\n"));
        } else if in_header && line.starts_with("+++ ") {
            let target = if right == Path::new("/dev/null") {
                "/dev/null".to_owned()
            } else {
                format!("b/{display_right}")
            };
            normalized.push_str(&format!("+++ {target}\n"));
        } else {
            normalized.push_str(line);
        }
    }
    Ok(normalized)
}

/// Compare a changed file from selected commit(s) (either After or Before revision) against the
/// current local working-tree file on disk, matching Rebased's "Compare with Local" and
/// "Compare Before with Local".
pub fn diff_commit_file_with_local(
    root: &Path,
    oids: &[String],
    file: &ChangedFile,
    use_before: bool,
    explicit_parent: Option<&str>,
) -> Result<LocalCompareDiff, String> {
    diff_commit_file_with_local_with_context(root, oids, file, use_before, explicit_parent, false)
}

pub fn diff_commit_file_with_local_with_context(
    root: &Path,
    oids: &[String],
    file: &ChangedFile,
    use_before: bool,
    explicit_parent: Option<&str>,
    full_context: bool,
) -> Result<LocalCompareDiff, String> {
    diff_commit_file_with_local_with_options(
        root,
        oids,
        file,
        use_before,
        explicit_parent,
        DiffQueryOptions {
            full_context,
            ignore_whitespace: false,
        },
    )
}

pub fn diff_commit_file_with_local_with_options(
    root: &Path,
    oids: &[String],
    file: &ChangedFile,
    use_before: bool,
    explicit_parent: Option<&str>,
    options: DiffQueryOptions,
) -> Result<LocalCompareDiff, String> {
    if oids.is_empty() {
        return Err(tr!(REVISION_NO_COMMIT_SELECTED).into());
    }
    for oid in oids {
        if !is_oid(oid.as_bytes()) {
            return Err(tr!(INVALID_COMMIT_ID).into());
        }
    }
    verify_worktree_path(&file.path)?;
    if let Some(old) = &file.previous_path {
        verify_worktree_path(old)?;
    }

    let (left_oid, left_path, fallback_path) = if use_before {
        let before_oid = if let Some(parent) = explicit_parent {
            if !is_oid(parent.as_bytes()) {
                return Err(tr!(REVISION_INVALID_PARENT_COMMIT_ID_REVISION).into());
            }
            Some(parent.to_owned())
        } else if oids.len() == 1 {
            commit_parents(root, &oids[0])?.into_iter().next()
        } else {
            let meta = read_commit_meta_batch(root, oids, false)?;
            let oldest = oids.last().expect("non-empty");
            meta.first_parents.get(oldest).cloned().flatten()
        };
        let primary = file
            .previous_path
            .clone()
            .unwrap_or_else(|| file.path.clone());
        (before_oid, primary, file.path.clone())
    } else {
        let primary = file.path.clone();
        let fallback = file
            .previous_path
            .clone()
            .unwrap_or_else(|| file.path.clone());
        (Some(oids[0].clone()), primary, fallback)
    };

    let left_exists = match left_oid.as_deref() {
        Some(oid) => tree_has_blob(root, oid, &left_path)?,
        None => false,
    };

    // Match Rebased's ShowDiffWithLocalAction: prefer primary path on disk, gracefully fall back on rename.
    let local_path = if root.join(&left_path).is_file() {
        left_path.clone()
    } else if root.join(&fallback_path).is_file() {
        fallback_path.clone()
    } else {
        file.path.clone()
    };
    let abs_local = root.join(&local_path);
    let right_exists = abs_local.is_file();

    let rev_tag = match left_oid.as_deref() {
        Some(oid) => oid.get(..8).unwrap_or(oid).to_owned(),
        None => "empty".to_owned(),
    };
    let left_label = if use_before {
        format!("{rev_tag} (Before)  {}", left_path.display())
    } else {
        format!("{rev_tag}  {}", left_path.display())
    };
    let right_label = format!("Local  {}", local_path.display());

    if !left_exists && !right_exists {
        return Ok(LocalCompareDiff {
            left_oid,
            left_label,
            right_label,
            local_path,
            diff: String::new(),
            left_exists: false,
            right_exists: false,
        });
    }

    let diff = if left_exists && left_path == local_path {
        // Fast path: direct `git diff <rev> -- <path>` with zero temp files.
        let oid = left_oid.as_deref().expect("left exists");
        let probe = ChangedFile {
            path: left_path.clone(),
            status: "M".to_owned(),
            previous_path: None,
        };
        compare_working_tree_file_diff_with_options(root, oid, &probe, options)?
    } else if !left_exists && right_exists {
        run_no_index_diff(
            root,
            Path::new("/dev/null"),
            &abs_local,
            &left_path.display().to_string(),
            &local_path.display().to_string(),
            options,
        )?
    } else {
        // Rename where disk only has the other path: materialize the blob to a secure temp file with 2 MiB cap.
        let oid = left_oid.as_deref().expect("left exists");
        let spec = git_path_spec_arg(oid, &left_path)?;
        let blob = explicit_read(root, |cmd| read_blob_command(cmd, &spec, MAX_PREVIEW_BYTES))?;
        let mut tmp_file = tempfile::NamedTempFile::new()
            .map_err(|e| tr_format!(RevisionFailedCreateTemporaryComparisonFile, e))?;
        tmp_file
            .write_all(&blob)
            .and_then(|_| tmp_file.flush())
            .map_err(|e| tr_format!(RevisionFailedWriteTemporaryComparisonFile, e))?;
        let right_arg = if right_exists {
            abs_local.as_path()
        } else {
            Path::new("/dev/null")
        };
        run_no_index_diff(
            root,
            tmp_file.path(),
            right_arg,
            &left_path.display().to_string(),
            &local_path.display().to_string(),
            options,
        )?
    };

    Ok(LocalCompareDiff {
        left_oid,
        left_label,
        right_label,
        local_path,
        diff,
        left_exists,
        right_exists,
    })
}

/// Build a unified patch for one or more selected `files` from `oids` (ordered newest -> oldest).
/// When `binary` is true, passes `--binary` so patches can be faithfully applied with `git apply`.
pub fn build_files_patch(
    root: &Path,
    oids: &[String],
    files: &[ChangedFile],
    binary: bool,
    explicit_parent: Option<&str>,
) -> Result<String, String> {
    build_files_patch_ordered(root, oids, files, binary, explicit_parent, false)
}

/// 与 `build_files_patch` 相同，但当选中多个非连续提交时可通过 `reverse_non_contiguous`
/// 控制补丁拼接顺序（反向应用 `git apply --reverse` 时须按 newest -> oldest 逆序生成）。
pub(crate) fn build_files_patch_ordered(
    root: &Path,
    oids: &[String],
    files: &[ChangedFile],
    binary: bool,
    explicit_parent: Option<&str>,
    reverse_non_contiguous: bool,
) -> Result<String, String> {
    if oids.is_empty() || files.is_empty() {
        return Err(tr!(COMMON_NO_COMMIT_OR_FILE_SELECTED).into());
    }
    let mut specs = Vec::new();
    let mut seen = HashSet::new();
    for file in files {
        if let Some(old) = &file.previous_path
            && seen.insert(old.clone())
        {
            specs.push(file_pathspec(old)?);
        }
        if seen.insert(file.path.clone()) {
            specs.push(file_pathspec(&file.path)?);
        }
    }

    let run_patch = |cmd: &mut Command| -> Result<String, String> {
        cmd.env_remove("GIT_LITERAL_PATHSPECS").arg("--patch");
        if binary {
            cmd.arg("--binary");
        }
        cmd.arg("--");
        for spec in &specs {
            cmd.arg(spec);
        }
        let data = run(cmd)?;
        Ok(String::from_utf8_lossy(&data).into_owned())
    };

    if oids.len() == 1 {
        let mut cmd = if let Some(parent) = explicit_parent {
            if !is_oid(parent.as_bytes()) {
                return Err(tr!(REVISION_INVALID_PARENT_COMMIT_ID_REVISION).into());
            }
            let mut c = diff_tree(root);
            c.args([parent, &oids[0]]);
            c
        } else {
            comparison(root, &oids[0])?
        };
        return run_patch(&mut cmd);
    }

    let meta = read_commit_meta_batch(root, oids, false)?;
    let oldest = oids.last().expect("at least two oids");
    let oldest_parent = meta.first_parents.get(oldest).and_then(|p| p.as_deref());
    if let Some(base) = contiguous_range_base(root, oids, oldest_parent)? {
        let mut cmd = diff_tree(root);
        cmd.args([&base, &oids[0]]);
        return run_patch(&mut cmd);
    }

    // Non-contiguous commits: emit patches oldest -> newest (or newest -> oldest for reverse apply).
    let stdin_data = build_diff_tree_stdin(oids, &meta.first_parents, reverse_non_contiguous);
    let mut cmd = read_command(root);
    cmd.args([
        "-c",
        "diff.suppressBlankEmpty=false",
        "diff-tree",
        "--root",
        "--no-commit-id",
        "-r",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--ignore-submodules=none",
        "--find-renames",
        "--patch",
        "--stdin",
    ]);
    if binary {
        cmd.arg("--binary");
    }
    cmd.env_remove("GIT_LITERAL_PATHSPECS").arg("--");
    for spec in &specs {
        cmd.arg(spec);
    }
    let data = run_with_stdin(&mut cmd, &stdin_data)?;
    Ok(String::from_utf8_lossy(&data).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn run_git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(dir)
            .args(args)
            .git_output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    #[test]
    fn ignore_whitespace_hides_indentation_only_commit_diff() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        run_git(root, &["init", "-b", "main"]);
        run_git(root, &["config", "user.name", "GitHalo Tester"]);
        run_git(root, &["config", "user.email", "tester@githalo.dev"]);

        fs::write(root.join("code.rs"), "fn main() {\n    let a = 1;\n}\n").unwrap();
        run_git(root, &["add", "code.rs"]);
        run_git(root, &["commit", "-m", "init"]);

        // 仅变更缩进空格，不改实际逻辑。
        fs::write(
            root.join("code.rs"),
            "fn main() {\n        let  a  =  1;\n}\n",
        )
        .unwrap();
        run_git(root, &["add", "code.rs"]);
        run_git(root, &["commit", "-m", "reformat spaces"]);
        let oid = run_git(root, &["rev-parse", "HEAD"]);

        let file = ChangedFile {
            path: PathBuf::from("code.rs"),
            status: "M".to_owned(),
            previous_path: None,
        };
        let normal = file_diff_with_options(
            root,
            &oid,
            &file,
            DiffQueryOptions {
                full_context: false,
                ignore_whitespace: false,
            },
        )
        .unwrap();
        assert!(normal.contains("let a = 1;"));
        assert!(normal.contains("let  a  =  1;"));

        let ignored = file_diff_with_options(
            root,
            &oid,
            &file,
            DiffQueryOptions {
                full_context: false,
                ignore_whitespace: true,
            },
        )
        .unwrap();
        assert!(
            ignored.trim().is_empty(),
            "expected empty patch when ignoring whitespace, got: {ignored}"
        );
    }

    #[test]
    fn formats_commit_time_with_fine_granularity_in_english() {
        let offset = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-09T13:48:30+08:00")
            .unwrap()
            .with_timezone(&offset);
        let ts_of = |rfc3339: &str| {
            Some(
                chrono::DateTime::parse_from_rfc3339(rfc3339)
                    .unwrap()
                    .timestamp(),
            )
        };

        // 20 秒前 -> 刚刚 / Just now
        let secs_20 = ts_of("2026-12-09T13:48:10+08:00");
        assert_eq!(
            format_commit_time_with_now(secs_20, "2026-12-09", &now, crate::i18n::Locale::EnUs),
            "Just now"
        );

        // 1 分钟前（英文单数）
        let min_1 = ts_of("2026-12-09T13:47:10+08:00");
        assert_eq!(
            format_commit_time_with_now(min_1, "2026-12-09", &now, crate::i18n::Locale::EnUs),
            "1 minute ago"
        );

        // 49 分钟前 & 59 分钟前边界
        let mins_49 = ts_of("2026-12-09T12:59:30+08:00");
        assert_eq!(
            format_commit_time_with_now(mins_49, "2026-12-09", &now, crate::i18n::Locale::EnUs),
            "49 minutes ago"
        );
        let mins_59 = ts_of("2026-12-09T12:48:31+08:00");
        assert_eq!(
            format_commit_time_with_now(mins_59, "2026-12-09", &now, crate::i18n::Locale::EnUs),
            "59 minutes ago"
        );

        // 跨午夜 20 分钟前：优先以秒级相对分钟展示
        let midnight_now = chrono::DateTime::parse_from_rfc3339("2026-12-09T00:15:00+08:00")
            .unwrap()
            .with_timezone(&offset);
        let prev_night = ts_of("2026-12-08T23:55:00+08:00");
        assert_eq!(
            format_commit_time_with_now(
                prev_night,
                "2026-12-08",
                &midnight_now,
                crate::i18n::Locale::EnUs
            ),
            "20 minutes ago"
        );

        // Today早些时候（>= 1 小时）
        let today_earlier = ts_of("2026-12-09T12:14:05+08:00");
        assert_eq!(
            format_commit_time_with_now(
                today_earlier,
                "2026-12-09",
                &now,
                crate::i18n::Locale::EnUs
            ),
            "Today 12:14"
        );

        // 昨天
        let yesterday = ts_of("2026-12-08T18:05:51+08:00");
        assert_eq!(
            format_commit_time_with_now(yesterday, "2026-12-08", &now, crate::i18n::Locale::EnUs),
            "Yesterday 18:05"
        );

        // 2 days ago与去年
        let two_days_ago = ts_of("2026-12-07T18:01:00+08:00");
        assert_eq!(
            format_commit_time_with_now(
                two_days_ago,
                "2026-12-07",
                &now,
                crate::i18n::Locale::EnUs
            ),
            "2026-12-07 18:01"
        );
        let last_year = ts_of("2025-11-03T09:05:12+08:00");
        let future = ts_of("2026-12-09T14:20:00+08:00");
        for (timestamp, date, expected) in [
            (last_year, "2025-11-03", "2025-11-03 09:05"),
            (future, "2026-12-09", "2026-12-09 14:20"),
            (None, "2026-12-09", "Today"),
            (None, "2026-12-07", "2d ago"),
        ] {
            assert_eq!(
                format_commit_time_with_now(timestamp, date, &now, crate::i18n::Locale::EnUs),
                expected
            );
        }
        assert_eq!(
            format_commit_time_with_now(None, "2026-12-08", &now, crate::i18n::Locale::EnUs),
            "Yesterday"
        );
        assert_eq!(
            format_commit_time_with_now(None, "2026-11-01", &now, crate::i18n::Locale::EnUs),
            "2026-11-01"
        );
    }

    #[test]
    fn commit_time_preference_controls_lists_and_details_in_local_time() {
        use CommitTimeFormat::{Absolute, Relative};
        let authored = chrono::DateTime::parse_from_rfc3339("2026-12-08T23:58:12Z")
            .unwrap()
            .with_timezone(&chrono::Local);
        let now = authored + chrono::Duration::minutes(5);
        let mut commit = Commit {
            oid: String::new(),
            parents: vec![],
            subject: String::new(),
            author: String::new(),
            author_email: String::new(),
            gravatar: None,
            date: authored.format("%Y-%m-%d").to_string(),
            timestamp: Some(authored.timestamp()),
            refs: vec![],
            is_unpushed: false,
            stash: None,
        };
        let exact = authored.format("%Y-%m-%d %H:%M:%S").to_string();
        let minutes = authored.format("%Y-%m-%d %H:%M").to_string();
        for clock in [now, now + chrono::Duration::days(1)] {
            assert_eq!(format_commit_time(&commit, &clock, Absolute), minutes);
            assert_eq!(format_commit_detail_time(&commit, &clock, Absolute), exact);
        }
        assert!(matches!(
            format_commit_time(&commit, &now, Relative).as_str(),
            "5 分钟前" | "5 minutes ago"
        ));
        assert!(
            format_commit_detail_time(&commit, &now, Relative).starts_with(&format!("{exact} · "))
        );

        for missing in [None, Some(i64::MAX)] {
            commit.timestamp = missing;
            assert_eq!(format_commit_time(&commit, &now, Absolute), commit.date);
            assert_eq!(
                format_commit_detail_time(&commit, &now, Absolute),
                commit.date
            );
        }
    }

    #[test]
    fn formats_commit_detail_time_without_redundant_clock() {
        let offset = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-09T13:48:30+08:00")
            .unwrap()
            .with_timezone(&offset);
        let ts_of = |rfc3339: &str| {
            Some(
                chrono::DateTime::parse_from_rfc3339(rfc3339)
                    .unwrap()
                    .timestamp(),
            )
        };

        assert_eq!(
            format_commit_detail_time_with_now(
                ts_of("2026-12-09T13:48:10+08:00"),
                "2026-12-09",
                &now,
                crate::i18n::Locale::EnUs
            ),
            "2026-12-09 13:48:10 · Just now"
        );
        assert_eq!(
            format_commit_detail_time_with_now(
                ts_of("2026-12-09T12:59:30+08:00"),
                "2026-12-09",
                &now,
                crate::i18n::Locale::EnUs
            ),
            "2026-12-09 12:59:30 · 49 minutes ago"
        );
        assert_eq!(
            format_commit_detail_time_with_now(
                ts_of("2026-12-09T12:14:05+08:00"),
                "2026-12-09",
                &now,
                crate::i18n::Locale::EnUs
            ),
            "2026-12-09 12:14:05 · Today"
        );
        assert_eq!(
            format_commit_detail_time_with_now(
                ts_of("2026-12-08T18:05:51+08:00"),
                "2026-12-08",
                &now,
                crate::i18n::Locale::EnUs
            ),
            "2026-12-08 18:05:51 · Yesterday"
        );
        assert_eq!(
            format_commit_detail_time_with_now(
                ts_of("2026-12-07T18:01:00+08:00"),
                "2026-12-07",
                &now,
                crate::i18n::Locale::EnUs
            ),
            "2026-12-07 18:01:00"
        );
        assert_eq!(
            format_commit_exact_datetime_with_tz(
                ts_of("2026-12-07T18:01:09+08:00"),
                "2026-12-07",
                &offset
            ),
            "2026-12-07 18:01:09"
        );
    }

    #[test]
    fn recent_and_file_history_populate_commit_timestamps() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        run_git(root, &["init", "-b", "main"]);
        run_git(root, &["config", "user.name", "GitHalo Tester"]);
        run_git(root, &["config", "user.email", "tester@githalo.dev"]);

        fs::write(root.join("note.txt"), "hello\n").unwrap();
        run_git(root, &["add", "note.txt"]);
        run_git(root, &["commit", "-m", "initial commit"]);

        let commits = recent(root).unwrap();
        assert_eq!(commits.len(), 1);
        let ts = commits[0]
            .timestamp
            .expect("recent() must populate Commit.timestamp");
        let utc_date = chrono::DateTime::from_timestamp(ts, 0)
            .unwrap()
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d")
            .to_string();
        assert_eq!(utc_date, commits[0].date);

        let file_commits = file_history(root, Path::new("note.txt")).unwrap();
        assert_eq!(file_commits.len(), 1);
        assert_eq!(file_commits[0].timestamp, Some(ts));
    }
}

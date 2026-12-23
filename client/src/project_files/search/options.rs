use super::{FileIndex, IGNORED, SearchError, SearchResults};
use crate::project_files::FileGitStatus;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FileFilter {
    #[default]
    All,
    Changed,
    Ignored,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FileSort {
    #[default]
    Default,
    Path,
    Name,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FileGrouping {
    #[default]
    None,
    State,
    Extension,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchMode {
    #[default]
    Quick,
    Wildcard,
    Regex,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileOptions {
    pub mode: SearchMode,
    pub filter: FileFilter,
    pub sort: FileSort,
    pub group: FileGrouping,
}

impl FileOptions {
    pub fn indexed(self, query: &str) -> bool {
        self.has_layout() || !query.trim().is_empty()
    }

    pub fn has_layout(self) -> bool {
        self.filter != FileFilter::All
            || self.sort != FileSort::Default
            || self.group != FileGrouping::None
    }

    pub fn needs_status(self) -> bool {
        self.filter == FileFilter::Changed || self.group == FileGrouping::State
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileGroup<'a> {
    Conflicted,
    Modified,
    Added,
    Untracked,
    Unchanged,
    Ignored,
    Extension(&'a str),
}

#[derive(Debug, PartialEq, Eq)]
pub enum FileRow<'a> {
    Header(FileGroup<'a>, usize),
    Hit(usize),
}

pub(crate) type StatusMap = HashMap<Vec<u8>, FileGitStatus>;

impl SearchResults {
    pub fn row_count(&self) -> usize {
        self.len() + self.headers.len()
    }

    pub fn hit_row(&self, hit: usize) -> usize {
        hit + self.headers.partition_point(|&(start, _)| start <= hit)
    }

    // Group headings are virtual rows. The cursor and open actions always use hit indices.
    pub fn row(&self, row: usize) -> Option<FileRow<'_>> {
        if row >= self.row_count() {
            return None;
        }
        let mut left = 0;
        let mut right = self.headers.len();
        while left < right {
            let mid = (left + right) / 2;
            let (start, state) = self.headers[mid];
            match (start + mid).cmp(&row) {
                std::cmp::Ordering::Less => left = mid + 1,
                std::cmp::Ordering::Greater => right = mid,
                std::cmp::Ordering::Equal => {
                    let end = self.headers.get(mid + 1).map_or(self.len(), |h| h.0);
                    let label = state.unwrap_or_else(|| {
                        let (idx, entry) = self.entry(start).unwrap();
                        extension(entry.split_key(entry.key(&idx.keys)).1)
                    });
                    return Some(FileRow::Header(label, end - start));
                }
            }
        }
        Some(FileRow::Hit(row - left))
    }

    pub(crate) fn arrange(
        &mut self,
        options: FileOptions,
        statuses: Option<&StatusMap>,
        current: impl Fn() -> bool,
    ) -> Result<(), SearchError> {
        if !options.has_layout() {
            return Ok(());
        }
        let base = &self.files;
        let extra = self.ignored.as_deref();
        let entry_for = |id: u32| -> (&FileIndex, &super::Entry) {
            let index = if id & IGNORED == 0 {
                base.as_ref()
            } else {
                extra.unwrap()
            };
            (index, &index.entries[(id & !IGNORED) as usize])
        };
        // Sort lightweight IDs, retaining exact Git bytes as the final tie breaker.
        let mut items = Vec::with_capacity(self.order.len());
        for (i, &id) in self.order.iter().enumerate() {
            if i % 512 == 0 && !current() {
                return Err(SearchError::Timeout);
            }
            let ignored = id & IGNORED != 0;
            if options.filter == FileFilter::Ignored && !ignored {
                continue;
            }
            let (idx, entry) = entry_for(id);
            let status = if entry.untracked && !ignored {
                Some(FileGitStatus::Untracked)
            } else {
                statuses.and_then(|m| m.get(idx.raw(entry))).copied()
            };
            if options.filter == FileFilter::Changed && (ignored || status.is_none()) {
                continue;
            }
            items.push((id, status));
        }
        let group_for = |id, status, name| match options.group {
            FileGrouping::None => None,
            FileGrouping::State => Some(state_group(id, status)),
            FileGrouping::Extension => Some(extension(name)),
        };
        items.sort_unstable_by_key(|&(id, status)| {
            let (idx, entry) = entry_for(id);
            let path = entry.key(&idx.keys);
            let name = &path[entry.basename as usize..];
            let group = group_for(id, status, name);
            let by_name = (options.sort == FileSort::Name).then_some(name);
            (group, by_name, path, idx.raw(entry))
        });
        if !current() {
            return Err(SearchError::Timeout);
        }
        self.order.clear();
        self.headers.clear();
        let mut previous = None;
        for (id, status) in items {
            let (idx, entry) = entry_for(id);
            let group = group_for(id, status, entry.split_key(entry.key(&idx.keys)).1);
            if group != previous {
                let state = (options.group == FileGrouping::State).then(|| state_group(id, status));
                self.headers.push((self.order.len(), state));
                previous = group;
            }
            self.order.push(id);
        }
        Ok(())
    }
}

fn state_group(id: u32, status: Option<FileGitStatus>) -> FileGroup<'static> {
    if id & IGNORED != 0 {
        return FileGroup::Ignored;
    }
    match status {
        Some(FileGitStatus::Conflicted) => FileGroup::Conflicted,
        Some(FileGitStatus::Modified) => FileGroup::Modified,
        Some(FileGitStatus::Added) => FileGroup::Added,
        Some(FileGitStatus::Untracked) => FileGroup::Untracked,
        None => FileGroup::Unchanged,
    }
}

fn extension(name: &str) -> FileGroup<'_> {
    let ext = name
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map_or("", |(_, ext)| ext);
    FileGroup::Extension(ext)
}

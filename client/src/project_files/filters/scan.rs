use super::Matcher;
use crate::project_files::large;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Mutex;

pub enum Source {
    Buffer(String),
    File { root: PathBuf, path: PathBuf },
}

#[derive(Clone)]
pub struct Row {
    pub line: usize,
    pub rule: usize,
    pub text: String,
    pub marks: Vec<Range<usize>>,
    pub matched: Range<usize>,
    offset: u64,
}

pub struct Results {
    pub matcher: Matcher,
    pub lines: usize,
    pub count: usize,
    pub counts: Vec<usize>,
    source: Data,
    index: Index,
}

enum Data {
    Buffer(String),
    File(large::Source),
}

// Keep the index bounded even for a filter that matches every line of a very large log.
// Only line numbers and byte offsets spill to an anonymous file, never log contents.
const BLOCK: usize = 65536;
#[derive(Default)]
struct Index {
    tail: Vec<(usize, u64)>,
    disk: Option<Mutex<File>>,
    spilled: usize,
}
impl Index {
    fn push(&mut self, line: usize, offset: u64) -> io::Result<()> {
        if self.tail.len() == BLOCK {
            if self.disk.is_none() {
                self.disk = Some(Mutex::new(tempfile::tempfile()?));
            }
            let mut out = BufWriter::new(
                self.disk
                    .as_mut()
                    .unwrap()
                    .get_mut()
                    .map_err(|_| io::ErrorKind::Other)?,
            );
            for (n, pos) in self.tail.drain(..) {
                out.write_all(&(n as u64).to_le_bytes())?;
                out.write_all(&pos.to_le_bytes())?;
            }
            out.flush()?;
            self.spilled += BLOCK;
        }
        self.tail.push((line, offset));
        Ok(())
    }

    fn slice(&self, range: Range<usize>) -> io::Result<Vec<(usize, u64)>> {
        let mut rows = Vec::with_capacity(range.len());
        if range.start < self.spilled {
            let mut disk = self
                .disk
                .as_ref()
                .unwrap()
                .lock()
                .map_err(|_| io::ErrorKind::Other)?;
            disk.seek(SeekFrom::Start(range.start as u64 * 16))?;
            let mut reader = BufReader::new(&mut *disk);
            for _ in range.start..range.end.min(self.spilled) {
                let mut n = [0; 8];
                let mut pos = [0; 8];
                reader.read_exact(&mut n)?;
                reader.read_exact(&mut pos)?;
                rows.push((u64::from_le_bytes(n) as usize, u64::from_le_bytes(pos)));
            }
        }
        rows.extend_from_slice(
            &self.tail
                [range.start.saturating_sub(self.spilled)..range.end.saturating_sub(self.spilled)],
        );
        Ok(rows)
    }
}

pub fn scan(
    source: Source,
    rules: &[super::Rule],
    mut progress: impl FnMut(u64, u64) -> bool,
) -> Result<Option<Results>, String> {
    let matcher = Matcher::new(rules)?;
    let mut index = Index::default();
    let mut counts = vec![0; rules.len()];
    let mut lines = 0;
    let mut count = 0;
    let mut visit = |offset, line: &str| -> io::Result<()> {
        if let Some((rule, _)) = matcher.first(line) {
            counts[rule] += 1;
            index.push(lines, offset)?;
            count += 1;
        }
        lines += 1;
        Ok(())
    };
    let source = match source {
        Source::Buffer(text) => {
            let mut offset = 0;
            for (i, line) in text.split_terminator('\n').enumerate() {
                if i % 1024 == 0 && !progress(offset as u64, text.len() as u64) {
                    return Ok(None);
                }
                visit(offset as u64, line).map_err(|e| e.to_string())?;
                offset += line.len() + 1;
            }
            Data::Buffer(text)
        }
        Source::File { root, path } => {
            let file = File::open(crate::project_files::resolve_existing(&root, &path)?)
                .map_err(|e| e.to_string())?;
            let meta = file.metadata().map_err(|e| e.to_string())?;
            let size = meta.len();
            let mut prefix = Vec::new();
            file.take(large::HALF)
                .read_to_end(&mut prefix)
                .map_err(|e| e.to_string())?;
            let data = large::Source::new(
                &root,
                &path,
                &meta,
                large::detect(&root, &prefix, size > prefix.len() as u64),
                &prefix,
            );
            let mut reader = data.reader().map_err(|e| e.to_string())?;
            let mut next = 0;
            while reader.offset < size {
                let offset = reader.offset;
                if offset >= next {
                    if !progress(offset, size) {
                        return Ok(None);
                    }
                    next = offset + 128 * 1024;
                }
                let Some(line) = reader.next().map_err(|e| e.to_string())? else {
                    break;
                };
                visit(offset, &line).map_err(|e| e.to_string())?;
            }
            data.reader().map_err(|e| e.to_string())?;
            Data::File(data)
        }
    };
    Ok(Some(Results {
        matcher,
        lines,
        count,
        counts,
        source,
        index,
    }))
}

impl Results {
    pub fn page(&self, start: usize, len: usize) -> io::Result<Vec<Row>> {
        let mut reader = match &self.source {
            Data::File(data) => Some(data.reader()?),
            _ => None,
        };
        let mut rows = Vec::new();
        for (line, offset) in self
            .index
            .slice(start.min(self.count)..start.saturating_add(len).min(self.count))?
        {
            let value = match &self.source {
                Data::Buffer(text) => {
                    std::borrow::Cow::Borrowed(text[offset as usize..].split('\n').next().unwrap())
                }
                Data::File(_) => {
                    let r = reader.as_mut().unwrap();
                    r.seek(offset)?;
                    r.next()?.ok_or(io::ErrorKind::UnexpectedEof)?
                }
            };
            let (rule, matched) = self
                .matcher
                .first(&value)
                .ok_or(io::ErrorKind::InvalidData)?;
            let from = if value.len() <= 700 {
                0
            } else {
                value.floor_char_boundary(matched.start.saturating_sub(100))
            };
            let to = value.ceil_char_boundary((from + 700).min(value.len()));
            let text = value[from..to].to_owned();
            let marks = self.matcher.visible_marks(rule, &value, from..to);
            rows.push(Row {
                line,
                rule,
                matched,
                text,
                marks,
                offset,
            });
        }
        Ok(rows)
    }

    /// A bounded, read-only window around a match outside the editor preview.
    pub fn window(&self, row: &Row) -> io::Result<(large::Page, String)> {
        let Data::File(data) = &self.source else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        data.page(row.offset, Some(row.line))
    }

    pub fn context(&self, row: &Row) -> io::Result<(usize, String)> {
        let (page, text) = self.window(row)?;
        Ok((page.base.ok_or(io::ErrorKind::InvalidData)?, text))
    }
}

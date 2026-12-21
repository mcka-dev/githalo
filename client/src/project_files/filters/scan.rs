use super::Matcher;
use crate::text_encoding::Codec;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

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
    File {
        root: PathBuf,
        path: PathBuf,
        encoding: Encoding,
        size: u64,
        modified: Option<SystemTime>,
    },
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

#[derive(Clone, Copy)]
struct Encoding {
    codec: Codec,
    big_endian: bool,
}

impl Data {
    fn reader(&self) -> io::Result<Lines> {
        let Self::File {
            root,
            path,
            encoding,
            size,
            modified,
        } = self
        else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let file = File::open(
            crate::project_files::resolve_existing(root, path).map_err(io::Error::other)?,
        )?;
        let meta = file.metadata()?;
        if meta.len() != *size || meta.modified().ok() != *modified {
            return Err(io::Error::other(crate::tr!(EDITOR_FILTER_FILE_CHANGED)));
        }
        Ok(Lines {
            file: BufReader::with_capacity(64 * 1024, file),
            encoding: *encoding,
            buf: Vec::new(),
            offset: 0,
        })
    }
}

struct Lines {
    file: BufReader<File>,
    encoding: Encoding,
    buf: Vec<u8>,
    offset: u64,
}

impl Lines {
    fn seek(&mut self, offset: u64) -> io::Result<()> {
        if offset != self.offset {
            self.file
                .seek_relative(offset as i64 - self.offset as i64)?;
            self.offset = offset;
        }
        Ok(())
    }

    fn next(&mut self) -> io::Result<Option<std::borrow::Cow<'_, str>>> {
        self.buf.clear();
        let stride = if self.encoding.codec.utf16() { 2 } else { 1 };
        loop {
            let buf = self.file.fill_buf()?;
            if buf.is_empty() && self.buf.is_empty() {
                return Ok(None);
            }
            let delimiter = if stride == 1 {
                buf.iter().position(|b| matches!(b, b'\n' | b'\r'))
            } else {
                buf.as_chunks::<2>()
                    .0
                    .iter()
                    .position(|pair| {
                        let i = usize::from(self.encoding.big_endian);
                        pair[1 - i] == 0 && matches!(pair[i], b'\r' | b'\n')
                    })
                    .map(|i| i * 2)
            };
            let n = delimiter.unwrap_or(buf.len());
            if self.buf.len() + n > 16 * 1024 * 1024 {
                return Err(io::Error::other(crate::tr!(EDITOR_FILTER_LINE_TOO_LONG)));
            }
            self.buf.extend_from_slice(&buf[..n]);
            let cr = delimiter.is_some() && buf[n + usize::from(self.encoding.big_endian)] == b'\r';
            let used = n + if delimiter.is_some() { stride } else { 0 };
            self.file.consume(used);
            self.offset += used as u64;
            if cr {
                let lf: &[u8] = if stride == 1 {
                    b"\n"
                } else if self.encoding.big_endian {
                    b"\0\n"
                } else {
                    b"\n\0"
                };
                if self.file.fill_buf()?.starts_with(lf) {
                    self.file.consume(stride);
                    self.offset += stride as u64;
                }
            }
            if delimiter.is_some() || used == 0 {
                break;
            }
        }
        if self.encoding.codec == Codec::UTF8 {
            Ok(Some(String::from_utf8_lossy(&self.buf)))
        } else {
            Ok(Some(self.encoding.codec.display(&self.buf).into()))
        }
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
            file.take(crate::project_files::MAX_PREVIEW_BYTES as u64)
                .read_to_end(&mut prefix)
                .map_err(|e| e.to_string())?;
            let encoding = Encoding {
                codec: Codec::detect(&root, &prefix),
                big_endian: prefix.starts_with(&[0xfe, 0xff]),
            };
            let data = Data::File {
                root,
                path,
                encoding,
                size,
                modified: meta.modified().ok(),
            };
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
            data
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
        let mut reader = match self.source {
            Data::File { .. } => Some(self.source.reader()?),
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
                Data::File { .. } => {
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
    pub fn context(&self, row: &Row) -> io::Result<(usize, String)> {
        let mut r = self.source.reader()?;
        let from = row.offset.saturating_sub(32 * 1024);
        r.seek(from)?;
        if from > 0 {
            r.next()?;
        }
        let mut base = row.line;
        let mut text = String::new();
        if r.offset > row.offset {
            r.seek(row.offset)?;
        }
        while r.offset < row.offset {
            let line = r.next()?.ok_or(io::ErrorKind::UnexpectedEof)?;
            text.push_str(&line);
            text.push('\n');
            base = base.saturating_sub(1);
        }
        for i in 0..256 {
            let Some(line) = r.next()? else {
                break;
            };
            if i > 0 {
                text.push('\n');
            }
            text.push_str(&line);
            if text.len() >= 256 * 1024 {
                break;
            }
        }
        Ok((base, text))
    }
}

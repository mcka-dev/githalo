//! Byte-addressed text windows. Seeking near EOF never scans the prefix.
use crate::text_encoding::Codec;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[cfg(test)]
mod tests;

pub(super) const HALF: u64 = 64 * 1024;

pub(super) fn detect(root: &Path, bytes: &[u8], truncated: bool) -> Codec {
    // A probe may split a valid UTF-8 character.
    let sample = if truncated
        && let Err(e) = std::str::from_utf8(bytes)
        && e.error_len().is_none()
    {
        &bytes[..e.valid_up_to()]
    } else {
        bytes
    };
    Codec::detect(root, sample)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Encoding {
    codec: Codec,
    big_endian: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Source {
    root: PathBuf,
    path: PathBuf,
    encoding: Encoding,
    size: u64,
    modified: Option<SystemTime>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Page {
    source: Source,
    pub start: u64,
    pub end: u64,
    /// Absolute zero-based line when known from sequential reads or a filter hit.
    pub base: Option<usize>,
    pub target: usize,
    pub offsets: std::sync::Arc<Vec<u64>>,
    pub crlf: bool,
    trailing_break: bool,
}

impl Page {
    pub fn size(&self) -> u64 {
        self.source.size
    }

    pub fn seek(&self, byte: u64, line: Option<usize>) -> io::Result<(Self, String)> {
        self.source.page(byte, line)
    }

    /// Convert a column in decoded editor text to an offset in the original encoding.
    pub fn file_offset(&self, line: usize, prefix: &str) -> io::Result<u64> {
        let codec = self.source.encoding.codec;
        let bytes = if codec.utf16() {
            prefix.encode_utf16().count() * 2
        } else {
            codec.encode(prefix).map_err(io::Error::other)?.len()
        };
        let start = *self.offsets.get(line).ok_or(io::ErrorKind::InvalidInput)?;
        start
            .checked_add(bytes as u64)
            .filter(|&n| n <= self.end)
            .ok_or_else(|| io::ErrorKind::InvalidInput.into())
    }

    /// Map an absolute anchor back to the UTF-8 byte column of its decoded row.
    pub fn column(&self, line: usize, text: &str, byte: u64) -> io::Result<usize> {
        let start = *self.offsets.get(line).ok_or(io::ErrorKind::InvalidInput)?;
        let len = byte.checked_sub(start).ok_or(io::ErrorKind::InvalidInput)? as usize;
        let codec = self.source.encoding.codec;
        if codec == Codec::UTF8 && text.is_char_boundary(len) {
            return Ok(len);
        }
        let bytes = codec.encode(text).map_err(io::Error::other)?;
        let prefix = bytes.get(..len).ok_or(io::ErrorKind::InvalidInput)?;
        Ok(codec
            .decode_checked(prefix)
            .map_err(io::Error::other)?
            .len())
    }

    /// The target is the first new row in the direction of travel. The returned
    /// flag accounts for a normalized line break omitted between the two rows.
    pub fn selection_neighbor(&self, forward: bool) -> io::Result<(Self, String, bool)> {
        let (byte, line) = if forward && self.end < self.size() {
            (self.end, self.base.map(|n| n + self.offsets.len()))
        } else if !forward && self.start > 0 {
            (self.start - 1, self.base.and_then(|n| n.checked_sub(1)))
        } else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let (mut page, mut text) = self.seek(byte, line)?;
        // Oversized records are split into character-aligned fragments. A
        // centered seek can straddle the join instead of landing on a row.
        if forward && page.offsets[page.target] != self.end
            || !forward
                && page
                    .offsets
                    .get(page.target + 1)
                    .copied()
                    .unwrap_or(page.end)
                    != self.start
        {
            let mut reader = self.source.reader()?;
            // Round from the fixed grid before aligning to a character.
            // Otherwise a split UTF-8 scalar shifts each return trip.
            let start = if forward {
                let next = (self.end / 4096 + 1) * 4096;
                reader.end = reader.char_boundary(next.min(self.size()))?;
                self.end
            } else {
                reader.end = self.start;
                reader.char_boundary(self.start.saturating_sub(4) / 4096 * 4096)?
            };
            reader.seek(start)?;
            (page, text) = self.source.read_page(&mut reader, byte, None)?;
        }
        let newline = if forward {
            self.trailing_break
        } else {
            page.target + 1 < page.offsets.len() || page.trailing_break
        };
        Ok((page, text, newline))
    }

    /// Materialize only the requested range, on explicit copy. Keep the same
    /// file-version checks and newline convention as the editor preview.
    pub fn read_selection(&self, range: std::ops::Range<u64>) -> io::Result<String> {
        use std::io::Read;
        if range.start > range.end || range.end > self.size() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut reader = self.source.reader()?;
        reader.seek(range.start)?;
        let mut input = reader.file.take(range.end - range.start);
        let mut decoder = reader.encoding.codec.decoder();
        let mut chunk = String::with_capacity(HALF as usize);
        let mut text = String::new();
        let mut cr = false;
        // Only the clipboard string grows with the selection. Both encoded
        // characters and CRLF pairs can straddle a decoder buffer boundary.
        loop {
            chunk.clear();
            let last = input.limit() == 0;
            let buf = input.fill_buf()?;
            if buf.is_empty() && !last {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let (result, used) =
                decoder.decode_to_string_without_replacement(buf, &mut chunk, last);
            input.consume(used);
            if let encoding_rs::DecoderResult::Malformed(..) = result {
                return Err(io::ErrorKind::InvalidData.into());
            }
            text.try_reserve(chunk.len()).map_err(io::Error::other)?;
            for part in chunk.split_inclusive('\r') {
                let part = if cr {
                    part.strip_prefix('\n').unwrap_or(part)
                } else {
                    part
                };
                cr = part.ends_with('\r');
                if let Some(line) = part.strip_suffix('\r') {
                    text.push_str(line);
                    text.push('\n');
                } else {
                    text.push_str(part);
                }
            }
            if last && matches!(result, encoding_rs::DecoderResult::InputEmpty) {
                return Ok(text);
            }
        }
    }
}

impl Source {
    pub(super) fn new(
        root: &Path,
        path: &Path,
        meta: &std::fs::Metadata,
        codec: Codec,
        prefix: &[u8],
    ) -> Self {
        Self {
            root: root.into(),
            path: path.into(),
            size: meta.len(),
            modified: meta.modified().ok(),
            encoding: Encoding {
                codec,
                big_endian: prefix.starts_with(&[0xfe, 0xff]),
            },
        }
    }

    pub(super) fn reader(&self) -> io::Result<Lines> {
        let file =
            File::open(super::resolve_existing(&self.root, &self.path).map_err(io::Error::other)?)?;
        let meta = file.metadata()?;
        if meta.len() != self.size || meta.modified().ok() != self.modified {
            return Err(io::Error::other(crate::tr!(EDITOR_FILTER_FILE_CHANGED)));
        }
        Ok(Lines {
            file: BufReader::with_capacity(HALF as usize, file),
            encoding: self.encoding,
            buf: Vec::new(),
            offset: 0,
            end: self.size,
            crlf: false,
            trailing_break: false,
        })
    }

    pub(super) fn page(&self, byte: u64, line: Option<usize>) -> io::Result<(Page, String)> {
        let byte = byte.min(self.size.saturating_sub(1));
        let mut r = self.reader()?;
        match self.aligned_page(&mut r, byte, line) {
            Err(e) if e.kind() == io::ErrorKind::FileTooLarge => {
                // A dump may consist of a single unbounded record. Only the viewer
                // may show a fragment. A filter must always match a complete row.
                r.crlf = false;
                let start = r.char_boundary(byte.saturating_sub(4096))?;
                r.end = r.char_boundary((byte + 4096).min(self.size))?;
                r.seek(start)?;
                self.read_page(&mut r, byte, None)
            }
            other => other,
        }
    }

    fn aligned_page(
        &self,
        r: &mut Lines,
        byte: u64,
        line: Option<usize>,
    ) -> io::Result<(Page, String)> {
        // Align to a complete row, even when a long record starts before the window.
        let mut radius = HALF;
        loop {
            let from = byte.saturating_sub(radius) & !1;
            r.seek(from)?;
            if from == 0 {
                break;
            }
            r.next()?;
            if r.offset <= byte {
                break;
            }
            radius *= 2;
        }
        self.read_page(r, byte, line)
    }

    fn read_page(
        &self,
        r: &mut Lines,
        byte: u64,
        line: Option<usize>,
    ) -> io::Result<(Page, String)> {
        let start = r.offset;
        let mut text = String::new();
        let mut target = 0;
        let mut offsets = Vec::new();
        while r.offset < r.end && r.offset < byte.saturating_add(HALF) {
            if r.offset <= byte {
                target = offsets.len();
            }
            offsets.push(r.offset);
            let record = r.next()?.ok_or(io::ErrorKind::UnexpectedEof)?;
            if offsets.len() > 1 {
                text.push('\n');
            }
            text.push_str(&record);
        }
        // Preserve the terminal line break for selections reaching EOF. An
        // internal window boundary must not introduce a phantom empty row.
        if r.offset == self.size && r.trailing_break {
            offsets.push(self.size);
            text.push('\n');
        }
        let base = if start == 0 && r.end == self.size {
            Some(0)
        } else {
            line.and_then(|n| n.checked_sub(target))
        };
        Ok((
            Page {
                source: self.clone(),
                start,
                end: r.offset,
                base,
                target,
                offsets: offsets.into(),
                crlf: r.crlf,
                trailing_break: r.trailing_break,
            },
            text,
        ))
    }
}

pub(super) struct Lines {
    file: BufReader<File>,
    encoding: Encoding,
    buf: Vec<u8>,
    pub(super) offset: u64,
    end: u64,
    crlf: bool,
    trailing_break: bool,
}

impl Lines {
    fn char_boundary(&mut self, offset: u64) -> io::Result<u64> {
        if offset == self.end {
            return Ok(offset);
        }
        let utf16 = self.encoding.codec.utf16();
        let offset = if utf16 { offset & !1 } else { offset };
        self.seek(offset)?;
        let bytes = self.file.fill_buf()?;
        let skip = if utf16 {
            let high = bytes.get(usize::from(!self.encoding.big_endian));
            if matches!(high, Some(0xdc..=0xdf)) {
                2
            } else {
                0
            }
        } else if self.encoding.codec == Codec::UTF8 {
            bytes
                .iter()
                .take(3)
                .take_while(|&&b| b & 0xc0 == 0x80)
                .count()
        } else {
            0
        };
        Ok(offset + skip as u64)
    }

    pub(super) fn seek(&mut self, offset: u64) -> io::Result<()> {
        if offset != self.offset {
            self.file
                .seek_relative(offset as i64 - self.offset as i64)?;
            self.offset = offset;
        }
        Ok(())
    }

    pub(super) fn next(&mut self) -> io::Result<Option<std::borrow::Cow<'_, str>>> {
        self.buf.clear();
        let stride = if self.encoding.codec.utf16() { 2 } else { 1 };
        loop {
            let buf = self.file.fill_buf()?;
            let buf = &buf[..buf.len().min((self.end - self.offset) as usize)];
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
                return Err(io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    crate::tr!(EDITOR_FILTER_LINE_TOO_LONG),
                ));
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
                if self.offset + stride as u64 <= self.end && self.file.fill_buf()?.starts_with(lf)
                {
                    self.crlf = true;
                    self.file.consume(stride);
                    self.offset += stride as u64;
                }
            }
            if delimiter.is_some() || used == 0 {
                self.trailing_break = delimiter.is_some();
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

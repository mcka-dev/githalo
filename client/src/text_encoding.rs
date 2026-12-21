use crate::{git, tr};
use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};
use std::{borrow::Cow, ffi::OsStr, path::Path};

pub fn choices() -> &'static [(&'static str, &'static str)] {
    static CHOICES: std::sync::OnceLock<Vec<(&str, &str)>> = std::sync::OnceLock::new();
    CHOICES.get_or_init(|| {
        vec![
            ("utf-8", "UTF-8"),
            ("system", system_label()),
            ("windows-1251", "Windows-1251"),
            ("windows-1252", "Windows-1252"),
            ("windows-1250", "Windows-1250"),
            ("ibm866", "CP866"),
            ("koi8-r", "KOI8-R"),
            ("shift_jis", "Shift JIS"),
            ("gbk", "GBK"),
            ("big5", "Big5"),
        ]
    })
}

#[cfg(windows)]
pub(crate) fn system_codec() -> &'static Encoding {
    // GetACP has no preconditions and returns the process ANSI code page.
    match unsafe { windows::Win32::Globalization::GetACP() } {
        932 => encoding_rs::SHIFT_JIS,
        936 => encoding_rs::GBK,
        949 => encoding_rs::EUC_KR,
        950 => encoding_rs::BIG5,
        874 => encoding_rs::WINDOWS_874,
        n @ 1250..=1258 => Encoding::for_label(format!("windows-{n}").as_bytes()).unwrap_or(UTF_8),
        _ => UTF_8,
    }
}
#[cfg(not(windows))]
pub(crate) fn system_codec() -> &'static Encoding {
    UTF_8
}

fn system_label() -> &'static str {
    static LABEL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    LABEL.get_or_init(|| format!("{} ({})", tr!(REPO_CONFIG_SYSTEM), system_codec().name()))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Codec(&'static Encoding);

impl Codec {
    pub(crate) const UTF8: Self = Self(UTF_8);

    pub(crate) fn detect(root: &Path, bytes: &[u8]) -> Self {
        if let Some((codec, _)) = Encoding::for_bom(bytes) {
            return Self(codec);
        }
        if bytes[..bytes.len().min(8192)].contains(&0) || std::str::from_utf8(bytes).is_ok() {
            return Self::UTF8;
        }
        // Only non-UTF-8 input without a BOM needs a configuration lookup.
        let values =
            git::config_values(root, OsStr::new("githalo.textencoding")).unwrap_or_default();
        match values.last().and_then(|v| v.to_str()) {
            Some("system") => Self(system_codec()),
            Some(name) if choices().iter().any(|(id, _)| *id == name) => {
                Self(Encoding::for_label(name.as_bytes()).unwrap_or(UTF_8))
            }
            _ => Self::UTF8,
        }
    }

    pub(crate) fn utf16(self) -> bool {
        self.0 == UTF_16LE || self.0 == UTF_16BE
    }

    pub(crate) fn decoder(self) -> encoding_rs::Decoder {
        self.0.new_decoder_without_bom_handling()
    }

    pub(crate) fn display(self, bytes: &[u8]) -> String {
        self.0.decode_without_bom_handling(bytes).0.into_owned()
    }

    pub(crate) fn decode(self, bytes: Vec<u8>) -> Result<String, String> {
        if self == Self::UTF8 {
            return String::from_utf8(bytes).map_err(|_| tr!(REPO_CONFIG_ENCODING_ERROR).into());
        }
        self.decode_checked(&bytes).map(Cow::into_owned)
    }

    pub(crate) fn decode_checked(self, bytes: &[u8]) -> Result<Cow<'_, str>, String> {
        let (text, invalid) = self.0.decode_without_bom_handling(bytes);
        if invalid || (self != Self::UTF8 && self.encode(&text)?.as_ref() != bytes) {
            return Err(tr!(REPO_CONFIG_ENCODING_ERROR).into());
        }
        Ok(text)
    }

    pub(crate) fn encode(self, text: &str) -> Result<Cow<'_, [u8]>, String> {
        if self == Self::UTF8 {
            return Ok(Cow::Borrowed(text.as_bytes()));
        }
        if self.utf16() {
            let little = self.0 == UTF_16LE;
            return Ok(Cow::Owned(
                text.encode_utf16()
                    .flat_map(|u| {
                        if little {
                            u.to_le_bytes()
                        } else {
                            u.to_be_bytes()
                        }
                    })
                    .collect(),
            ));
        }
        let (bytes, _, invalid) = self.0.encode(text);
        if invalid || self.0.decode_without_bom_handling(&bytes).0 != text {
            return Err(format!(
                "{} · {}",
                self.0.name(),
                tr!(REPO_CONFIG_ENCODING_ERROR)
            ));
        }
        Ok(bytes)
    }
}

pub(crate) fn preview(root: &Path, bytes: &[u8]) -> String {
    Codec::detect(root, bytes).display(bytes)
}

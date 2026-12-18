use sha2::{Digest, Sha256};

/// Keep only the normalized digest in the commit model.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct GravatarId([u8; 32]);

impl GravatarId {
    pub(crate) fn from_email(email: &str) -> Option<Self> {
        let email = email.trim();
        let (local, domain) = email.split_once('@')?;
        if local.is_empty()
            || domain.is_empty()
            || domain.contains('@')
            || email.contains(char::is_whitespace)
            || email.contains(char::is_control)
            || email.contains('\u{fffd}')
        {
            return None;
        }
        let digest = if email
            .bytes()
            .all(|b| b.is_ascii() && !b.is_ascii_uppercase())
        {
            Sha256::digest(email.as_bytes())
        } else {
            Sha256::digest(email.to_lowercase().as_bytes())
        };
        Some(Self(digest.into()))
    }

    #[cfg(feature = "desktop")]
    fn url(self) -> String {
        use std::fmt::Write;
        let mut url = String::with_capacity(128);
        url.push_str("https://gravatar.com/avatar/");
        for byte in self.0 {
            write!(url, "{byte:02x}").expect("writing to a String");
        }
        url.push_str("?s=64&d=404&r=g");
        url
    }

    #[cfg(feature = "desktop")]
    pub fn load(
        self,
        cancel: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Option<image::RgbaImage> {
        use image::{ImageFormat, ImageReader, Limits};
        use std::io::Cursor;

        let bytes = crate::updater::fetch_small_image(&self.url(), cancel)?;
        let format = image::guess_format(&bytes).ok()?;
        if !matches!(
            format,
            ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP | ImageFormat::Gif
        ) {
            return None;
        }
        let mut limits = Limits::default();
        limits.max_image_width = Some(128);
        limits.max_image_height = Some(128);
        limits.max_alloc = Some(2 * 1024 * 1024);
        let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
        reader.limits(limits);
        let mut pixels = reader.decode().ok()?.into_rgba8();
        if pixels.width() == 0 || pixels.width() != pixels.height() || pixels.width() > 128 {
            return None;
        }
        // GPUI textures use BGRA.
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Some(pixels)
    }
}

#[cfg(all(test, feature = "desktop"))]
mod tests {
    use super::*;

    #[test]
    fn normalized_identifier_matches_gravatar_example() {
        let id = GravatarId::from_email(" MyEmailAddress@example.com ").unwrap();
        assert_eq!(
            id.url(),
            "https://gravatar.com/avatar/84059b07d4be67b806386c0aad8070a23f18836bbaae342275dc0a83414c32ee?s=64&d=404&r=g"
        );
        assert_eq!(
            Some(id),
            GravatarId::from_email("myemailaddress@example.com")
        );
    }

    #[test]
    fn missing_or_invalid_addresses_keep_initials() {
        for value in [
            "", " ", "name", "@host", "name@", "a@b@c", "a b@host", "a\0@host",
        ] {
            assert_eq!(GravatarId::from_email(value), None);
        }
    }
}

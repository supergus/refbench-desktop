//! Decode the embedded RefBench `.ico` for the window and header icons.
//!
//! The ICO is a portable container of PNG frames, so the same bytes work on
//! Windows (`x86_64-pc-windows-gnu`), macOS, and Linux. Decoding uses the
//! pure-Rust `image` crate and does not call platform icon APIs.

/// Bytes of `assets/refbench.ico`, embedded at compile time.
pub const APP_ICON_ICO: &[u8] = include_bytes!("../assets/refbench.ico");

/// Unmultiplied RGBA pixels decoded from [`APP_ICON_ICO`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedIcon {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Decode the largest frame in the embedded RefBench icon.
pub fn decode_app_icon() -> Result<DecodedIcon, String> {
    decode_ico(APP_ICON_ICO)
}

fn decode_ico(bytes: &[u8]) -> Result<DecodedIcon, String> {
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Ico)
        .map_err(|err| format!("failed to decode assets/refbench.ico: {err}"))?
        .into_rgba8();
    let width = image.width();
    let height = image.height();
    if width == 0 || height == 0 {
        return Err("decoded RefBench icon is empty".to_string());
    }
    let rgba = image.into_raw();
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "decoded RefBench icon is too large".to_string())?;
    if rgba.len() != expected {
        return Err("decoded RefBench icon has an unexpected pixel buffer length".to_string());
    }
    Ok(DecodedIcon {
        rgba,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_ico_decodes_to_square_rgba() {
        let icon = decode_app_icon().expect("embedded RefBench icon should decode");
        assert_eq!(icon.width, icon.height);
        assert!(icon.width >= 32, "window icon should be at least 32px");
        assert_eq!(
            icon.width % 4,
            0,
            "egui IconData prefers widths that are a multiple of 4"
        );
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
        assert!(
            icon.rgba.chunks(4).any(|pixel| pixel[3] > 0),
            "decoded icon should contain visible pixels"
        );
    }

    #[test]
    fn rejects_non_ico_bytes() {
        let err = decode_ico(b"not an icon").unwrap_err();
        assert!(err.contains("failed to decode assets/refbench.ico"));
    }
}

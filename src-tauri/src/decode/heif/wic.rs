//! The Windows rung of the HEIF ladder: Windows Imaging Component.
//!
//! Pure Rust bindings to DLLs that ship with the OS — no C toolchain and no
//! bundled library. The codec itself is not part of Windows though: it arrives
//! with Microsoft's HEIF/HEVC extensions, which many machines do not have. So
//! [`available`] enumerates WIC's registered decoders and looks for the HEIF
//! container format, rather than finding out by failing on a photo.

use std::path::Path;
use std::sync::OnceLock;

use image::DynamicImage;
use windows::core::{Interface, HSTRING};
use windows::Win32::Graphics::Imaging::{
    GUID_ContainerFormatHeif, IWICBitmapDecoderInfo, WICComponentEnumerateDefault,
    WICDecodeMetadataCacheOnDemand, WICDecoder,
};

use crate::decode::native::wic;
use crate::error::{AppError, AppResult};

/// Whether WIC has a decoder registered for the HEIF container.
///
/// Asked without a file and cached: the answer is a property of the machine's
/// installed codecs, and the extensions cannot appear mid-session.
pub(super) fn available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| has_heif_codec().unwrap_or(false))
}

fn has_heif_codec() -> AppResult<bool> {
    let factory = wic::factory().map_err(|e| AppError::Decode(format!("WIC factory: {e}")))?;
    let enumerator = unsafe {
        factory
            .CreateComponentEnumerator(WICDecoder.0 as u32, WICComponentEnumerateDefault.0 as u32)
    }
    .map_err(|e| AppError::Decode(format!("WIC enumerator: {e}")))?;

    loop {
        let mut found = [None];
        let mut fetched = 0u32;
        if unsafe { enumerator.Next(&mut found, Some(&mut fetched)) }.is_err() || fetched == 0 {
            return Ok(false);
        }
        let Some(info) = found[0].as_ref() else {
            return Ok(false);
        };
        let Ok(info) = info.cast::<IWICBitmapDecoderInfo>() else {
            continue;
        };
        if unsafe { info.GetContainerFormat() }.is_ok_and(|g| g == GUID_ContainerFormatHeif) {
            return Ok(true);
        }
    }
}

/// Decode `path`, scaled so its long edge is at least `min_long_edge` — the
/// caller resizes to the exact size. Also returns the frame's ORIGINAL
/// dimensions, which the scaled bitmap no longer carries.
///
/// WIC honours the container's `irot`, so the frame comes back already rotated
/// and the caller must not apply the EXIF orientation on top.
pub(super) fn decode(path: &Path, min_long_edge: u32) -> AppResult<(DynamicImage, (u32, u32))> {
    let factory = wic::factory().map_err(|e| AppError::Decode(format!("WIC factory: {e}")))?;
    let decoder = unsafe {
        factory.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            windows::Win32::Foundation::GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )
    }
    .map_err(|e| AppError::Decode(format!("{}: WIC decoder: {e}", path.display())))?;

    wic::first_frame(&factory, &decoder, min_long_edge, usize::MAX)
        .map_err(|e| AppError::Decode(format!("{}: WIC frame: {e}", path.display())))?
        .ok_or_else(|| AppError::Decode(format!("{}: WIC empty frame", path.display())))
}

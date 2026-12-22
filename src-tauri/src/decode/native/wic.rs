//! Windows Imaging Component: the JPEG decoder of Windows, and the scaling and
//! copy steps that the HEIF rung shares.

use image::{DynamicImage, RgbImage};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat24bppRGB, IWICBitmapDecoder, IWICBitmapSource,
    IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

thread_local! {
    /// COM must be initialised on every thread that calls WIC, and the thumbnail
    /// pool spawns its own. `RPC_E_CHANGED_MODE` means another initialiser won
    /// with a different apartment, which WIC accepts, so the result is ignored.
    static COM_READY: () = unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    };
}

pub(in crate::decode) fn factory() -> windows::core::Result<IWICImagingFactory> {
    COM_READY.with(|_| ());
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}

pub(super) fn decode_jpeg(
    bytes: &[u8],
    min_long_edge: u32,
) -> windows::core::Result<Option<DynamicImage>> {
    let factory = factory()?;
    let decoder = unsafe {
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(bytes)?;
        factory.CreateDecoderFromStream(
            &stream,
            std::ptr::null(),
            WICDecodeMetadataCacheOnDemand,
        )?
    };
    let frame = first_frame(&factory, &decoder, min_long_edge, super::MAX_PIXEL_BYTES)?;
    Ok(frame.map(|(image, _)| image))
}

/// The first frame, reduced so its long edge is `min_long_edge` when it is
/// larger, and the dimensions it had before that. `None` for a frame with no
/// usable size, or with a pixel buffer too large to address or above
/// `max_bytes`.
///
/// The scaler reads straight from the frame, so WIC skips most of the decode
/// work for a small target.
pub(in crate::decode) fn first_frame(
    factory: &IWICImagingFactory,
    decoder: &IWICBitmapDecoder,
    min_long_edge: u32,
    max_bytes: usize,
) -> windows::core::Result<Option<(DynamicImage, (u32, u32))>> {
    unsafe {
        let frame = decoder.GetFrame(0)?;
        let (mut width, mut height) = (0u32, 0u32);
        frame.GetSize(&mut width, &mut height)?;
        let original = (width, height);
        if width == 0 || height == 0 {
            return Ok(None);
        }

        let source: IWICBitmapSource = if min_long_edge < width.max(height) {
            (width, height) = crate::thumbs::scaled_dims(width, height, min_long_edge);
            let scaler = factory.CreateBitmapScaler()?;
            scaler.Initialize(&frame, width, height, WICBitmapInterpolationModeFant)?;
            scaler.into()
        } else {
            frame.into()
        };

        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &source,
            &GUID_WICPixelFormat24bppRGB,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;

        let Some(stride) = width.checked_mul(3) else {
            return Ok(None);
        };
        let Some(len) = (stride as usize)
            .checked_mul(height as usize)
            .filter(|&len| len <= max_bytes)
        else {
            return Ok(None);
        };
        let mut pixels = vec![0u8; len];
        converter.CopyPixels(std::ptr::null(), stride, &mut pixels)?;
        Ok(RgbImage::from_raw(width, height, pixels)
            .map(|image| (DynamicImage::ImageRgb8(image), original)))
    }
}

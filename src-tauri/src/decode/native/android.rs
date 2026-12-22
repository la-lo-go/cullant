//! `AImageDecoder`, the image decoder of the Android NDK.
//!
//! It exists from API 30 and the app runs from API 24, so the functions are
//! looked up at run time. A direct link would stop the app from loading on an
//! older phone.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr::null_mut;
use std::sync::LazyLock;

use image::{DynamicImage, RgbaImage};

extern "C" {
    fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
}
const RTLD_NOW: c_int = 2;
const RGBA_8888: i32 = 1;
const SUCCESS: c_int = 0;

struct Api {
    create: unsafe extern "C" fn(*const c_void, usize, *mut *mut c_void) -> c_int,
    delete: unsafe extern "C" fn(*mut c_void),
    set_format: unsafe extern "C" fn(*mut c_void, i32) -> c_int,
    sampled_size: unsafe extern "C" fn(*mut c_void, c_int, *mut i32, *mut i32) -> c_int,
    set_size: unsafe extern "C" fn(*mut c_void, i32, i32) -> c_int,
    stride: unsafe extern "C" fn(*mut c_void) -> usize,
    decode: unsafe extern "C" fn(*mut c_void, *mut c_void, usize, usize) -> c_int,
}

static API: LazyLock<Option<Api>> = LazyLock::new(|| unsafe {
    let library = dlopen(c"libjnigraphics.so".as_ptr(), RTLD_NOW);
    if library.is_null() {
        return None;
    }
    let find = |name: &CStr| {
        let symbol = dlsym(library, name.as_ptr());
        (!symbol.is_null()).then_some(symbol)
    };
    // Safety: each type is the NDK declaration of the function with that name.
    Some(Api {
        create: std::mem::transmute(find(c"AImageDecoder_createFromBuffer")?),
        delete: std::mem::transmute(find(c"AImageDecoder_delete")?),
        set_format: std::mem::transmute(find(c"AImageDecoder_setAndroidBitmapFormat")?),
        sampled_size: std::mem::transmute(find(c"AImageDecoder_computeSampledSize")?),
        set_size: std::mem::transmute(find(c"AImageDecoder_setTargetSize")?),
        stride: std::mem::transmute(find(c"AImageDecoder_getMinimumStride")?),
        decode: std::mem::transmute(find(c"AImageDecoder_decodeImage")?),
    })
});

pub(super) fn available() -> bool {
    API.is_some()
}

struct Decoder(*mut c_void, &'static Api);

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { (self.1.delete)(self.0) }
    }
}

/// Decode `bytes`, reduced by `sample` (1, 2, 4 or 8), which the JPEG decoder
/// applies in the frequency domain.
pub(super) fn decode_jpeg(bytes: &[u8], sample: u32) -> Option<DynamicImage> {
    let api = API.as_ref()?;
    unsafe {
        let mut raw = null_mut();
        if (api.create)(bytes.as_ptr().cast(), bytes.len(), &mut raw) != SUCCESS || raw.is_null() {
            return None;
        }
        let decoder = Decoder(raw, api);
        let (mut width, mut height) = (0i32, 0i32);
        let ready = (api.set_format)(decoder.0, RGBA_8888) == SUCCESS
            && (api.sampled_size)(decoder.0, sample as c_int, &mut width, &mut height) == SUCCESS
            && (api.set_size)(decoder.0, width, height) == SUCCESS;
        let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
        let stride = width as usize * 4;
        if !ready || stride == 0 || (api.stride)(decoder.0) != stride {
            return None;
        }
        let len = stride
            .checked_mul(height as usize)
            .filter(|&len| len <= super::MAX_PIXEL_BYTES)?;
        let mut pixels = vec![0u8; len];
        if (api.decode)(decoder.0, pixels.as_mut_ptr().cast(), stride, pixels.len()) != SUCCESS {
            return None;
        }
        // RGB, as the in-process decoder gives. A resize of RGBA takes much longer.
        let rgba = DynamicImage::ImageRgba8(RgbaImage::from_raw(width, height, pixels)?);
        Some(DynamicImage::ImageRgb8(rgba.into_rgb8()))
    }
}

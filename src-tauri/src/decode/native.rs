//! The JPEG decoder of the platform. The in-process one stays as the fallback
//! for every file it does not take.

use image::DynamicImage;

#[cfg(target_os = "android")]
mod android;
#[cfg(windows)]
pub(in crate::decode) mod wic;

/// The largest pixel buffer a platform decoder allocates, as the `image` crate
/// limits itself. A forged header must not abort the process.
#[cfg(any(windows, target_os = "android"))]
const MAX_PIXEL_BYTES: usize = 512 << 20;

/// Decode a JPEG with a long edge of at least `min_long_edge`, or `None` when
/// the in-process decoder must do it.
#[cfg(any(windows, target_os = "android"))]
pub(super) fn decode_jpeg(bytes: &[u8], min_long_edge: u32) -> Option<DynamicImage> {
    let photo = Photo::parse(bytes)?;
    decode_photo(bytes, &photo, min_long_edge)
}

#[cfg(not(any(windows, target_os = "android")))]
pub(super) fn decode_jpeg(_bytes: &[u8], _min_long_edge: u32) -> Option<DynamicImage> {
    None
}

#[cfg(windows)]
fn decode_photo(bytes: &[u8], _photo: &Photo, min_long_edge: u32) -> Option<DynamicImage> {
    wic::decode_jpeg(bytes, min_long_edge)
        .inspect_err(|e| tracing::debug!("WIC refused a JPEG: {e}"))
        .ok()
        .flatten()
}

#[cfg(target_os = "android")]
fn decode_photo(bytes: &[u8], photo: &Photo, min_long_edge: u32) -> Option<DynamicImage> {
    if !android::available() {
        return None;
    }
    let sample = [8, 4, 2]
        .into_iter()
        .find(|sample| photo.long_edge / sample >= min_long_edge)
        .unwrap_or(1);
    android::decode_jpeg(&photo.without_metadata(bytes), sample)
}

/// The facts of a JPEG header that decide whether the platform decoder gives
/// the same picture as the in-process one.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
struct Photo {
    long_edge: u32,
    /// Byte ranges of the segments that only describe the image.
    metadata: Vec<std::ops::Range<usize>>,
}

#[cfg_attr(not(any(windows, target_os = "android")), allow(dead_code))]
impl Photo {
    /// `None` for a file the platform decoder must not get:
    /// - CMYK, and RGB stored without the YCbCr transform: the colours differ.
    /// - A truncated file: the in-process decoder keeps the result it always had,
    ///   with grey for the missing part.
    fn parse(bytes: &[u8]) -> Option<Photo> {
        let mut at = bytes.starts_with(&[0xff, 0xd8]).then_some(2)?;
        let mut long_edge = 0;
        let mut metadata = Vec::new();
        loop {
            let &[0xff, marker, high, low] = bytes.get(at..at + 4)? else {
                return None;
            };
            // A fill byte: the marker starts at the next one.
            if marker == 0xff {
                at += 1;
                continue;
            }
            let end = at + 2 + usize::from(u16::from_be_bytes([high, low]));
            let payload = bytes.get(at + 4..end)?;
            match marker {
                0xc0..=0xc2 => long_edge = ycbcr_long_edge(payload)?,
                // Every other frame type is lossless, arithmetic or hierarchical.
                0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => return None,
                0xee if payload.starts_with(b"Adobe") && payload.get(11) != Some(&1) => {
                    return None
                }
                0xe1..=0xed | 0xef | 0xfe => metadata.push(at..end),
                0xda => {
                    let complete = bytes[end..]
                        .windows(2)
                        .rev()
                        .any(|pair| pair == [0xff, 0xd9]);
                    return (long_edge > 0 && complete).then_some(Photo {
                        long_edge,
                        metadata,
                    });
                }
                _ => {}
            }
            at = end;
        }
    }

    /// The same image with no metadata segments. Android applies the EXIF
    /// rotation, and Cullant applies it itself.
    #[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
    fn without_metadata(&self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        let mut from = 0;
        for range in &self.metadata {
            out.extend_from_slice(&bytes[from..range.start]);
            from = range.end;
        }
        out.extend_from_slice(&bytes[from..]);
        out
    }
}

/// The long edge of an 8-bit greyscale or YCbCr frame.
fn ycbcr_long_edge(frame: &[u8]) -> Option<u32> {
    let &[8, h1, h0, w1, w0, components, ref ids @ ..] = frame else {
        return None;
    };
    let stored_as_rgb = ids.first() == Some(&b'R') && ids.get(3) == Some(&b'G');
    if !matches!(components, 1 | 3) || stored_as_rgb {
        return None;
    }
    let long = u16::from_be_bytes([h1, h0]).max(u16::from_be_bytes([w1, w0]));
    Some(u32::from(long)).filter(|&long| long > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(image: DynamicImage) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    fn bars() -> image::RgbImage {
        image::RgbImage::from_fn(1200, 800, |x, y| match (x / 300, y / 400) {
            (0, _) => image::Rgb([230, 20, 20]),
            (1, _) => image::Rgb([20, 220, 30]),
            (2, _) => image::Rgb([20, 30, 230]),
            (_, 0) => image::Rgb([240, 240, 240]),
            _ => image::Rgb([90, 90, 90]),
        })
    }

    #[cfg(windows)]
    #[test]
    fn the_platform_decoder_keeps_size_and_colours() {
        for image in [
            DynamicImage::ImageRgb8(bars()),
            DynamicImage::ImageLuma8(DynamicImage::ImageRgb8(bars()).into_luma8()),
        ] {
            let bytes = jpeg(image);
            let expected = image::load_from_memory(&bytes).unwrap().to_rgb8();
            for (edge, size) in [(300, (300, 200)), (u32::MAX, (1200, 800))] {
                let got = decode_jpeg(&bytes, edge).expect("WIC takes it").to_rgb8();
                assert_eq!(got.dimensions(), size);
                for (x, y) in [(150, 100), (450, 100), (750, 100), (1050, 100), (1050, 700)] {
                    let want = expected.get_pixel(x, y).0;
                    let have = got.get_pixel(x * size.0 / 1200, y * size.1 / 800).0;
                    assert!(
                        want.iter().zip(have).all(|(a, b)| a.abs_diff(b) <= 3),
                        "{want:?} became {have:?} at {x},{y}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_file_the_platform_would_draw_wrong_is_refused() {
        let good = jpeg(DynamicImage::ImageRgb8(bars()));
        assert!(Photo::parse(&good).is_some());
        assert!(Photo::parse(&good[..good.len() / 2]).is_none(), "truncated");
        assert!(Photo::parse(&good[..300]).is_none(), "header only");
        assert!(Photo::parse(b"\xff\xd8\x00\x01\x02\x03").is_none());

        let frame = good.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
        let mut cmyk = good.clone();
        cmyk[frame + 9] = 4;
        assert!(Photo::parse(&cmyk).is_none(), "four components");
        let mut rgb = good.clone();
        for (i, id) in b"RGB".iter().enumerate() {
            rgb[frame + 10 + 3 * i] = *id;
        }
        assert!(Photo::parse(&rgb).is_none(), "stored as RGB");
        let mut adobe = good.clone();
        adobe.splice(2..2, *b"\xff\xee\x00\x0eAdobe\x00\x64\x00\x00\x00\x00\x00");
        assert!(Photo::parse(&adobe).is_none(), "Adobe RGB");
    }

    #[test]
    fn metadata_is_removed_and_the_picture_stays() {
        let good = jpeg(DynamicImage::ImageRgb8(bars()));
        let mut tagged = good.clone();
        tagged.splice(2..2, *b"\xff\xe1\x00\x08Exif\x00\x00\xff\xe2\x00\x05ICC");
        let photo = Photo::parse(&tagged).unwrap();
        assert_eq!(photo.long_edge, 1200);
        assert_eq!(photo.without_metadata(&tagged), good);
    }
}

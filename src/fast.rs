//! Fast path for ordinary 8-bit sRGB JPEG/PNG display. None means the caller
//! should use the system decoder, unless the request has already gone stale.
use crate::geometry::{Pixels, proportional};
use fast_image_resize::{
    FilterType, MulDiv, PixelType, ResizeAlg, ResizeOptions, Resizer, images::Image,
};
use image::{
    ColorType, DynamicImage, ImageDecoder, Limits, RgbImage, RgbaImage,
    codecs::{jpeg::JpegDecoder, png::PngDecoder},
};
use nsh_core::element::ImageSrc;
use objc2_core_foundation::CFData;
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceSRGB};
use std::{
    fs::File,
    io::{Cursor, Read},
    path::Path,
};

const MAX_SIDE: u32 = 16_384;
const MAX_PIXELS: u64 = 32_000_000;

// ImageIO can downsample a JPEG during decoding at 1/2 size and below.
// For very compact images the Rust path still wins even after resizing.
fn prefer_jpeg_subsampling(size: Pixels, target: u32, bytes: u64) -> bool {
    let longest = size.0.max(size.1);
    longest >= 4096
        && longest / 2 >= target
        && bytes.saturating_mul(8) >= u64::from(size.0) * u64::from(size.1)
}

pub(crate) fn decode(
    path: &Path,
    size: Pixels,
    max_side: u32,
    cancelled: &dyn Fn() -> bool,
) -> Option<ImageSrc> {
    let ext = path.extension()?;
    let jpeg = ["jpg", "jpeg", "jpe"]
        .iter()
        .any(|e| ext.eq_ignore_ascii_case(e));
    if !(jpeg || ext.eq_ignore_ascii_case("png"))
        || max_side == 0
        || size.0.min(size.1) == 0
        || size.0.max(size.1) > MAX_SIDE
        || u64::from(size.0) * u64::from(size.1) > MAX_PIXELS
        || cancelled()
    {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let info = file.metadata().ok()?;
    if !info.is_file() || !(1..=nsh_core::image::loader::MAX_BYTES).contains(&info.len()) {
        return None;
    }
    if jpeg && prefer_jpeg_subsampling(size, max_side, info.len()) {
        return None;
    }
    // Do not allow a growing file to defeat the encoded byte limit.
    let mut bytes = vec![0; info.len() as usize];
    for part in bytes.chunks_mut(1024 * 1024) {
        if cancelled() {
            return None;
        }
        file.read_exact(part).ok()?;
    }
    if cancelled() {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_PIXELS * 4);
    let pixels = if jpeg {
        let has_profile = jpeg_header(&bytes)?;
        let mut decoder = JpegDecoder::new(Cursor::new(bytes)).ok()?;
        decoder.set_limits(limits).ok()?;
        decode_pixels(decoder, has_profile, size, max_side, cancelled)?
    } else {
        let has_profile = png_header(&bytes)?;
        let decoder = PngDecoder::with_limits(Cursor::new(bytes), limits).ok()?;
        if decoder.is_apng().ok()?
            || decoder
                .gamma_value()
                .ok()?
                .is_some_and(|g| (g - 0.45455).abs() > 0.0001)
        {
            return None;
        }
        decode_pixels(decoder, has_profile, size, max_side, cancelled)?
    };
    (!cancelled()).then(|| ImageSrc::rgba(pixels.width(), pixels.height(), pixels.into_raw()))
}

// The JPEG decoder also exposes CMYK and YCCK as RGB after conversion.
// Check the *source* frame before accepting that output. Defer multi-picture
// JPEGs (including HDR gain maps) and nonstandard frames to ImageIO.
fn jpeg_header(bytes: &[u8]) -> Option<bool> {
    let mut data = bytes.strip_prefix(&[0xff, 0xd8])?;
    let mut frame = false;
    let mut profile = false;
    loop {
        let &[0xff, marker, hi, lo, ..] = data else {
            return None;
        };
        let len = u16::from_be_bytes([hi, lo]) as usize;
        let body = data.get(4..len + 2)?;
        match marker {
            0xc0..=0xc2 if !frame && body.first() == Some(&8) && body.get(5) == Some(&3) => {
                frame = true
            }
            0xe2 if body.starts_with(b"MPF\0") => return None,
            0xe2 if body.starts_with(b"ICC_PROFILE\0") => profile = true,
            0xda if frame => return Some(profile),
            0xc4 | 0xdb | 0xdd | 0xe0..=0xef | 0xfe => (),
            _ => return None,
        }
        data = data.get(len + 2..)?;
    }
}

// image exposes the ICC profile and gamma, but not all PNG colour chunks.
// Do not treat custom chromaticities or HDR content as untagged sRGB.
fn png_header(bytes: &[u8]) -> Option<bool> {
    let mut data = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let mut profile = false;
    loop {
        let len = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
        let body = data.get(8..8 + len)?;
        match data.get(4..8)? {
            b"IHDR" if body.get(8) != Some(&8) => return None,
            b"iCCP" => profile = true,
            b"cICP" | b"mDCV" | b"cLLI" => return None,
            b"cHRM" => {
                let srgb = [31270, 32900, 64000, 33000, 30000, 60000, 15000, 6000];
                if body.len() != 32
                    || body
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|&v| u32::from_be_bytes(v))
                        .ne(srgb)
                {
                    return None;
                }
            }
            b"IDAT" => return Some(profile),
            _ => (),
        }
        data = data.get(len + 12..)?;
    }
}

fn is_srgb(profile: &[u8]) -> bool {
    if profile.len() > 1024 * 1024 {
        return false;
    }
    let data = CFData::from_bytes(profile);
    // SAFETY: CGColorSpaceCreateWithICCData receives a CFData, and the
    // name constant is immutable. Only accept profiles recognized by macOS.
    unsafe {
        CGColorSpace::with_icc_data(Some(&data))
            .and_then(|space| CGColorSpace::name(Some(&space)))
            .is_some_and(|name| &*name == kCGColorSpaceSRGB)
    }
}

fn decode_pixels(
    mut decoder: impl ImageDecoder,
    has_profile: bool,
    size: Pixels,
    max_side: u32,
    cancelled: &dyn Fn() -> bool,
) -> Option<RgbaImage> {
    if cancelled() || !matches!(decoder.color_type(), ColorType::Rgb8 | ColorType::Rgba8) {
        return None;
    }
    if has_profile && !is_srgb(&decoder.icc_profile().ok()??) {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let (w, h) = decoder.dimensions();
    let oriented = if orientation.to_exif() >= 5 {
        (h, w)
    } else {
        (w, h)
    };
    // Revalidate dimensions against ImageIO before allocating the full bitmap.
    if oriented != size || cancelled() {
        return None;
    }
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    if cancelled() {
        return None;
    }
    let side = w.max(h);
    if side > max_side {
        let tw = proportional(w, side, max_side);
        let th = proportional(h, side, max_side);
        let alpha = image.color() == ColorType::Rgba8;
        let kind = if alpha {
            PixelType::U8x4
        } else {
            PixelType::U8x3
        };
        // We own the decoded buffer. Premultiply it in place so the resizer
        // does not allocate another full-resolution RGBA image.
        let mut src = Image::from_vec_u8(w, h, image.into_bytes(), kind).ok()?;
        let mul_div = MulDiv::new();
        if alpha {
            mul_div.multiply_alpha_inplace(&mut src).ok()?;
            if cancelled() {
                return None;
            }
        }
        let opts = ResizeOptions::new()
            .resize_alg(ResizeAlg::Convolution(FilterType::Bilinear))
            .use_alpha(false);
        let mut target = Image::new(tw, th, kind);
        Resizer::new().resize(&src, &mut target, &opts).ok()?;
        drop(src);
        if cancelled() {
            return None;
        }
        image = if alpha {
            // NSH expects straight alpha. Only the smaller output needs this pass.
            mul_div.divide_alpha_inplace(&mut target).ok()?;
            RgbaImage::from_raw(tw, th, target.into_vec())?.into()
        } else {
            RgbImage::from_raw(tw, th, target.into_vec())?.into()
        };
    }
    // Applying the transform after downsampling avoids rotating the full
    // source for a preview. Mirrored EXIF orientations are included.
    image.apply_orientation(orientation);
    (!cancelled()).then(|| image.into_rgba8())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{
        ExtendedColorType, ImageEncoder,
        codecs::{jpeg::JpegEncoder, png::PngEncoder},
    };
    use objc2_core_graphics::kCGColorSpaceDisplayP3;
    use std::fs;

    #[test]
    fn subsampling_only_for_large_detailed_previews() {
        assert!(prefer_jpeg_subsampling((6000, 4000), 2048, 5_000_000));
        assert!(prefer_jpeg_subsampling((3072, 4096), 2048, 1_572_864));
        assert!(!prefer_jpeg_subsampling((4095, 3072), 2048, 4_000_000));
        assert!(!prefer_jpeg_subsampling((6000, 4000), 2048, 600_000));
        assert!(!prefer_jpeg_subsampling((6000, 4000), 6000, 8_000_000));
    }

    #[test]
    fn jpeg_srgb_with_orientation_and_scaled_preview() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.JPG");
        let mut jpeg = vec![];
        let mut enc = JpegEncoder::new_with_quality(&mut jpeg, 98);
        let profile = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).unwrap();
        enc.set_icc_profile(CGColorSpace::icc_data(Some(&profile)).unwrap().to_vec())
            .unwrap();
        // Big-endian IFD with one EXIF orientation tag, 90 degrees clockwise.
        enc.set_exif_metadata(vec![
            77, 77, 0, 42, 0, 0, 0, 8, 0, 1, 1, 18, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0,
        ])
        .unwrap();
        let mut rgb = [255, 0, 0].repeat(64 * 16);
        rgb.extend([0, 0, 255].repeat(64 * 16));
        enc.write_image(&rgb, 64, 32, ExtendedColorType::Rgb8)
            .unwrap();
        fs::write(&file, &jpeg).unwrap();
        assert!(decode(&file, (32, 64), 32, &|| false).is_some());
        assert!(decode(&file, (64, 32), 32, &|| false).is_none());
        let decoder = JpegDecoder::new(Cursor::new(jpeg)).unwrap();
        let preview = decode_pixels(decoder, true, (32, 64), 32, &|| false).unwrap();
        assert_eq!(preview.dimensions(), (16, 32));
        assert!(preview.get_pixel(1, 1)[2] > 245);
        assert!(preview.get_pixel(14, 1)[0] > 245);
    }

    #[test]
    fn png_preserves_straight_alpha_and_does_not_upscale() {
        let data = nsh_core::image::rgba_png(2, 1, &[255, 0, 0, 255, 0, 0, 255, 0]);
        let render = |side| {
            decode_pixels(
                PngDecoder::new(Cursor::new(&data)).unwrap(),
                false,
                (2, 1),
                side,
                &|| false,
            )
            .unwrap()
        };
        let full = render(20);
        assert_eq!(full.dimensions(), (2, 1));
        assert_eq!(full.get_pixel(1, 0)[3], 0);
        let small = render(1);
        let [r, g, b, a] = small.get_pixel(0, 0).0;
        assert!(r >= 253 && g == 0 && b == 0 && (127..=128).contains(&a));
    }

    #[test]
    fn in_place_png_resize_matches_alpha_aware_filter_pixel_for_pixel() {
        use fast_image_resize::images::ImageRef;

        // Odd widths exercise both SIMD and tail pixels. Fully transparent
        // pixels retain nonzero RGB so bleeding would change the result.
        let (w, h) = (43, 29);
        let pixels = RgbaImage::from_fn(w, h, |x, y| {
            let alpha = [0, 1, 63, 127, 190, 254, 255][((x + 3 * y) % 7) as usize];
            image::Rgba([(250 - 5 * x) as u8, (8 * y) as u8, (x ^ y) as u8, alpha])
        });
        let png = nsh_core::image::rgba_png(w, h, pixels.as_raw());
        let src = ImageRef::new(w, h, pixels.as_raw(), PixelType::U8x4).unwrap();
        let opts = ResizeOptions::new()
            .resize_alg(ResizeAlg::Convolution(FilterType::Bilinear))
            .use_alpha(true);
        for side in [31, 19, 7] {
            let decoder = PngDecoder::new(Cursor::new(&png)).unwrap();
            let actual = decode_pixels(decoder, false, (w, h), side, &|| false).unwrap();
            let height = proportional(h, w, side);
            let mut expected = Image::new(side, height, PixelType::U8x4);
            Resizer::new().resize(&src, &mut expected, &opts).unwrap();
            assert_eq!(actual.dimensions(), (side, height));
            assert_eq!(actual.as_raw().as_slice(), expected.buffer(), "side={side}");
        }
    }

    #[test]
    fn rejects_wide_gamut_and_16bit() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.png");
        let mut enc = PngEncoder::new(File::create(&file).unwrap());
        let p3 = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceDisplayP3 })).unwrap();
        enc.set_icc_profile(CGColorSpace::icc_data(Some(&p3)).unwrap().to_vec())
            .unwrap();
        enc.write_image(&[255, 0, 0], 1, 1, ExtendedColorType::Rgb8)
            .unwrap();
        assert!(decode(&file, (1, 1), 1, &|| false).is_none());
        PngEncoder::new(File::create(&file).unwrap())
            .write_image(&[0; 6], 1, 1, ExtendedColorType::Rgb16)
            .unwrap();
        assert!(decode(&file, (1, 1), 1, &|| false).is_none());
    }

    #[test]
    fn respects_limits_and_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.png");
        fs::write(&file, nsh_core::image::rgba_png(2, 1, &[72; 8])).unwrap();
        assert!(decode(&file, (2, 1), 1, &|| false).is_some());
        let calls = std::cell::Cell::new(0);
        assert!(
            decode(&file, (2, 1), 1, &|| {
                calls.set(calls.get() + 1);
                calls.get() > 3
            })
            .is_none()
        );
        assert!(calls.get() > 3);
        assert!(decode(&file, (2, 1), 0, &|| false).is_none());
        assert!(decode(&file, (u32::MAX, 1), 1, &|| false).is_none());
        File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_len(nsh_core::image::loader::MAX_BYTES + 1)
            .unwrap();
        assert!(decode(&file, (2, 1), 1, &|| false).is_none());
        fs::write(&file, b"not a png").unwrap();
        assert!(decode(&file, (2, 1), 1, &|| false).is_none());
    }
}

//! ImageIO decoding and export. Crops use display pixels, measured from the
//! top left *after* applying EXIF orientation, just like the NSH preview.
use crate::prefs::tr;
use std::{
    fs::{self, File},
    io::{self, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};

use nsh_core::element::ImageSrc;
use nsh_platform_apple::image_source;
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFMutableData, CFNumber, CFRetained, CFString, CFType, CFURL, CGPoint,
    CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo, CGInterpolationQuality, kCGColorSpaceSRGB,
};
use objc2_image_io::{
    CGImageDestination, CGImageSource, kCGImageDestinationLossyCompressionQuality,
    kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
    kCGImageSourceThumbnailMaxPixelSize,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
    Tiff,
    Heic,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Tiff => "tiff",
            Self::Heic => "heic",
        }
    }

    fn uti(self) -> &'static str {
        match self {
            Self::Png => "public.png",
            Self::Jpeg => "public.jpeg",
            Self::Tiff => "public.tiff",
            Self::Heic => "public.heic",
        }
    }

    fn opaque(self) -> bool {
        matches!(self, Self::Jpeg | Self::Heic)
    }
}

pub(crate) fn open(path: &Path) -> Result<CFRetained<CGImageSource>, String> {
    let url = CFURL::from_file_path(path).ok_or(tr("无法识别图片路径", "Invalid image path."))?;
    // SAFETY: ImageIO retains the file URL and owns its decoder.
    unsafe { CGImageSource::with_url(&url, None) }.ok_or_else(|| {
        tr(
            "无法读取图片，请检查文件与文件夹权限",
            "Couldn’t read the image. Check file and folder permissions.",
        )
        .into()
    })
}

pub fn needs_native_color(source: &CGImageSource) -> bool {
    use objc2_image_io::{kCGImagePropertyDepth, kCGImagePropertyProfileName};
    let index = image_source::still(source, 0);
    // SAFETY: ImageIO uses CFString keys. Check the types of both values.
    unsafe {
        let Some(props) = source.properties_at_index(index, None) else {
            return true;
        };
        let props: &CFDictionary<CFString, CFType> = props.cast_unchecked();
        let deep = props
            .get(kCGImagePropertyDepth)
            .and_then(|v| v.downcast_ref::<CFNumber>()?.as_i64())
            .is_some_and(|depth| depth > 8);
        deep || props
            .get(kCGImagePropertyProfileName)
            .and_then(|v| v.downcast_ref::<CFString>().map(|s| s.to_string()))
            .is_some_and(|name| !name.to_ascii_lowercase().contains("srgb"))
    }
}

pub fn dimensions(path: &Path) -> Result<(u32, u32), String> {
    let source = open(path)?;
    match image_source::source_size(&source) {
        (0, _) | (_, 0) => Err(tr(
            "图片已损坏或系统不支持此格式",
            "The image is damaged or its format is unsupported.",
        )
        .into()),
        size => Ok(size),
    }
}

fn rect([x, y, w, h]: [u32; 4]) -> CGRect {
    CGRect::new(
        CGPoint::new(x.into(), y.into()),
        CGSize::new(w.into(), h.into()),
    )
}

/// Decode from the source, never the file's embedded thumbnail. The
/// thumbnail API, unlike image_at_index(), also handles mirrored EXIF.
fn oriented(
    source: &CGImageSource,
    index: usize,
    max_side: u32,
) -> Result<CFRetained<CGImage>, String> {
    let side = CFNumber::new_i64(max_side.into());
    let yes = CFBoolean::new(true);
    let values: [&CFType; 3] = [yes, yes, &side];
    // SAFETY: the option keys expect exactly two Booleans and one number.
    unsafe {
        let keys = [
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceCreateThumbnailWithTransform,
            kCGImageSourceThumbnailMaxPixelSize,
        ];
        let options = CFDictionary::from_slices(&keys, &values);
        source.thumbnail_at_index(index, Some(options.as_opaque()))
    }
    .ok_or_else(|| tr("无法解码原图", "Couldn’t decode the original image.").into())
}

/// Large files stay on disk. Only the scaled, decoded pixels cross into NSH.
pub fn preview(path: &Path, max_side: u32) -> Result<ImageSrc, String> {
    let source = open(path)?;
    preview_from_source(&source, max_side)
}

pub fn preview_from_source(source: &CGImageSource, max_side: u32) -> Result<ImageSrc, String> {
    let (w, h, pixels) = render_preview(source, max_side)?;
    Ok(ImageSrc::rgba(w, h, pixels))
}

#[cfg(test)]
fn preview_pixels(path: &Path, max_side: u32) -> Result<(u32, u32, Vec<u8>), String> {
    let source = open(path)?;
    render_preview(&source, max_side)
}

fn render_preview(source: &CGImageSource, max_side: u32) -> Result<(u32, u32, Vec<u8>), String> {
    let limit = max_side.clamp(1, 4096);
    let index = image_source::shown(source, limit, 1).start;
    let (width, height) = image_source::image_size(source, index);
    if width == 0 || height == 0 {
        return Err(tr("无法读取图片尺寸", "Couldn’t read the image dimensions.").into());
    }
    let image = oriented(source, index, limit.min(width.max(height)))?;
    let w = CGImage::width(Some(&image));
    let h = CGImage::height(Some(&image));
    if w == 0 || h == 0 || w.max(h) > limit as usize {
        return Err(tr(
            "无法生成指定尺寸的预览",
            "Couldn’t create a preview at this size.",
        )
        .into());
    }
    let mut pixels = vec![0u8; w * h * 4];
    // SAFETY: the tightly packed Vec is sized for the checked dimensions.
    // The context has exclusive access until dropped at the end of this block.
    unsafe {
        let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB))
            .ok_or(tr("无法创建色彩空间", "Couldn’t create the color space."))?;
        let target = CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            w,
            h,
            8,
            w * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
        )
        .ok_or(tr("无法生成图片预览", "Couldn’t create an image preview."))?;
        CGContext::draw_image(
            Some(&target),
            rect([0, 0, w as u32, h as u32]),
            Some(&image),
        );
        CGContext::flush(Some(&target));
    }
    // Core Graphics gives premultiplied RGBA. NSH expects straight RGBA.
    for px in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(px[3]);
        if (1..255).contains(&alpha) {
            for channel in &mut px[..3] {
                *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    Ok((w as u32, h as u32, pixels))
}

pub(crate) fn extract(path: &Path, crop: [u32; 4]) -> Result<CFRetained<CGImage>, String> {
    let source = open(path)?;
    let index = image_source::shown(&source, 0, 1).start;
    let (w, h) = image_source::image_size(&source, index);
    let [x, y, cw, ch] = crop;
    if cw == 0
        || ch == 0
        || u64::from(x) + u64::from(cw) > w.into()
        || u64::from(y) + u64::from(ch) > h.into()
    {
        return Err(tr(
            "裁剪范围超出原图，请重新选择",
            "The crop extends beyond the image. Select a new area.",
        )
        .into());
    }
    if u64::from(w) * u64::from(h) > 200_000_000 {
        return Err(tr(
            "原图超过 2 亿像素，暂不支持编辑",
            "Images larger than 200 megapixels can’t be edited.",
        )
        .into());
    }
    let image = oriented(&source, index, w.max(h))?;
    if CGImage::width(Some(&image)) != w as usize || CGImage::height(Some(&image)) != h as usize {
        return Err(tr(
            "无法按原图尺寸解码，已取消导出",
            "Export canceled. The image couldn’t be decoded at full size.",
        )
        .into());
    }
    CGImage::with_image_in_rect(Some(&image), rect(crop))
        .ok_or_else(|| tr("无法裁剪图片", "Couldn’t crop the image.").into())
}

fn bitmap((w, h): (u32, u32), opaque: bool) -> Result<CFRetained<CGContext>, String> {
    let alpha = if opaque {
        CGImageAlphaInfo::NoneSkipLast
    } else {
        CGImageAlphaInfo::PremultipliedLast
    };
    // SAFETY: Core Graphics manages the buffer (null pointer) with 4 bytes
    // per pixel, in sRGB. Dimensions are checked before allocation.
    unsafe {
        let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB))
            .ok_or(tr("无法创建色彩空间", "Couldn’t create the color space."))?;
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            w as usize,
            h as usize,
            8,
            w as usize * 4,
            Some(&space),
            alpha.0 | CGImageByteOrderInfo::Order32Big.0,
        )
    }
    .ok_or_else(|| {
        tr(
            "无法分配图片内存，请减小导出尺寸",
            "Not enough memory. Choose a smaller export size.",
        )
        .into()
    })
}

fn render(
    source: &Path,
    crop: [u32; 4],
    size: (u32, u32),
    opaque: bool,
) -> Result<CFRetained<CGImage>, String> {
    let (w, h) = size;
    if !(1..=65_535).contains(&w)
        || !(1..=65_535).contains(&h)
        || u64::from(w) * u64::from(h) > 120_000_000
    {
        return Err(tr(
            "宽高应为 1 至 65535 像素，且总像素不超过 1.2 亿",
            "Use 1–65,535 pixels per side and up to 120 megapixels in total.",
        )
        .into());
    }
    let image = extract(source, crop)?;
    let target = bitmap(size, opaque)?;
    let context = Some(&*target);
    let bounds = rect([0, 0, w, h]);
    if opaque {
        CGContext::set_rgb_fill_color(context, 1.0, 1.0, 1.0, 1.0);
        CGContext::fill_rect(context, bounds);
    } else {
        CGContext::clear_rect(context, bounds);
    }
    CGContext::set_interpolation_quality(context, CGInterpolationQuality::High);
    CGContext::draw_image(context, bounds, Some(&image));
    CGBitmapContextCreateImage(context)
        .ok_or_else(|| tr("无法生成导出图片", "Couldn’t create the image for export.").into())
}

fn encode(
    image: &CGImage,
    format: Format,
    quality: u8,
) -> Result<CFRetained<CFMutableData>, String> {
    // SAFETY: a single image is written to a fresh, exclusively owned
    // buffer. ImageIO expects a CFNumber in the range 0...1 for quality.
    unsafe {
        let data = CFMutableData::new(None, 0).ok_or(tr(
            "无法分配导出缓存",
            "Not enough memory to export the image.",
        ))?;
        let destination =
            CGImageDestination::with_data(&data, &CFString::from_str(format.uti()), 1, None)
                .ok_or(tr(
                    "系统不支持此导出格式",
                    "This Mac doesn’t support the selected export format.",
                ))?;
        let ratio = CFNumber::new_f64(f64::from(quality) / 100.0);
        let properties =
            CFDictionary::from_slices(&[kCGImageDestinationLossyCompressionQuality], &[&*ratio]);
        destination.add_image(image, format.opaque().then_some(properties.as_opaque()));
        if !destination.finalize() || data.is_empty() {
            return Err(tr(
                "无法编码此图片，请更换格式或尺寸",
                "Couldn’t encode the image. Try another format or size.",
            )
            .into());
        }
        Ok(data)
    }
}

/// Only the selected file may be writable in the sandbox. Avoid sibling
/// temporary files. create_new also rejects aliases to the original image.
pub(crate) fn save_copy(path: &Path, data: &[u8]) -> Result<(), String> {
    let mut file = File::create_new(path).map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => tr(
            "文件已存在，请为副本换一个名称",
            "A file with this name already exists. Choose another name.",
        )
        .to_owned(),
        _ if crate::prefs::english() => format!("Couldn’t create a copy. {error}"),
        _ => format!("无法创建副本：{error}"),
    })?;
    if let Err(error) = file.write_all(data).and_then(|()| file.sync_all()) {
        if let (Ok(actual), Ok(created)) = (path.symlink_metadata(), file.metadata())
            && (actual.dev(), actual.ino()) == (created.dev(), created.ino())
        {
            let _ = fs::remove_file(path);
        }
        return Err(if crate::prefs::english() {
            format!("Couldn’t save a copy. {error}")
        } else {
            format!("无法保存副本：{error}")
        });
    }
    Ok(())
}

pub fn export(
    source: &Path,
    dest: &Path,
    crop: [u32; 4],
    size: (u32, u32),
    format: Format,
    quality: u8,
) -> Result<(), String> {
    if source == dest || dest.symlink_metadata().is_ok() {
        return Err(tr(
            "文件已存在，请为副本换一个名称",
            "A file with this name already exists. Choose another name.",
        )
        .into());
    }
    if format.opaque() && !(1..=100).contains(&quality) {
        return Err(tr(
            "图片质量应在 1 至 100 之间",
            "Set image quality between 1 and 100.",
        )
        .into());
    }
    let image = render(source, crop, size, format.opaque())?;
    let data = encode(&image, format, quality)?;
    // SAFETY: the encoder was dropped before returning this buffer; nothing
    // can mutate its bytes for the duration of this synchronous write.
    save_copy(dest, unsafe { data.as_bytes_unchecked() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_graphics::CGBitmapContextGetData;
    use objc2_image_io::kCGImagePropertyOrientation;
    use std::{os::unix::fs::symlink, path::PathBuf};

    // An asymmetric TIFF with red/green across the top, blue/transparent below.
    fn sample(folder: &Path, orientation: i32) -> PathBuf {
        let canvas = bitmap((160, 96), false).unwrap();
        let ctx = Some(&*canvas);
        CGContext::clear_rect(ctx, rect([0, 0, 160, 96]));
        for (x, y, r, g, b) in [
            (0, 48, 1., 0., 0.),
            (80, 48, 0., 1., 0.),
            (0, 0, 0., 0., 1.),
        ] {
            CGContext::set_rgb_fill_color(ctx, r, g, b, 1.);
            CGContext::fill_rect(ctx, rect([x, y, 80, 48]));
        }
        let image = CGBitmapContextCreateImage(ctx).unwrap();
        let path = folder.join(format!("测试 图片 #{orientation}.tiff"));
        // SAFETY: write one image and a valid numeric EXIF orientation.
        unsafe {
            let data = CFMutableData::new(None, 0).unwrap();
            let destination =
                CGImageDestination::with_data(&data, &CFString::from_str("public.tiff"), 1, None)
                    .unwrap();
            let value = CFNumber::new_i32(orientation);
            let properties = CFDictionary::from_slices(&[kCGImagePropertyOrientation], &[&*value]);
            destination.add_image(&image, Some(properties.as_opaque()));
            assert!(destination.finalize());
            fs::write(&path, data.to_vec()).unwrap();
        }
        path
    }

    fn pixel(path: &Path, x: u32, y: u32) -> [u8; 4] {
        let image = extract(path, [x, y, 1, 1]).unwrap();
        let canvas = bitmap((1, 1), false).unwrap();
        let ctx = Some(&*canvas);
        CGContext::clear_rect(ctx, rect([0, 0, 1, 1]));
        CGContext::draw_image(ctx, rect([0, 0, 1, 1]), Some(&image));
        CGContext::flush(ctx);
        let bytes = CGBitmapContextGetData(ctx).cast::<[u8; 4]>();
        assert!(!bytes.is_null());
        // SAFETY: a one-pixel RGBA context has exactly four bytes, and
        // canvas retains the storage until after the copy.
        unsafe { *bytes }
    }

    #[test]
    fn large_file_preview_is_bounded_and_oriented_in_screen_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = sample(dir.path(), 6);
        // Sparse trailing padding simulates crossing the encoded file limit
        // without writing a large test asset to disk.
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(nsh_core::image::loader::MAX_BYTES + 1)
            .unwrap();
        let (w, h, pixels) = preview_pixels(&path, 80).unwrap();
        assert_eq!((w, h), (48, 80));
        let read = |x: usize, y: usize| {
            let i = 4 * (x + y * w as usize);
            &pixels[i..i + 4]
        };
        assert_eq!(read(5, 5), [0, 0, 255, 255]);
        assert_eq!(read(42, 5), [255, 0, 0, 255]);
        assert_eq!(read(5, 74), [0, 0, 0, 0]);
        assert_eq!(read(42, 74), [0, 255, 0, 255]);
        assert!(!preview(&path, 80).unwrap().is_empty());
        assert_eq!(preview_pixels(&path, 80).unwrap().2, pixels);
        let (w, h, _) = preview_pixels(&path, u32::MAX).unwrap();
        assert_eq!((w, h), (96, 160)); // Never upscale.
    }

    #[test]
    fn preview_caps_size_and_returns_straight_alpha() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide.png");
        let pixels = [255u8, 0, 0, 128].repeat(8192 * 12);
        fs::write(&path, nsh_core::image::rgba_png(8192, 12, &pixels)).unwrap();
        let (w, h, rgba) = preview_pixels(&path, u32::MAX).unwrap();
        assert_eq!((w, h), (4096, 6));
        assert_eq!(rgba.len(), 4096 * 6 * 4);
        assert_eq!(&rgba[4096..4100], [255, 0, 0, 128]);
    }

    #[test]
    fn oriented_dimensions_crop_and_resize() {
        let dir = tempfile::tempdir().unwrap();
        let red = [255, 0, 0, 255];
        let green = [0, 255, 0, 255];
        let blue = [0, 0, 255, 255];
        let clear = [0, 0, 0, 0];
        let corners = [
            (red, green),
            (green, red),
            (clear, blue),
            (blue, clear),
            (red, blue),
            (blue, red),
            (clear, green),
            (green, clear),
        ];
        for (i, (top_left, top_right)) in corners.into_iter().enumerate() {
            let src = sample(dir.path(), i as i32 + 1);
            let (w, h) = if i < 4 { (160, 96) } else { (96, 160) };
            assert_eq!(dimensions(&src).unwrap(), (w, h));
            let dest = dir.path().join(format!("裁剪{i}.png"));
            export(
                &src,
                &dest,
                [8, 9, w - 16, h / 2 - 10],
                (53, 27),
                Format::Png,
                90,
            )
            .unwrap();
            assert_eq!(dimensions(&dest).unwrap(), (53, 27));
            assert_eq!(pixel(&dest, 3, 12), top_left, "EXIF {}", i + 1);
            assert_eq!(pixel(&dest, 50, 12), top_right, "EXIF {}", i + 1);
        }
    }

    #[test]
    fn all_formats_have_correct_type_size_and_transparency() {
        let dir = tempfile::tempdir().unwrap();
        let src = sample(dir.path(), 1);
        for format in [Format::Jpeg, Format::Png, Format::Tiff, Format::Heic] {
            let dest = dir.path().join(format!("副本.{}", format.ext()));
            export(&src, &dest, [0, 0, 160, 96], (131, 79), format, 95).unwrap();
            assert_eq!(dimensions(&dest).unwrap(), (131, 79));
            let saved = open(&dest).unwrap();
            // SAFETY: a read-only type query on a retained ImageIO source.
            assert_eq!(unsafe { saved.r#type() }.unwrap().to_string(), format.uti());
            let rgba = pixel(&dest, 102, 62);
            if format.opaque() {
                assert!(rgba.into_iter().all(|v| v > 245), "{format:?} {rgba:?}");
            } else {
                assert_eq!(rgba, [0; 4]);
            }
        }
    }

    #[test]
    fn webp_to_png() {
        // A 12×10 solid red VP8L fixture generated with libwebp.
        let data = [
            0x52, 0x49, 0x46, 0x46, 0x1c, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50,
            0x38, 0x4c, 0x0f, 0x00, 0x00, 0x00, 0x2f, 0x0b, 0x40, 0x02, 0x00, 0x07, 0x10, 0xf5,
            0x8f, 0xfe, 0x07, 0x22, 0xa2, 0xff, 0x01, 0x00,
        ];
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("红.webp");
        let dest = dir.path().join("红.png");
        fs::write(&src, data).unwrap();
        assert_eq!(dimensions(&src).unwrap(), (12, 10));
        export(&src, &dest, [1, 2, 8, 6], (32, 24), Format::Png, 90).unwrap();
        assert_eq!(dimensions(&dest).unwrap(), (32, 24));
        let [r, g, b, a] = pixel(&dest, 16, 12);
        assert!(r > 245 && g < 10 && b < 10 && a == 255);
    }

    #[test]
    fn never_clobbers_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let original = sample(dir.path(), 1);
        let before = fs::read(&original).unwrap();
        let link = dir.path().join("link.tiff");
        let hard_link = dir.path().join("hard_link.tiff");
        symlink(&original, &link).unwrap();
        fs::hard_link(&original, &hard_link).unwrap();
        for dest in [&original, &link, &hard_link] {
            assert!(export(&original, dest, [0, 0, 10, 10], (5, 5), Format::Tiff, 95).is_err());
            assert!(save_copy(dest, b"new").is_err());
        }
        let copy = dir.path().join("副本.png");
        let save = || export(&original, &copy, [0, 0, 160, 96], (80, 48), Format::Png, 90);
        save().unwrap();
        let written = fs::read(&copy).unwrap();
        assert!(save().is_err());
        assert_eq!(fs::read(&copy).unwrap(), written);
        assert_eq!(fs::read(&original).unwrap(), before);
    }

    #[test]
    fn rejects_invalid_inputs_without_leaving_files() {
        let dir = tempfile::tempdir().unwrap();
        let original = sample(dir.path(), 1);
        let dest = dir.path().join("invalid.jpg");
        for (crop, size, quality) in [
            ([0, 0, 10, 10], (0, 1), 90),
            ([0, 0, 10, 10], (65_536, 1), 90),
            ([0, 0, 10, 10], (1, 65_536), 90),
            ([0, 0, 10, 10], (12_001, 10_000), 90),
            ([0, 0, 10, 10], (30_000, 30_000), 90),
            ([0, 0, 10, 10], (1, 1), 101),
            ([0, 0, 0, 1], (1, 1), 90),
            ([0, 0, 1, 97], (1, 1), 90),
            ([u32::MAX, 0, 3, 1], (1, 1), 90),
        ] {
            assert!(export(&original, &dest, crop, size, Format::Jpeg, quality).is_err());
        }
        let broken = dir.path().join("broken.png");
        fs::write(&broken, b"not an image").unwrap();
        assert!(dimensions(&broken).is_err());
        assert!(preview(&broken, 160).is_err());
        assert!(export(&broken, &dest, [0, 0, 2, 2], (1, 1), Format::Jpeg, 90).is_err());
        assert!(!dest.exists());
    }
}

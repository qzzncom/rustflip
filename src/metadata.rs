//! Read only the displayed frame's ImageIO properties. Nothing is written,
//! reverse-geocoded or cached outside the life of the info panel.
use crate::{codec, prefs::tr};
use nsh_platform_apple::image_source;
use nsh_platform_macos::{
    objc2::rc::autoreleasepool,
    objc2_foundation::{NSDate, NSDateFormatter, NSString},
};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFString, CFType};
use objc2_image_io::*;
use std::{path::Path, time::UNIX_EPOCH};

#[derive(Clone)]
pub struct Section {
    pub title: &'static str,
    pub fields: Vec<(&'static str, String)>,
}

impl Section {
    fn new(title: &'static str) -> Self {
        Self {
            title,
            fields: Vec::new(),
        }
    }
    fn add(&mut self, label: &'static str, value: impl ToString) {
        self.fields.push((label, value.to_string()));
    }
    fn optional(&mut self, label: &'static str, value: Option<String>) {
        if let Some(value) = value {
            self.add(label, value);
        }
    }
}

type Dictionary = CFDictionary<CFString, CFType>;
#[derive(Clone, Copy)]
struct Props<'a>(Option<&'a Dictionary>);

impl<'a> Props<'a> {
    fn group(self, key: &CFString) -> Self {
        // SAFETY: ImageIO returns an immutable property tree, owned by
        // the enclosing dictionary throughout the borrow. Every nested
        // dictionary has CFString keys and CoreFoundation object values.
        Self(unsafe {
            self.0
                .and_then(|d| d.get_unchecked(key))
                .and_then(|v| v.downcast_ref::<CFDictionary>())
                .map(|d| d.cast_unchecked())
        })
    }
    fn string(self, key: &CFString) -> Option<String> {
        let value = self.0?.get(key)?;
        let s = value.downcast_ref::<CFString>()?;
        if s.length() > 4096 {
            return None;
        }
        let clean = s
            .to_string()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        (!clean.is_empty()).then_some(clean)
    }
    fn num(self, key: &CFString) -> Option<f64> {
        let value = self.0?.get(key)?;
        let n = if let Some(array) = value.downcast_ref::<CFArray>() {
            // SAFETY: ImageIO arrays contain CoreFoundation objects. ISO
            // speed ratings are commonly returned as a one-element array.
            let array: &CFArray<CFType> = unsafe { array.cast_unchecked() };
            array.get(0)?.downcast_ref::<CFNumber>()?.as_f64()?
        } else {
            value.downcast_ref::<CFNumber>()?.as_f64()?
        };
        n.is_finite().then_some(n)
    }
    fn positive(self, key: &CFString) -> Option<f64> {
        self.num(key).filter(|n| *n > 0.)
    }
}

fn decimal(n: f64) -> String {
    format!("{n:.2}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

fn exposure(seconds: f64) -> String {
    let reciprocal = seconds.recip();
    if seconds < 1. && reciprocal.is_finite() && (reciprocal - reciprocal.round()).abs() < 0.03 {
        format!("1/{reciprocal:.0} s")
    } else {
        format!("{seconds} s")
    }
}

fn exif_date(s: String) -> String {
    let bytes = s.as_bytes();
    if bytes.len() >= 10 && bytes[4] == b':' && bytes[7] == b':' {
        s.replacen(':', "-", 2)
    } else {
        s
    }
}

fn coordinate(value: f64, reference: &str, latitude: bool) -> Option<String> {
    let (plus, minus, max) = if latitude {
        ("N", "S", 90.)
    } else {
        ("E", "W", 180.)
    };
    let reference = reference.to_ascii_uppercase();
    if !value.is_finite() || value.abs() > max || (reference != plus && reference != minus) {
        return None;
    }
    Some(format!("{:.6}° {reference}", value.abs()))
}

fn file_info(path: &Path) -> Section {
    let mut file = Section::new(tr("文件", "File"));
    if let Some(name) = path.file_name() {
        file.add(tr("名称", "Name"), name.to_string_lossy());
    }
    if let Some(folder) = path.parent() {
        file.add(tr("位置", "Folder"), folder.display());
    }
    if let Ok(meta) = path.metadata() {
        let n = meta.len();
        let bytes = if n >= 1_048_576 {
            format!("{:.2} MiB", n as f64 / 1_048_576.)
        } else if n >= 1024 {
            format!("{:.1} KiB", n as f64 / 1024.)
        } else {
            format!("{n} B")
        };
        file.add(tr("大小", "Size"), bytes);
        if let Ok(time) = meta.modified()
            && let Ok(since) = time.duration_since(UNIX_EPOCH)
        {
            let date = NSDate::dateWithTimeIntervalSince1970(since.as_secs_f64());
            let formatter = NSDateFormatter::new();
            formatter.setDateFormat(Some(&NSString::from_str("yyyy-MM-dd HH:mm:ss")));
            file.add(tr("修改时间", "Modified"), formatter.stringFromDate(&date));
        }
    }
    file
}

fn photo_info(props: Props<'_>, image: &mut Section) -> (Section, Section) {
    let mut photo = Section::new(tr("拍摄信息", "Capture"));
    let mut gps = Section::new(tr("地理位置", "Location"));
    // SAFETY: these are Apple's immutable ImageIO property key constants.
    // Reading any value goes through the checked accessors above.
    unsafe {
        let tiff = props.group(kCGImagePropertyTIFFDictionary);
        let exif = props.group(kCGImagePropertyExifDictionary);
        let aux = props.group(kCGImagePropertyExifAuxDictionary);
        let loc = props.group(kCGImagePropertyGPSDictionary);

        image.optional(
            tr("色彩模式", "Color model"),
            props.string(kCGImagePropertyColorModel),
        );
        image.optional(
            tr("色彩配置", "Profile"),
            props.string(kCGImagePropertyProfileName),
        );
        if let Some(bits) = props.positive(kCGImagePropertyDepth) {
            image.add(tr("位深", "Bit depth"), format!("{bits} bit"));
        }
        if let Some(dpi) = props.positive(kCGImagePropertyDPIWidth) {
            let vertical = props.positive(kCGImagePropertyDPIHeight).unwrap_or(dpi);
            image.add(
                tr("分辨率", "Resolution"),
                format!("{} × {} dpi", decimal(dpi), decimal(vertical)),
            );
        }
        if let Some(orientation) = props
            .num(kCGImagePropertyOrientation)
            .or_else(|| tiff.num(kCGImagePropertyTIFFOrientation))
        {
            let description = match orientation as u8 {
                1 => tr("正常", "Normal"),
                2 => tr("水平镜像", "Mirror horizontally"),
                3 => "180°",
                4 => tr("垂直镜像", "Mirror vertically"),
                5 => tr("转置", "Transpose"),
                6 => tr("顺时针 90°", "90° clockwise"),
                7 => tr("反向转置", "Transverse"),
                8 => tr("逆时针 90°", "90° counterclockwise"),
                _ => tr("未知", "Unknown"),
            };
            image.add(
                tr("原图方向", "Orientation"),
                format!("{description} ({orientation})"),
            );
        }
        image.optional(
            tr("处理软件", "Software"),
            tiff.string(kCGImagePropertyTIFFSoftware),
        );
        image.optional(
            tr("作者", "Artist"),
            tiff.string(kCGImagePropertyTIFFArtist),
        );
        image.optional(
            tr("版权", "Copyright"),
            tiff.string(kCGImagePropertyTIFFCopyright),
        );

        if let Some(date) = exif.string(kCGImagePropertyExifDateTimeOriginal) {
            let mut date = exif_date(date);
            if let Some(offset) = exif.string(kCGImagePropertyExifOffsetTimeOriginal) {
                date.push(' ');
                date.push_str(&offset);
            }
            photo.add(tr("拍摄时间", "Taken"), date);
        } else {
            photo.optional(
                tr("数字化时间", "Digitized"),
                exif.string(kCGImagePropertyExifDateTimeDigitized)
                    .map(exif_date),
            );
        }
        if let Some(date) = tiff.string(kCGImagePropertyTIFFDateTime) {
            image.add(tr("图像时间", "Image date"), exif_date(date));
        }
        photo.optional(tr("制造商", "Make"), tiff.string(kCGImagePropertyTIFFMake));
        photo.optional(tr("相机", "Camera"), tiff.string(kCGImagePropertyTIFFModel));
        photo.optional(
            tr("镜头品牌", "Lens make"),
            exif.string(kCGImagePropertyExifLensMake),
        );
        photo.optional(
            tr("镜头", "Lens"),
            exif.string(kCGImagePropertyExifLensModel)
                .or_else(|| aux.string(kCGImagePropertyExifAuxLensModel)),
        );
        if let Some(sec) = exif.positive(kCGImagePropertyExifExposureTime) {
            photo.add(tr("快门", "Shutter"), exposure(sec));
        }
        if let Some(f) = exif.positive(kCGImagePropertyExifFNumber) {
            photo.add(tr("光圈", "Aperture"), format!("ƒ/{}", decimal(f)));
        }
        if let Some(iso) = exif
            .positive(kCGImagePropertyExifISOSpeedRatings)
            .or_else(|| exif.positive(kCGImagePropertyExifISOSpeed))
        {
            photo.add("ISO", iso);
        }
        if let Some(ev) = exif.num(kCGImagePropertyExifExposureBiasValue) {
            photo.add(
                tr("曝光补偿", "Exposure bias"),
                format!("{} EV", decimal(ev)),
            );
        }
        for (title, key) in [
            (tr("焦距", "Focal length"), kCGImagePropertyExifFocalLength),
            (
                tr("等效焦距", "35 mm equiv."),
                kCGImagePropertyExifFocalLenIn35mmFilm,
            ),
        ] {
            if let Some(mm) = exif.positive(key) {
                photo.add(title, format!("{} mm", decimal(mm)));
            }
        }
        if let Some(flags) = exif.num(kCGImagePropertyExifFlash) {
            photo.add(
                tr("闪光灯", "Flash"),
                if flags as u32 & 1 == 1 {
                    tr("已闪光", "Fired")
                } else {
                    tr("未闪光", "Did not fire")
                },
            );
        }
        if let Some(wb) = exif.num(kCGImagePropertyExifWhiteBalance) {
            photo.add(
                tr("白平衡", "White balance"),
                if wb == 0. {
                    tr("自动", "Auto")
                } else {
                    tr("手动", "Manual")
                },
            );
        }
        for (label, key, reference, latitude) in [
            (
                tr("纬度", "Latitude"),
                kCGImagePropertyGPSLatitude,
                kCGImagePropertyGPSLatitudeRef,
                true,
            ),
            (
                tr("经度", "Longitude"),
                kCGImagePropertyGPSLongitude,
                kCGImagePropertyGPSLongitudeRef,
                false,
            ),
        ] {
            if let (Some(degrees), Some(direction)) = (loc.num(key), loc.string(reference)) {
                gps.optional(label, coordinate(degrees, &direction, latitude));
            }
        }
        if let Some(meters) = loc.num(kCGImagePropertyGPSAltitude) {
            let signed = if loc.num(kCGImagePropertyGPSAltitudeRef) == Some(1.) {
                -meters.abs()
            } else {
                meters
            };
            gps.add(tr("海拔", "Altitude"), format!("{} m", decimal(signed)));
        }
    }
    (photo, gps)
}

pub fn read(path: &Path) -> Vec<Section> {
    autoreleasepool(|_| {
        let file = file_info(path);
        let mut image = Section::new(tr("图像", "Image"));
        let Ok(source) = codec::open(path) else {
            image.add(
                tr("状态", "Status"),
                tr("无法读取图像信息", "Cannot read image properties"),
            );
            return vec![file, image];
        };
        let index = image_source::shown(&source, 0, 1).start;
        let (w, h) = image_source::image_size(&source, index);
        if w > 0 && h > 0 {
            image.add(tr("像素尺寸", "Dimensions"), format!("{w} × {h} px"));
        }
        // SAFETY: read-only ImageIO queries on the open source. ImageIO
        // property dictionary keys are CFStrings and values are CFTypes.
        let (mut photo, gps) = unsafe {
            if let Some(uti) = source.r#type() {
                let uti = uti.to_string();
                let name = match uti.as_str() {
                    "com.compuserve.gif" => "GIF".to_owned(),
                    "com.microsoft.bmp" => "BMP".to_owned(),
                    "com.microsoft.ico" => "ICO".to_owned(),
                    "org.webmproject.webp" => "WebP".to_owned(),
                    _ => uti.rsplit('.').next().unwrap_or(&uti).to_uppercase(),
                };
                image.add(tr("格式", "Format"), name);
            }
            if image_source::is_animation(&source) {
                image.add(tr("帧数", "Frames"), source.count());
            }
            let dict = source.properties_at_index(index, None);
            let props = Props(dict.as_ref().map(|d| d.cast_unchecked()));
            photo_info(props, &mut image)
        };
        if photo.fields.is_empty() {
            photo.add("EXIF", tr("未记录拍摄参数", "No capture details"));
        }
        let mut sections = vec![file, image, photo];
        if !gps.fields.is_empty() {
            sections.push(gps);
        }
        sections
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(section: &Section, value: &str) -> bool {
        section.fields.iter().any(|(_, v)| v == value)
    }

    #[test]
    fn displays_plain_png_and_handles_missing_files() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        let sections = read(&dir.join("welcome.png"));
        assert!(has(&sections[0], "welcome.png"));
        assert!(has(&sections[1], "PNG"));
        assert!(has(&sections[1], "1120 × 620 px"));
        assert!(has(
            &sections[2],
            tr("未记录拍摄参数", "No capture details")
        ));
        assert_eq!(sections.len(), 3);
        let missing = read(&dir.join("does-not-exist.invalid"));
        assert!(has(&missing[0], "does-not-exist.invalid"));
        assert!(has(
            &missing[1],
            tr("无法读取图像信息", "Cannot read image properties")
        ));
    }

    #[test]
    fn capture_and_location_from_typed_dictionaries() {
        // SAFETY: read-only ImageIO constants and owned CF objects.
        unsafe {
            let iso = CFArray::from_objects(&[&*CFNumber::new_i32(400)]);
            let exif = Dictionary::from_slices(
                &[
                    kCGImagePropertyExifISOSpeedRatings,
                    kCGImagePropertyExifExposureTime,
                    kCGImagePropertyExifFNumber,
                    kCGImagePropertyExifDateTimeOriginal,
                    kCGImagePropertyExifLensModel,
                    kCGImagePropertyExifFocalLength,
                ],
                &[
                    &*iso,
                    &*CFNumber::new_f64(1. / 250.),
                    &*CFNumber::new_f64(2.8),
                    &*CFString::from_str("2025:01:02 10:05:33"),
                    &*CFString::from_str("Test lens"),
                    &*CFNumber::new_i32(45),
                ],
            );
            let gps = Dictionary::from_slices(
                &[
                    kCGImagePropertyGPSLatitude,
                    kCGImagePropertyGPSLatitudeRef,
                    kCGImagePropertyGPSLongitude,
                    kCGImagePropertyGPSLongitudeRef,
                    kCGImagePropertyGPSAltitude,
                    kCGImagePropertyGPSAltitudeRef,
                ],
                &[
                    &*CFNumber::new_f64(12.5),
                    &*CFString::from_str("S"),
                    &*CFNumber::new_f64(100.75),
                    &*CFString::from_str("E"),
                    &*CFNumber::new_i32(20),
                    &*CFNumber::new_i32(1),
                ],
            );
            let props = Dictionary::from_slices(
                &[
                    kCGImagePropertyExifDictionary,
                    kCGImagePropertyGPSDictionary,
                    kCGImagePropertyOrientation,
                    kCGImagePropertyTIFFDictionary,
                ],
                &[
                    &*exif,
                    &*gps,
                    &*CFNumber::new_i32(6),
                    &*CFString::from_str("wrong type"),
                ],
            );
            let mut image = Section::new("Image");
            let (capture, location) = photo_info(Props(Some(&props)), &mut image);
            for v in [
                "400",
                "1/250 s",
                "ƒ/2.8",
                "2025-01-02 10:05:33",
                "Test lens",
                "45 mm",
            ] {
                assert!(has(&capture, v), "{v}");
            }
            assert!(image.fields.iter().any(|(_, v)| v.contains("90°")));
            for v in ["12.500000° S", "100.750000° E", "-20 m"] {
                assert!(has(&location, v), "{v}");
            }
        }
    }

    #[test]
    fn checks_geographic_bounds_and_preserves_fractional_seconds() {
        assert_eq!(coordinate(92.0, "N", true), None);
        assert_eq!(coordinate(1.0, "W", true), None);
        assert_eq!(coordinate(f64::NAN, "E", false), None);
        assert_eq!(exposure(0.4), "0.4 s");
        assert_eq!(exposure(2.5), "2.5 s");
    }
}

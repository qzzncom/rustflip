//! One photo per page. Preview, PDF and AppKit printing share physical units.
use crate::codec;
use crate::prefs::tr;
use nsh_core::element::{blocking, run_on_main_thread};
use nsh_platform_apple::image_source;
use objc2_core_foundation::{
    CFDictionary, CFMutableData, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGInterpolationQuality,
};
use objc2_image_io::{kCGImagePropertyDPIHeight, kCGImagePropertyDPIWidth};
use std::{
    ffi::{CString, c_char, c_void},
    path::Path,
};
use tokio::sync::oneshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Fit,
    Fill,
    Actual,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paper {
    A4,
    A3,
    Letter,
    Photo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub turns: u8,
    pub gray: bool,
    pub mode: Mode,
    pub scale: u32,
    pub landscape: bool,
    pub paper: Paper,
    pub margin: u32,
}

const MM: f64 = 72.0 / 25.4;

impl Settings {
    pub fn paper_points(self) -> (f64, f64) {
        let (w, h) = match self.paper {
            Paper::A4 => (210. * MM, 297. * MM),
            Paper::A3 => (297. * MM, 420. * MM),
            Paper::Letter => (612., 792.),
            Paper::Photo => (288., 432.),
        };
        if self.landscape { (h, w) } else { (w, h) }
    }

    pub fn image_points(self, pixels: (u32, u32), dpi: f64, available: (f64, f64)) -> (f64, f64) {
        let (mut w, mut h) = (pixels.0 as f64, pixels.1 as f64);
        if self.turns % 2 == 1 {
            std::mem::swap(&mut w, &mut h);
        }
        if w == 0. || h == 0. || available.0 <= 0. || available.1 <= 0. {
            return (0., 0.);
        }
        let dpi = if dpi.is_finite() && dpi > 0. {
            dpi
        } else {
            72.
        };
        let factor = match self.mode {
            Mode::Fit => (available.0 / w).min(available.1 / h),
            Mode::Fill => (available.0 / w).max(available.1 / h),
            Mode::Actual => 72. / dpi,
            Mode::Custom => 72. / dpi * (self.scale.clamp(10, 400) as f64 / 100.),
        };
        (w * factor, h * factor)
    }
}

/// The same primary frame as the viewer, with square pixels.
pub fn dpi(file: &Path) -> f64 {
    let Ok(source) = codec::open(file) else {
        return 72.;
    };
    let index = image_source::still(&source, 0);
    // SAFETY: ImageIO property dictionaries are keyed by CFString. Validate
    // that the values for the resolution keys are numbers before reading.
    unsafe {
        let Some(props) = source.properties_at_index(index, None) else {
            return 72.;
        };
        let props: &CFDictionary<CFString, CFType> = props.cast_unchecked();
        [kCGImagePropertyDPIWidth, kCGImagePropertyDPIHeight]
            .into_iter()
            .filter_map(|key| props.get(key)?.downcast_ref::<CFNumber>()?.as_f64())
            .find(|&n| n.is_finite() && n > 0.)
            .unwrap_or(72.)
    }
}

fn grayscale(image: &CGImage, w: u32, h: u32) -> Result<CFRetained<CGImage>, String> {
    let space = CGColorSpace::new_device_gray().ok_or(tr(
        "无法创建灰度色彩空间",
        "Couldn’t create the grayscale color space.",
    ))?;
    // SAFETY: Core Graphics owns the memory and chooses the row stride.
    let canvas = unsafe {
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            w as usize,
            h as usize,
            8,
            0,
            Some(&space),
            CGImageAlphaInfo::None.0,
        )
    }
    .ok_or(tr(
        "无法创建灰度画布",
        "Couldn’t create the grayscale canvas.",
    ))?;
    let area = CGRect::new(CGPoint::new(0., 0.), CGSize::new(w.into(), h.into()));
    let ctx = Some(&*canvas);
    CGContext::set_gray_fill_color(ctx, 1., 1.);
    CGContext::fill_rect(ctx, area);
    CGContext::draw_image(ctx, area, Some(image));
    CGBitmapContextCreateImage(ctx)
        .ok_or_else(|| tr("无法生成灰度图", "Couldn’t convert the image to grayscale.").into())
}

struct Job {
    image: CFRetained<CGImage>,
    pixels: (u32, u32),
    dpi: f64,
    settings: Settings,
    done: Option<oneshot::Sender<i32>>,
}

// SAFETY: the only non-Send field is the immutable CGImage. It is created
// from ImageIO or an owned bitmap snapshot, with no borrowed pixel buffers.
unsafe impl Send for Job {}

impl Job {
    fn load(file: &Path, settings: Settings) -> Result<Self, String> {
        let (w, h) = codec::dimensions(file)?;
        let mut image = codec::extract(file, [0, 0, w, h])?;
        if settings.gray {
            image = grayscale(&image, w, h)?;
        }
        Ok(Self {
            image,
            pixels: (w, h),
            dpi: dpi(file),
            settings,
            done: None,
        })
    }

    fn sheet(&self) -> (CGSize, f64) {
        let (w, h) = self.settings.paper_points();
        (CGSize::new(w, h), self.settings.margin.min(40) as f64 * MM)
    }
}

unsafe extern "C" {
    fn kantu_print_sheet(job: *mut c_void, size: CGSize, inset: f64, title: *const c_char);
    fn kantu_print_pdf(job: *const c_void, size: CGSize, inset: f64, data: *mut CFMutableData);
}

// The page and printable rectangle are in bottom-left-origin points. Draw
// the oriented source once, at its full resolution, clipped to this page.
#[unsafe(no_mangle)]
unsafe extern "C" fn kantu_draw_page(job: *const c_void, context: *const CGContext, area: CGRect) {
    // SAFETY: native/print.m passes the live Job and a synchronous CGContext.
    let job = unsafe { &*job.cast::<Job>() };
    let ctx = unsafe { context.as_ref() };
    let (aw, ah) = (area.size.width, area.size.height);
    let (mut w, mut h) = job.settings.image_points(job.pixels, job.dpi, (aw, ah));
    let turns = job.settings.turns % 4;
    if turns % 2 == 1 {
        std::mem::swap(&mut w, &mut h);
    }
    CGContext::save_g_state(ctx);
    CGContext::clip_to_rect(ctx, area);
    CGContext::translate_ctm(ctx, area.origin.x + aw / 2., area.origin.y + ah / 2.);
    CGContext::rotate_ctm(ctx, -(turns as f64) * std::f64::consts::FRAC_PI_2);
    CGContext::set_interpolation_quality(ctx, CGInterpolationQuality::High);
    let rect = CGRect::new(CGPoint::new(-w / 2., -h / 2.), CGSize::new(w, h));
    CGContext::draw_image(ctx, rect, Some(&job.image));
    CGContext::restore_g_state(ctx);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn kantu_print_done(job: *mut c_void, status: i32) {
    // SAFETY: the native sheet clears its pointer before this one-shot callback.
    let job = unsafe { Box::from_raw(job.cast::<Job>()) };
    if let Some(done) = job.done {
        let _ = done.send(status);
    }
}

/// Present the system print sheet. No NSH engine or UI thread waits synchronously.
pub async fn show(file: &Path, settings: Settings) -> Result<bool, String> {
    let title = CString::new(file.file_stem().unwrap_or_default().as_encoded_bytes())
        .map_err(|_| tr("无法读取图片名称", "Couldn’t read the image name."))?;
    let path = file.to_owned();
    let mut job = blocking(move || Job::load(&path, settings))
        .await
        .map_err(|_| tr("准备打印失败", "Couldn’t prepare the image for printing."))??;
    let (send, receive) = oneshot::channel();
    job.done = Some(send);
    run_on_main_thread(move || {
        let (size, inset) = job.sheet();
        // SAFETY: the native view takes the job and copies the title.
        unsafe {
            kantu_print_sheet(
                Box::into_raw(Box::new(job)).cast(),
                size,
                inset,
                title.as_ptr(),
            )
        }
    })
    .await
    .map_err(|_| tr("无法打开打印窗口", "Couldn’t open the print dialog."))?;
    match receive.await {
        Ok(1) => Ok(true),
        Ok(0) => Ok(false),
        _ => Err(tr(
            "无法打开系统打印面板，请关闭其他对话框后再试",
            "Couldn’t open the print dialog. Close other dialogs and try again.",
        )
        .into()),
    }
}

/// File-only PDF export. Call on a worker as with image export.
pub fn pdf(file: &Path, dest: &Path, settings: Settings) -> Result<(), String> {
    let job = Job::load(file, settings)?;
    let (size, inset) = job.sheet();
    // SAFETY: the PDF context borrows the Job and fresh buffer only during
    // this call. Its consumer is closed before we borrow the resulting bytes.
    unsafe {
        let data = CFMutableData::new(None, 0).ok_or(tr(
            "无法分配 PDF 缓存",
            "Not enough memory to create the PDF.",
        ))?;
        kantu_print_pdf(
            (&raw const job).cast(),
            size,
            inset,
            CFRetained::as_ptr(&data).as_ptr(),
        );
        if data.is_empty() {
            return Err(tr("无法创建 PDF", "Couldn’t create the PDF.").into());
        }
        codec::save_copy(dest, data.as_bytes_unchecked())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPTIONS: Settings = Settings {
        turns: 0,
        gray: false,
        mode: Mode::Fit,
        scale: 150,
        landscape: false,
        paper: Paper::Letter,
        margin: 10,
    };

    #[test]
    fn physical_layout_uses_rotated_axes() {
        let mut s = OPTIONS;
        assert_eq!(s.paper_points(), (612., 792.));
        let size = |s: Settings| s.image_points((200, 100), 144., (300., 400.));
        assert_eq!(size(s), (300., 150.));
        s.turns = 1;
        assert_eq!(size(s), (200., 400.));
        s.mode = Mode::Fill;
        assert_eq!(size(s), (300., 600.));
        s.mode = Mode::Actual;
        assert_eq!(size(s), (50., 100.));
        assert_eq!(s.image_points((200, 100), 0., (300., 400.)), (100., 200.));
        s.mode = Mode::Custom;
        assert_eq!(size(s), (75., 150.));
        s.paper = Paper::Photo;
        s.landscape = true;
        assert_eq!(s.paper_points(), (432., 288.));
    }

    #[test]
    fn pdf_is_file_only_and_never_overwrites() {
        let temp = tempfile::tempdir().unwrap();
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/welcome.png");
        let out = temp.path().join("测试 #2.pdf");
        let s = Settings {
            gray: true,
            turns: 3,
            ..OPTIONS
        };
        pdf(&file, &out, s).unwrap();
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        assert!(pdf(&file, &out, OPTIONS).is_err());
        assert_eq!(std::fs::read(&out).unwrap(), bytes);
    }
}

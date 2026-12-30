//! Finder defaults are per UTI. Never associate a folder or the broad public.image
//! type, and leave the decision for each change to macOS and the user.
use crate::prefs::tr;
use nsh_core::element::run_on_main_thread;
use objc2_core_foundation::{CFRetained, CFString};
use std::{ffi::c_void, ptr::NonNull};
use tokio::sync::oneshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub label: &'static str,
    pub uti: &'static str,
}

pub const FORMATS: &[Format] = &[
    Format {
        label: "JPG / JPEG",
        uti: "public.jpeg",
    },
    Format {
        label: "PNG",
        uti: "public.png",
    },
    Format {
        label: "HEIC",
        uti: "public.heic",
    },
    Format {
        label: "HEIF",
        uti: "public.heif",
    },
    Format {
        label: "AVIF",
        uti: "public.avif",
    },
    Format {
        label: "WebP",
        uti: "org.webmproject.webp",
    },
    Format {
        label: "GIF",
        uti: "com.compuserve.gif",
    },
    Format {
        label: "TIF / TIFF",
        uti: "public.tiff",
    },
    Format {
        label: "BMP",
        uti: "com.microsoft.bmp",
    },
    Format {
        label: "ICO",
        uti: "com.microsoft.ico",
    },
    Format {
        label: "CR2",
        uti: "com.canon.cr2-raw-image",
    },
    Format {
        label: "DNG",
        uti: "com.adobe.raw-image",
    },
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handler {
    pub name: String,
    pub ours: bool,
    pub available: bool,
}

unsafe extern "C" {
    fn kantu_copy_handler(
        uti: *const CFString,
        ours: *mut bool,
        available: *mut bool,
    ) -> Option<NonNull<CFString>>;
    fn kantu_set_default(uti: *const CFString, reply: *mut c_void);
}

/// Synchronous, read-only lookup. Run this off the UI thread.
pub fn query() -> Vec<Handler> {
    FORMATS
        .iter()
        .map(|format| {
            let uti = CFString::from_str(format.uti);
            let (mut ours, mut available) = (false, false);
            // SAFETY: The native call borrows the arguments only synchronously
            // and transfers ownership of a retained CFString, if any.
            let name = unsafe {
                kantu_copy_handler(&*uti, &mut ours, &mut available)
                    .map(|value| CFRetained::from_raw(value).to_string())
            };
            Handler {
                name: name.unwrap_or_else(|| {
                    if available {
                        tr("未设置", "Not set").into()
                    } else {
                        tr("不可用", "Unavailable").into()
                    }
                }),
                ours,
                available,
            }
        })
        .collect()
}

type Reply = oneshot::Sender<Result<(), String>>;

#[unsafe(no_mangle)]
unsafe extern "C" fn kantu_default_done(reply: *mut c_void, error: *const CFString) {
    // SAFETY: The native completion consumes the boxed sender exactly once.
    // The optional error message lives until this callback returns.
    let sender = unsafe { Box::from_raw(reply.cast::<Reply>()) };
    let result = unsafe { error.as_ref() }.map_or(Ok(()), |message| Err(message.to_string()));
    let _ = sender.send(result);
}

/// A single explicit request. macOS may show a confirmation sheet before
/// calling back, so callers should await each type before starting the next.
pub async fn set_default(index: usize) -> Result<(), String> {
    let format = FORMATS
        .get(index)
        .ok_or(tr("不支持此图片格式", "Unsupported image format."))?;
    let (sender, receiver) = oneshot::channel::<Result<(), String>>();
    run_on_main_thread(move || {
        let uti = CFString::from_str(format.uti);
        // SAFETY: The native function resolves the UTI during the call. Its
        // completion owns the sender even when the UI drops the receiver.
        unsafe { kantu_set_default(&*uti, Box::into_raw(Box::new(sender)).cast()) }
    })
    .await
    .map_err(|_| {
        tr(
            "无法请求系统更改打开方式",
            "Couldn’t ask macOS to change the default app.",
        )
    })?;
    receiver
        .await
        .map_err(|_| tr("未收到系统的更改结果", "macOS didn’t confirm the change."))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_match_declared_image_types() {
        let section = include_str!("../assets/Info.plist")
            .split_once("<key>LSItemContentTypes</key>")
            .unwrap()
            .1
            .split_once("</array>")
            .unwrap()
            .0;
        let declared: Vec<_> = section
            .split("<string>")
            .skip(1)
            .map(|entry| entry.split_once("</string>").unwrap().0)
            .collect();
        assert_eq!(declared.len(), 12);
        assert!(FORMATS.iter().map(|item| item.uti).eq(declared));
    }

    #[test]
    fn reads_handlers_without_changing_them() {
        let handlers = query();
        assert_eq!(handlers.len(), FORMATS.len());
        assert!(handlers[0].available && handlers[1].available);
        for (format, handler) in FORMATS.iter().zip(handlers) {
            assert!(!handler.name.is_empty(), "{}", format.label);
            assert!(!handler.ours || handler.available);
        }
    }

    #[test]
    fn callback_owns_result_even_after_dialog_closes() {
        let (sender, mut receiver) = oneshot::channel::<Result<(), String>>();
        let message = CFString::from_str("已取消更改");
        // SAFETY: Simulate the single native callback without setting a default.
        unsafe {
            kantu_default_done(Box::into_raw(Box::new(sender)).cast(), &*message);
        }
        drop(message);
        assert_eq!(receiver.try_recv().unwrap(), Err("已取消更改".into()));
    }
}

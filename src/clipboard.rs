//! Keep the clipboard's image, file URL and plain text representations distinct.
use crate::{browse::Stamp, prefs::tr};
use nsh_core::element::{ClipboardWrite, blocking, run_on_main_thread, set_clipboard_text};
use objc2_core_foundation::CFURL;
use std::path::{Path, PathBuf};

unsafe extern "C" {
    fn kantu_pasteboard_count() -> i64;
    fn kantu_copy_image(url: *const CFURL, count: i64) -> bool;
    fn kantu_copy_file(url: *const CFURL) -> bool;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CopyKind {
    Image,
    Path,
    Name,
    File,
}

impl CopyKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Image => tr("复制图片", "Copy Image"),
            Self::Path => tr("复制路径", "Copy Path"),
            Self::Name => tr("复制文件名", "Copy Filename"),
            Self::File => tr("复制原文件", "Copy Original File"),
        }
    }

    pub fn confirmation(self) -> &'static str {
        match self {
            Self::Image => tr("图片已复制到剪贴板", "Image copied"),
            Self::Path => tr("已复制完整路径", "Full path copied"),
            Self::Name => tr("已复制文件名", "Filename copied"),
            Self::File => tr(
                "已复制原文件，可在访达中粘贴",
                "File copied. Paste it in Finder.",
            ),
        }
    }

    fn text(self, path: &Path) -> Option<&str> {
        match self {
            Self::Path => path.to_str(),
            Self::Name => path.file_name()?.to_str(),
            _ => None,
        }
    }

    pub async fn write(self, path: PathBuf, stamp: Option<Stamp>) -> Result<(), String> {
        let failure = tr(
            "无法写入剪贴板，请重试",
            "Couldn’t write to the clipboard. Try again.",
        );
        if let Some(text) = self.text(&path) {
            return match set_clipboard_text(text).await {
                ClipboardWrite::Written => Ok(()),
                _ => Err(failure.into()),
            };
        }
        match self {
            Self::Image => {
                // The clipboard may change while a large image is being prepared.
                // Never replace a newer copy with the result of an older request.
                let count = change_count().await.ok_or(failure)?;
                let ok = blocking(move || {
                    check_original(&path, stamp)?;
                    let url = CFURL::from_file_path(&path).ok_or(failure)?;
                    // SAFETY: the URL lives through the call. Only the final
                    // pasteboard write is dispatched back to the main thread.
                    Ok::<_, String>(unsafe { kantu_copy_image(&*url, count) })
                })
                .await
                .map_err(|_| failure)??;
                if !ok {
                    return Err(if change_count().await != Some(count) {
                        tr(
                            "剪贴板已更新，已取消复制图片",
                            "Image copy cancelled. The clipboard changed.",
                        )
                    } else {
                        tr(
                            "无法复制图片，请尝试复制原文件",
                            "Couldn’t copy the image. Try copying the original file.",
                        )
                    }
                    .into());
                }
            }
            Self::File => {
                let ok = run_on_main_thread(move || {
                    let Some(url) = CFURL::from_file_path(&path) else {
                        return false;
                    };
                    // SAFETY: AppKit borrows this URL synchronously.
                    unsafe { kantu_copy_file(&*url) }
                })
                .await
                .unwrap_or(false);
                if !ok {
                    return Err(failure.into());
                }
            }
            _ => {
                return Err(tr(
                    "文件名无法转换为文本",
                    "Cannot represent this filename as text.",
                )
                .into());
            }
        }
        Ok(())
    }
}

async fn change_count() -> Option<i64> {
    // SAFETY: the system pasteboard is queried on the main thread.
    run_on_main_thread(|| unsafe { kantu_pasteboard_count() })
        .await
        .ok()
        .filter(|n| *n >= 0)
}

fn check_original(path: &Path, stamp: Option<Stamp>) -> Result<(), String> {
    if Some(Stamp::read(path)?) == stamp {
        Ok(())
    } else {
        Err(tr(
            "原图已变化，请刷新后重试",
            "The file changed. Refresh and try again.",
        )
        .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_preserves_path_and_extension() {
        let path = Path::new("/Users/example/相册 A/海 边 #1%.JPG");
        assert_eq!(CopyKind::Path.text(path), path.to_str());
        assert_eq!(CopyKind::Name.text(path), Some("海 边 #1%.JPG"));
        assert_eq!(CopyKind::File.text(path), None);
        assert_eq!(CopyKind::Image.text(path), None);
    }

    #[test]
    fn reject_a_replaced_or_missing_image() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("1.jpg");
        std::fs::write(&path, b"abc").unwrap();
        let stamp = Some(Stamp::read(&path).unwrap());
        assert!(check_original(&path, stamp).is_ok());
        std::fs::write(&path, b"replaced").unwrap();
        assert!(check_original(&path, stamp).is_err());
        std::fs::remove_file(&path).unwrap();
        assert!(check_original(&path, stamp).is_err());
    }
}

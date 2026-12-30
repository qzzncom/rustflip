//! System Quick Look and a confirmed, single-file move to the Trash.
use crate::{album, browse::Stamp, prefs::english};
use nsh_core::element::{blocking, run_on_main_thread};
use objc2_core_foundation::CFURL;
use std::{
    ffi::c_void,
    fs::File,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::oneshot;

unsafe extern "C" {
    fn kantu_preview(url: *const CFURL, toggle: bool) -> bool;
    fn kantu_trash_sheet(url: *const CFURL, permission: bool, english: bool, reply: *mut c_void);
    fn kantu_move_to_trash(url: *const CFURL, target: *const c_void) -> i32;
}

static PREVIEW_OPEN: AtomicBool = AtomicBool::new(false);

#[unsafe(no_mangle)]
extern "C" fn kantu_preview_visible(visible: bool) {
    PREVIEW_OPEN.store(visible, Ordering::Release);
}

pub async fn quick_look(path: PathBuf) -> Result<(), String> {
    let opened = run_on_main_thread(move || {
        let Some(url) = CFURL::from_file_path(&path) else {
            return false;
        };
        // SAFETY: the call borrows the URL. Quick Look retains its preview item.
        unsafe { kantu_preview(&*url, true) }
    })
    .await
    .unwrap_or(false);
    if opened {
        Ok(())
    } else {
        Err(if english() {
            "Quick Look is unavailable."
        } else {
            "无法打开快速预览"
        }
        .into())
    }
}

/// The panel never steals keyboard focus. Normal navigation updates its item;
/// an empty selection closes it. NSH executes the task even if its result is dropped.
pub fn sync_preview(path: &Path) {
    if !PREVIEW_OPEN.load(Ordering::Acquire) {
        return;
    }
    let path = path.to_owned();
    drop(run_on_main_thread(move || {
        let url = (!path.as_os_str().is_empty())
            .then(|| CFURL::from_file_path(&path))
            .flatten();
        // SAFETY: a null URL requests closing. Updating never reopens a closed panel.
        unsafe {
            kantu_preview(
                url.as_deref().map_or(std::ptr::null(), std::ptr::from_ref),
                false,
            );
        }
    }));
}

pub fn close_preview() -> bool {
    if !PREVIEW_OPEN.load(Ordering::Acquire) {
        return false;
    }
    sync_preview(Path::new(""));
    true
}

// Keep the selected file open until the operation finishes, so the inode of
// a removed image cannot be recycled under a replacement while the sheet is up.
struct Target {
    path: PathBuf,
    expected: Stamp,
    pinned: File,
}

impl Target {
    fn open(path: PathBuf, expected: Stamp) -> Option<Self> {
        if !path.is_absolute()
            || !album::supported(&path)
            || !path.symlink_metadata().ok()?.is_file()
        {
            return None;
        }
        let pinned = File::open(&path).ok()?;
        let target = Self {
            path,
            expected,
            pinned,
        };
        target.matches().then_some(target)
    }

    fn matches(&self) -> bool {
        let (Ok(current), Ok(original)) = (self.path.symlink_metadata(), self.pinned.metadata())
        else {
            return false;
        };
        current.is_file()
            && original.is_file()
            && current.dev() == original.dev()
            && current.ino() == original.ino()
            && Stamp::read(&self.path).is_ok_and(|v| v == self.expected)
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn kantu_target_matches(target: *const c_void) -> bool {
    // SAFETY: called only inside the synchronous NSFileCoordinator accessor
    // while the worker owns the target. The callback never keeps a reference.
    unsafe { &*target.cast::<Target>() }.matches()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn kantu_trash_sheet_done(reply: *mut c_void, status: i32) {
    // SAFETY: exactly one completion releases the boxed sender, including
    // cancellation, failure to present and window closure.
    let sender = unsafe { Box::from_raw(reply.cast::<oneshot::Sender<i32>>()) };
    let _ = sender.send(status);
}

async fn ask(path: PathBuf, permission: bool, en: bool) -> Result<bool, String> {
    let (sender, receiver) = oneshot::channel::<i32>();
    let error = if en {
        "Could not open the confirmation dialog."
    } else {
        "无法打开确认窗口"
    };
    run_on_main_thread(move || {
        if let Some(url) = CFURL::from_file_path(&path) {
            // SAFETY: the native sheet retains the URL and takes ownership of
            // the sender. The receiver may safely be dropped before it closes.
            unsafe {
                kantu_trash_sheet(
                    &*url,
                    permission,
                    en,
                    Box::into_raw(Box::new(sender)).cast(),
                );
            }
        }
    })
    .await
    .map_err(|_| error)?;
    match receiver.await {
        Ok(1) => Ok(true),
        Ok(0) => Ok(false),
        Ok(-2) => Err(if en {
            "The selected file does not match the original."
        } else {
            "所选文件与原文件不符，操作已取消"
        }
        .into()),
        _ => Err(error.into()),
    }
}

pub async fn trash(path: PathBuf, expected: Stamp) -> Result<bool, String> {
    let en = english();
    let changed = if en {
        "The image has changed or is unavailable. Refresh the folder."
    } else {
        "图片已变化、不可用或为符号链接，请刷新文件夹"
    };
    let failure = if en {
        "Could not move this image to the Trash. Check permissions and disk support."
    } else {
        "无法移入废纸篓，请检查写入权限和磁盘是否支持废纸篓"
    };
    let target = Arc::new(
        blocking(move || Target::open(path, expected))
            .await
            .ok()
            .flatten()
            .ok_or(changed)?,
    );
    // First confirm the exact image. Only request a temporary panel grant if
    // the system denied that move, and retry at most once for the same target.
    for permission in [false, true] {
        if !ask(target.path.clone(), permission, en).await? {
            return Ok(false);
        }
        let item = target.clone();
        let status = blocking(move || {
            if !item.matches() {
                return -2;
            }
            let Some(url) = CFURL::from_file_path(&item.path) else {
                return -2;
            };
            // SAFETY: both arguments stay alive throughout the synchronous
            // call. The coordinated write checks identity again at the move.
            unsafe { kantu_move_to_trash(&*url, Arc::as_ptr(&item).cast()) }
        })
        .await
        .map_err(|_| failure)?;
        match status {
            1 => return Ok(true),
            0 => return Ok(false),
            -2 => return Err(changed.into()),
            -3 if !permission => continue,
            _ => return Err(failure.into()),
        }
    }
    Err(failure.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn replacement_during_confirmation_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("same name.jpg");
        fs::write(&file, b"fixture").unwrap();
        let stamp = Stamp::read(&file).unwrap();
        let item = Target::open(file.clone(), stamp).unwrap();
        assert!(item.matches());
        fs::rename(&file, temp.path().join("moved.jpg")).unwrap();
        fs::write(&file, b"fixture").unwrap();
        assert!(!item.matches());
        assert!(Target::open(file, stamp).is_none());
    }

    #[test]
    fn rejects_links_folders_changed_files_and_non_images() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("sample.png");
        fs::write(&file, b"fixture").unwrap();
        let stamp = Stamp::read(&file).unwrap();
        let item = Target::open(file.clone(), stamp).unwrap();
        let link = temp.path().join("link.png");
        symlink(&file, &link).unwrap();
        assert!(Target::open(link, stamp).is_none());
        let folder = temp.path().join("directory.jpg");
        fs::create_dir(&folder).unwrap();
        assert!(Target::open(folder, stamp).is_none());
        let other = temp.path().join("other.txt");
        fs::hard_link(&file, &other).unwrap();
        assert!(Target::open(other, stamp).is_none());
        fs::write(&file, b"changed file").unwrap();
        assert!(!item.matches());
    }
}

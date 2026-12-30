//! App Sandbox directory grants. Only an explicit folder selection may call
//! add(). Finder opening an individual image never registers its parent.
use crate::prefs::tr;
use nsh_platform_macos::{
    objc2::{rc::Retained, runtime::Bool},
    objc2_foundation::{
        NSData, NSMutableDictionary, NSString, NSURL, NSURLBookmarkCreationOptions as Create,
        NSURLBookmarkResolutionOptions as Resolve, NSUserDefaults, ns_string,
    },
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Mutex, Once},
};

type Bookmarks = BTreeMap<PathBuf, Retained<NSData>>;

// Keep the scoped URL itself, not just its path. Only successful starts own a
// Scope, so forgetting one directory can't stop an unrelated panel grant.
struct Scope(Retained<NSURL>);
static ACTIVE: Mutex<BTreeMap<PathBuf, Scope>> = Mutex::new(BTreeMap::new());

impl Drop for Scope {
    fn drop(&mut self) {
        // SAFETY: one stop for our one successful start, on the same URL.
        unsafe { self.0.stopAccessingSecurityScopedResource() }
    }
}

impl Scope {
    fn resolve(data: &NSData) -> Result<(PathBuf, Self, bool), String> {
        let mut stale = Bool::NO;
        // SAFETY: stale is writable for the duration of this synchronous call.
        let url = unsafe {
            NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
                data,
                Resolve::WithSecurityScope | Resolve::WithoutUI | Resolve::WithoutMounting,
                None,
                &mut stale,
            )
        }
        .map_err(|e| e.localizedDescription().to_string())?;
        let path = url
            .to_file_path()
            .filter(|p| url.isFileURL() && p.is_absolute())
            .ok_or(tr(
                "无法识别已授权文件夹的位置",
                "Couldn’t locate the authorized folder.",
            ))?;
        // SAFETY: this is the URL we just resolved with explicit security scope.
        if !unsafe { url.startAccessingSecurityScopedResource() } {
            return Err(tr(
                "授权已失效，请重新选择文件夹",
                "Access has expired. Select the folder again.",
            )
            .into());
        }
        let scope = Scope(url);
        if !path.is_dir() {
            return Err(tr(
                "授权的文件夹暂时不可用",
                "The authorized folder is temporarily unavailable.",
            )
            .into());
        }
        Ok((path, scope, stale.as_bool()))
    }
}

fn bookmark(url: &NSURL) -> Result<Retained<NSData>, String> {
    // Future sessions need only read access. The save panel authorizes each export.
    url.bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
        Create::WithSecurityScope | Create::SecurityScopeAllowOnlyReadAccess,
        None,
        None,
    )
    .map_err(|e| {
        if crate::prefs::english() {
            format!("Couldn’t save folder access. {}", e.localizedDescription())
        } else {
            format!("无法记住文件夹权限，{}", e.localizedDescription())
        }
    })
}

fn key() -> &'static NSString {
    #[cfg(test)]
    return ns_string!("TestFolderBookmarks.v1");
    #[cfg(not(test))]
    ns_string!("FolderBookmarks.v1")
}

fn saved() -> Bookmarks {
    let mut result = Bookmarks::new();
    if let Some(dict) = NSUserDefaults::standardUserDefaults().dictionaryForKey(key()) {
        for name in dict.keys() {
            if let Some(data) = dict
                .objectForKey(&name)
                .and_then(|v| v.downcast::<NSData>().ok())
            {
                result.insert(PathBuf::from(name.to_string()), data);
            }
        }
    }
    result
}

fn save(records: &Bookmarks) {
    let defaults = NSUserDefaults::standardUserDefaults();
    if records.is_empty() {
        defaults.removeObjectForKey(key());
        return;
    }
    let dict = NSMutableDictionary::<NSString, NSData>::new();
    for (path, data) in records {
        dict.insert(&*NSString::from_str(&path.to_string_lossy()), data);
    }
    // SAFETY: the dictionary uses property-list-compatible string keys and data values.
    unsafe { defaults.setObject_forKey(Some(&dict), key()) }
}

// Overlap bookmark resolution with AppKit startup. Only a failed
// directory read needs to wait for this batch. No UI code waits on it.
static STARTUP: Once = Once::new();

pub fn prewarm() {
    // If the system cannot start a thread, the viewer worker runs the
    // same initializer. Resolving a bookmark never mounts a volume.
    let _ = std::thread::Builder::new()
        .name("kantu-folders".into())
        .spawn(|| nsh_platform_macos::objc2::rc::autoreleasepool(|_| restore_initial()));
}

pub fn restore_initial() {
    STARTUP.call_once(|| {
        restore();
    });
}

/// Finder normally grants the document immediately. Try it first, and
/// on a sandbox denial, resolve just the matching directory if possible.
/// If a bookmark target moved, wait for the normal path repair instead.
pub fn read_with_access<T>(
    path: &Path,
    read: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    retry_if_denied(read, !STARTUP.is_completed(), || {
        let matching: Bookmarks = saved()
            .into_iter()
            .filter(|(dir, _)| path.starts_with(dir))
            .collect();
        if matching.is_empty() {
            restore_initial();
        } else {
            restore_records(matching);
        }
    })
}

fn retry_if_denied<T>(
    mut read: impl FnMut() -> std::io::Result<T>,
    restoring: bool,
    recover: impl FnOnce(),
) -> std::io::Result<T> {
    match read() {
        Err(e) if restoring && e.kind() == std::io::ErrorKind::PermissionDenied => {
            recover();
            read()
        }
        result => result,
    }
}

/// Restore once at startup. Retrying leaves live scopes alone and retains
/// unavailable bookmarks for the next time a removable volume is connected.
pub fn restore() -> Vec<PathBuf> {
    restore_records(saved());
    ACTIVE.lock().unwrap().keys().cloned().collect()
}

fn restore_records(records: Bookmarks) {
    for (old, data) in records {
        if is_active(&old) {
            continue;
        }
        // Resolving an offline path can be slow. Never hold the active
        // map lock while calling the filesystem or the bookmark resolver.
        let Ok((path, scope, stale)) = Scope::resolve(&data) else {
            continue;
        };
        let refresh =
            (stale || path != old).then(|| bookmark(&scope.0).unwrap_or_else(|_| data.clone()));
        let mut active = ACTIVE.lock().unwrap();
        let mut records = saved();
        if records.get(&old) != Some(&data) || active.contains_key(&old) {
            // Revoked, replaced or already opened while resolving.
            continue;
        }
        if let Some(fresh) = refresh {
            records.remove(&old);
            records.entry(path.clone()).or_insert(fresh);
            save(&records);
        }
        active.entry(path).or_insert(scope);
    }
}

/// Only call with the folder explicitly selected in NSOpenPanel.
pub fn add(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || !path.is_dir() {
        return Err(tr("请选择可以访问的文件夹", "Choose a folder you can access.").into());
    }
    let mut active = ACTIVE.lock().unwrap();
    let url =
        NSURL::from_directory_path(path).ok_or(tr("无法识别文件夹路径", "Invalid folder path."))?;
    let data = bookmark(&url)?;
    let mut records = saved();
    if active.contains_key(path) {
        records.insert(path.to_owned(), data);
    } else {
        let (resolved, scope, _) = Scope::resolve(&data)?;
        records.remove(path);
        records.insert(resolved.clone(), data);
        active.entry(resolved).or_insert(scope);
    }
    save(&records);
    Ok(())
}

/// Forget the persistent grant. A panel's separate access may last until exit.
pub fn remove(path: &Path) {
    let mut active = ACTIVE.lock().unwrap();
    let mut records = saved();
    records.remove(path);
    save(&records);
    active.remove(path);
}

/// Include disconnected volumes so the user can always revoke a saved grant.
pub fn paths() -> Vec<PathBuf> {
    saved().into_keys().collect()
}

pub fn is_active(path: &Path) -> bool {
    ACTIVE.lock().unwrap().contains_key(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_access_retries_only_a_denial_during_restoration() {
        use std::io::ErrorKind::{NotFound, PermissionDenied};
        let mut restored = false;
        let mut reads = 0;
        let result = retry_if_denied(
            || {
                reads += 1;
                if reads == 1 {
                    Err(PermissionDenied.into())
                } else {
                    Ok(42)
                }
            },
            true,
            || restored = true,
        );
        assert_eq!(result.unwrap(), 42);
        assert!(restored);
        assert_eq!(reads, 2);
        for (err, busy) in [(NotFound, true), (PermissionDenied, false)] {
            let result = retry_if_denied(
                || Err::<(), _>(err.into()),
                busy,
                || panic!("unexpected wait"),
            );
            assert_eq!(result.unwrap_err().kind(), err);
        }
        assert_eq!(
            retry_if_denied(|| Ok(7), true, || panic!("unexpected wait")).unwrap(),
            7
        );
    }

    #[test]
    fn reject_non_directories() {
        assert!(add(Path::new("relative")).is_err());
        assert!(add(&std::env::current_exe().unwrap()).is_err());
    }

    #[test]
    fn retain_offline_bookmarks_until_removed() {
        let path = PathBuf::from("/Volumes/离线测试盘/照片 #2");
        let records = Bookmarks::from([(path.clone(), NSData::with_bytes(b"unavailable"))]);
        save(&records);
        assert!(restore().is_empty());
        assert_eq!(saved(), records);
        assert_eq!(paths(), vec![path.clone()]);
        assert!(!is_active(&path));
        remove(&path);
        assert!(saved().is_empty());
        assert!(paths().is_empty());
    }
}

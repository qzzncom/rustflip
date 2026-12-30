//! Work is ordered and committed on the UI thread. Workers only receive an
//! immutable request, a shared pixel cache and a cooperative cancellation flag.
use crate::prefs::tr;
use crate::{album::Album, codec, fast, geometry::Pixels};
use nsh_core::{
    element::ImageSrc,
    image::{MemoryCache, budget, loader::MAX_BYTES},
};
use nsh_platform_apple::image_source;
use std::{
    collections::{HashMap, VecDeque},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const PREVIEW: u32 = 2048;

pub fn configure_memory() {
    // NSH and our previews share this budget. Active layers may temporarily
    // exceed it. The loader accounts for compressed file bytes separately.
    budget().set_limit(budget().limit().min(96 << 20));
    nsh_core::image::loader::loader().set_encoded_limit(8 << 20);
}

// Fit the oriented image to the physical viewport, rounding up a little so
// small layout changes do not immediately trigger a higher-resolution pass.
fn preview_side(size: Pixels, viewport: Pixels) -> u32 {
    let long = size.0.max(size.1);
    if viewport.0 == 0 || viewport.1 == 0 {
        return PREVIEW.min(long);
    }
    let ratio = (viewport.0 as f64 / size.0 as f64).min(viewport.1 as f64 / size.1 as f64);
    let side = (ratio * long as f64).ceil() as u32;
    side.clamp(1024, PREVIEW).next_multiple_of(128).min(long)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    device: u64,
    inode: u64,
    len: u64,
    modified: (i64, i64),
}

impl Stamp {
    pub(crate) fn read(path: &Path) -> Result<Self, String> {
        let meta = crate::grants::read_with_access(path, || path.metadata()).map_err(|_| {
            tr(
                "文件已移动或无法读取，请刷新目录",
                "The file moved or can’t be read. Refresh the folder.",
            )
        })?;
        if !meta.is_file() {
            return Err(tr("请选择图片文件", "Choose an image file.").into());
        }
        Ok(Self {
            device: meta.dev(),
            inode: meta.ino(),
            len: meta.len(),
            modified: (meta.mtime(), meta.mtime_nsec()),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Backend {
    Rust,
    ImageIo,
    // NSH handles animations, wide-gamut rendering and zooming large images.
    Native,
}

#[derive(Clone, PartialEq)]
pub struct Photo {
    stamp: Stamp,
    pub size: Pixels,
    pub src: ImageSrc,
    backend: Backend,
    pub side: u32,
    pub native_color: bool,
}

impl Photo {
    pub fn bytes(&self) -> u64 {
        self.stamp.len
    }
    pub fn can_refine(&self) -> bool {
        self.backend != Backend::Native
            && (self.native_color || self.side < self.size.0.max(self.size.1))
    }
    pub fn is_native(&self) -> bool {
        self.backend == Backend::Native
    }
    fn cost(&self) -> usize {
        // ImageIO can round the shorter dimension up by a pixel. Account
        // conservatively. Native URIs are already charged by the NSH loader.
        let overhead = 4096;
        if self.backend == Backend::Native {
            return overhead;
        }
        let long = self.size.0.max(self.size.1) as usize;
        let short = self.size.0.min(self.size.1) as usize;
        let side = self.side as usize;
        overhead + side * (short * side).div_ceil(long) * 4
    }
}

// NSH's thumbnails and native (including animated) layers use path keys.
// Remember the version last sent to the renderer, even if the decoded
// preview has since been evicted or the window was just closed.
#[derive(Default)]
pub struct DisplayVersions(HashMap<PathBuf, Stamp>);

impl DisplayVersions {
    pub fn replaced(&mut self, path: PathBuf, photo: &Photo) -> bool {
        self.0
            .insert(path, photo.stamp)
            .is_some_and(|s| s != photo.stamp)
    }

    pub fn clear(&mut self) {
        nsh_core::image::loader::loader().clear();
        nsh_core::image::budget().clear();
        self.0 = HashMap::new();
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Key {
    path: PathBuf,
    detail: bool,
}

type Cache = MemoryCache<Key, Photo>;

#[derive(Clone)]
pub struct Job {
    key: Key,
    expected: Option<Stamp>,
    stop: Arc<AtomicBool>,
    cache: Cache,
    pub viewport: Pixels,
}

impl Job {
    fn cancelled(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
    fn check(&self) -> Result<(), String> {
        if self.cancelled() {
            Err(String::new())
        } else {
            Ok(())
        }
    }
    pub fn load(&self) -> Result<Photo, String> {
        self.check()?;
        let path = &self.key.path;
        let stamp = Stamp::read(path)?;
        if self.expected.is_some_and(|s| stamp != s) {
            return Err(tr(
                "原文件已更新，请按 ⌘R 刷新后再查看。",
                "The file changed. Press ⌘R to refresh.",
            )
            .into());
        }
        if !self.key.detail
            && let Some((photo, _lease)) = self.cache.get(&self.key)
            && photo.stamp == stamp
        {
            return Ok(photo);
        }
        self.check()?;
        let source = codec::open(path)?;
        let size = image_source::source_size(&source);
        if size.0.min(size.1) == 0 {
            return Err(tr(
                "图片已损坏或系统不支持此格式",
                "The image is damaged or its format is unsupported.",
            )
            .into());
        }
        let longest = size.0.max(size.1);
        let normal = stamp.len <= MAX_BYTES;
        let detail = self.key.detail;
        let target = match (detail, normal) {
            (false, _) => preview_side(size, self.viewport),
            (true, false) => 4096,
            (true, true) => longest,
        };
        let side = longest.min(target);
        let animation = normal && image_source::is_animation(&source);
        let native_color = normal && codec::needs_native_color(&source);
        self.check()?;
        let native = || {
            (
                ImageSrc::from(path.to_string_lossy().to_string()),
                Backend::Native,
            )
        };
        // A native layer decodes to its actual on-screen pixel size and
        // upgrades as needed, including at 1:1. Don't expand the whole file
        // into a second Rust bitmap when a preview is only slightly too small.
        let (src, backend) = if animation || (detail && normal) {
            native()
        } else if normal
            && !native_color
            && let Some(src) = fast::decode(path, size, side, &|| self.cancelled())
        {
            (src, Backend::Rust)
        } else {
            self.check()?;
            // Keep image data on disk for files exceeding NSH's byte limit.
            // Ordinary static files get real predecoded pixels even on fallback.
            match codec::preview_from_source(&source, side) {
                Ok(src) => (src, Backend::ImageIo),
                Err(_) if normal => native(),
                Err(e) => return Err(e),
            }
        };
        self.check()?;
        if Stamp::read(path)? != stamp {
            return Err(tr(
                "图片在读取时已更新，请刷新目录",
                "The image changed while loading. Refresh the folder.",
            )
            .into());
        }
        Ok(Photo {
            stamp,
            size,
            src,
            backend,
            side,
            native_color,
        })
    }
}

pub struct Pipeline {
    cache: Cache,
    current: Option<PathBuf>,
    displayed: Option<Stamp>,
    waiting: VecDeque<Key>,
    active: Vec<Job>,
    nearby: Vec<Key>,
}

impl Default for Pipeline {
    fn default() -> Self {
        Self {
            cache: MemoryCache::new(budget()),
            current: None,
            displayed: None,
            waiting: VecDeque::new(),
            active: Vec::new(),
            nearby: Vec::new(),
        }
    }
}

impl Pipeline {
    pub fn displayed_stamp(&self) -> Option<Stamp> {
        self.displayed
    }

    pub fn evict(&self, path: &Path) {
        self.cache.remove(&Key {
            path: path.to_owned(),
            detail: false,
        });
    }

    pub fn reset(&mut self) {
        for job in &self.active {
            job.stop.store(true, Ordering::Relaxed);
        }
        self.current = None;
        self.displayed = None;
        self.waiting.clear();
        self.nearby.clear();
        self.cache.clear();
    }

    // A fresh Finder request, including the same path, must pass the
    // worker's file stamp check. Keep decoded neighbours and in-flight work.
    pub fn revalidate(&mut self) {
        self.current = None;
        self.displayed = None;
    }

    // The first directory listing can complete after the Finder-opened file.
    // In that case only plan the new neighbours, keeping the current pixels.
    pub fn focus(&mut self, album: &Album, direction: isize) -> bool {
        let current = album.current().map(Path::to_owned);
        let changed = current != self.current;
        self.current = current;
        if changed {
            self.displayed = None;
        }
        let d = if direction < 0 { -1 } else { 1 };
        let wanted: Vec<_> = [0, d, -d, 2 * d]
            .into_iter()
            .take(if direction == 0 { 3 } else { 4 })
            .filter_map(|offset| album.index.checked_add_signed(offset))
            .filter_map(|i| album.files.get(i))
            .map(|path| Key {
                path: path.clone(),
                detail: false,
            })
            .collect();
        // Keep a moving window, not a history of every photo in the folder.
        for old in &self.nearby {
            if !wanted.contains(old) {
                self.cache.remove(old);
            }
        }
        self.nearby.clone_from(&wanted);
        for job in &self.active {
            if !wanted.contains(&job.key) && (!job.key.detail || changed) {
                job.stop.store(true, Ordering::Relaxed);
            }
        }
        // The current request may still be queued behind cancelled workers
        // when directory enumeration finishes. Do not discard it on refresh.
        self.waiting
            .retain(|k| !changed && Some(&k.path) == self.current.as_ref());
        for (i, key) in wanted.into_iter().enumerate() {
            // Always validate a cache hit on a foreground change, off the UI
            // thread. Neighbours already cached will be validated on selection.
            let skip = if i == 0 {
                !changed
            } else {
                self.cache.contains(&key)
            };
            if skip
                || self
                    .active
                    .iter()
                    .any(|job| job.key == key && !job.cancelled())
            {
                continue;
            }
            self.waiting.push_back(key);
        }
        changed
    }

    pub fn refine(&mut self) {
        if let Some(path) = self.current.clone()
            && self.displayed.is_some()
        {
            let key = Key { path, detail: true };
            if !self.waiting.contains(&key)
                && !self.active.iter().any(|j| j.key == key && !j.cancelled())
            {
                self.waiting.push_front(key);
            }
        }
    }

    pub fn cancel_detail(&mut self) {
        self.waiting.retain(|key| !key.detail);
        for job in &self.active {
            if job.key.detail {
                job.stop.store(true, Ordering::Relaxed);
            }
        }
    }

    pub fn trim_native(&self) {
        // Native path images outlive their views in the platform LRU.
        // Protect the hot previews just through this one pressure-relief
        // pass. A real memory warning can still evict them at any time.
        let _held: Vec<_> = self
            .nearby
            .iter()
            .filter_map(|key| self.cache.get(key))
            .collect();
        budget().clear();
    }

    pub fn next(&mut self, allow_neighbors: bool) -> Option<Job> {
        let key = self.waiting.front()?;
        // Two regular slots. A third is reserved for the current picture if
        // a quick jump overtakes two in-flight decodes. Never spawn per keypress.
        let visible = Some(&key.path) == self.current.as_ref();
        if !visible && !allow_neighbors {
            return None;
        }
        if self.active.len() >= 2 + usize::from(visible) {
            return None;
        }
        let job = Job {
            expected: if key.detail { self.displayed } else { None },
            key: self.waiting.pop_front()?,
            stop: Arc::new(AtomicBool::new(false)),
            cache: self.cache.clone(),
            viewport: (0, 0),
        };
        self.active.push(job.clone());
        Some(job)
    }

    /// Only a current ticket may publish pixels, including after A → B → A
    /// or a refresh while an older worker is still inside a decoder.
    pub fn finish(
        &mut self,
        job: &Job,
        result: Result<Photo, String>,
    ) -> Option<(bool, Result<Photo, String>)> {
        self.active.retain(|a| !Arc::ptr_eq(&a.stop, &job.stop));
        if job.cancelled() {
            return None;
        }
        let visible = Some(&job.key.path) == self.current.as_ref();
        // A detail layer owns its pixels for exactly as long as needed.
        if !job.key.detail
            && let Ok(photo) = &result
        {
            if visible {
                self.displayed = Some(photo.stamp);
            }
            if let Some((existing, _)) = self.cache.get(&job.key)
                && existing.stamp == photo.stamp
            {
                return visible.then_some((false, result));
            }
            self.cache
                .insert(job.key.clone(), photo.clone(), photo.cost());
        }
        visible.then_some((job.key.detail, result))
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        self.reset();
    }
}

#[cfg(test)]
mod tests;

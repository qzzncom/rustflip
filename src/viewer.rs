mod layers;
use crate::{
    album::{self, Album},
    browse::{DisplayVersions, Photo, Pipeline},
    clipboard::CopyKind,
    codec::{self, Format},
    file_actions,
    geometry::*,
    grants,
    prefs::{Preferences, tr},
};
use layers::{Layers, Ticket};
use nsh_core::{
    element::{
        ImageSrc, Owner, Stored, batch, blocking, desktop::current_window, pick_paths,
        pick_save_path, pixel_ratio, reveal_path, set_timeout, spawn, stored,
    },
    file_dialog::{FileFilter, OpenDialog, SaveDialog},
    prelude::*,
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    None,
    Edit,
    Folders,
    Associations,
    Print,
    Info,
    Settings,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    File,
    Folder,
    Grant,
}

#[derive(Default)]
struct Library {
    pipeline: Pipeline,
    direction: isize,
    preview: Option<Photo>,
    detail_peak: Option<u32>,
    revision: u64,
    trim_native: bool,
    scheduled: bool,
    pending_step: isize,
    album: Album,
    scan_id: u64,
    frame_id: u64,
    note_id: u64,
    copying_image: bool,
    slide_timer: Option<nsh_core::element::Spawned<()>>,
    swipe: Option<(Instant, f32, bool)>,
}

#[derive(Clone, Copy)]
pub struct Viewer {
    owner: Owner,
    data: Stored<Library>,
    versions: Stored<DisplayVersions>,
    pub prefs: Preferences,
    pub playing: Signal<bool>,
    trash_busy: Signal<bool>,
    pub wide: Signal<bool>,
    pub folders: Signal<Vec<PathBuf>>,
    pub startup: Signal<bool>,
    pub file: Signal<PathBuf>,
    pub layers: Signal<Layers<Photo>>,
    pub slow_load: Signal<bool>,
    shown_file: Signal<PathBuf>,
    switching: Signal<bool>,
    pub dir: Signal<PathBuf>,
    pub position: Signal<(usize, usize)>,
    pub pending: Signal<bool>,
    pub restricted: Signal<bool>,
    pub photo_error: Signal<String>,
    pub note: Signal<String>,
    pub strip: Signal<bool>,
    pub panel: Signal<Panel>,
    pub size: Signal<Pixels>,
    pub bytes: Signal<u64>,
    pub workspace: Signal<XY>,
    pub camera: Signal<Camera>,
    pub crop: Signal<Crop>,
    pub cropping: Signal<bool>,
    pub width: Signal<String>,
    pub height: Signal<String>,
    pub linked: Signal<bool>,
    pub format: Signal<Format>,
    pub quality: Signal<u8>,
    pub saving: Signal<bool>,
}

pub fn filename(p: &Path) -> String {
    p.file_name()
        .unwrap_or(p.as_os_str())
        .to_string_lossy()
        .into_owned()
}

impl Viewer {
    pub fn new(versions: Stored<DisplayVersions>) -> Self {
        Self {
            owner: Owner::current(),
            data: stored(Library::default()),
            versions,
            prefs: Preferences::new(),
            playing: signal(false),
            trash_busy: signal(false),
            wide: signal(true),
            folders: signal(vec![]),
            startup: signal(true),
            file: signal(PathBuf::new()),
            layers: signal(Layers::default()),
            slow_load: signal(false),
            shown_file: signal(PathBuf::new()),
            switching: signal(false),
            dir: signal(PathBuf::new()),
            position: signal((0, 0)),
            pending: signal(false),
            restricted: signal(false),
            photo_error: signal(String::new()),
            note: signal(String::new()),
            strip: signal(true),
            panel: signal(Panel::None),
            size: signal((0, 0)),
            bytes: signal(0),
            workspace: signal((0., 0.)),
            camera: signal(Camera::default()),
            crop: signal([0; 4]),
            cropping: signal(false),
            width: signal(String::new()),
            height: signal(String::new()),
            linked: signal(true),
            format: signal(Format::Png),
            quality: signal(92),
            saving: signal(false),
        }
    }
    // Async operations must outlive the initiating thumbnail or dialog button.
    pub fn task(self, f: impl Future<Output = ()> + 'static) {
        self.owner.run(|| {
            spawn(f);
        });
    }
    pub fn start(self) {
        let dock = current_window();
        nsh_core::element::desktop::on_reopen(move || dock.focus());
        self.task(async move {
            let paths = blocking(|| {
                grants::restore_initial();
                grants::paths()
            })
            .await
            .unwrap_or_default();
            self.folders.set(paths);
        });
        // Avoid building the welcome illustration, help text and controls
        // just to remove them when a launch document arrives.
        self.task(async move {
            nsh_core::element::next_frame().await;
            self.startup.set(false);
        });
    }
    pub fn notice(self, text: impl Into<String>) {
        self.notice_for(text, Duration::from_secs(5));
    }
    fn notice_for(self, text: impl Into<String>, duration: Duration) {
        let id = self.data.with(|l| {
            l.note_id += 1;
            l.note_id
        });
        self.note.set(text.into());
        self.owner.run(|| {
            set_timeout(duration, move || {
                if self.data.with(|l| l.note_id) == id {
                    self.note.set(String::new())
                }
            });
        });
    }
    pub fn pick(self, what: Pick) {
        self.pause();
        file_actions::close_preview();
        self.task(async move {
            let mut dialog = match what {
                Pick::File => OpenDialog::files()
                    .filter(FileFilter::new(tr("图片", "Images"), album::EXTENSIONS.iter().copied())),
                Pick::Folder => OpenDialog::folders()
                    .title(tr("打开并记住此文件夹，方便下次直接看图。", "Choose a folder to open and remember."))
                    .button_label(tr("打开文件夹", "Open Folder")),
                Pick::Grant => OpenDialog::folders()
                    .multiple(true)
                    .title(tr("选择图片所在文件夹或上级目录。看图会记住读取权限，包含子文件夹。", "Choose the image folder or a parent folder. Kantu remembers read access to its subfolders."))
                    .button_label(tr("允许访问", "Allow Access")),
            };
            let dir = self.dir.get_untracked();
            if !dir.as_os_str().is_empty() {
                dialog = dialog.directory(dir)
            }
            let paths = match pick_paths(dialog).await {
                Ok(Some(p)) if !p.is_empty() => p,
                Err(e) => {
                    self.notice(e);
                    return;
                }
                _ => return,
            };
            let first = paths[0].clone();
            if what != Pick::File {
                let (folders, err) = blocking(move || {
                    let mut err = None;
                    for path in paths {
                        if let Err(e) = grants::add(&path) {
                            err = Some(e)
                        }
                    }
                    (grants::paths(), err)
                })
                .await
                .unwrap_or_else(|_| (grants::paths(), Some(tr("保存授权失败", "Couldn’t save folder access.").into())));
                self.folders.set(folders);
                if let Some(e) = err {
                    self.notice(e)
                }
            }
            if what == Pick::Grant {
                if self.restricted.get_untracked() {
                    self.reload()
                } else {
                    self.cropping.set(false);
                    self.panel.set(Panel::Folders);
                }
            } else {
                self.open(first)
            }
        });
    }
    pub fn open_grant(self, p: PathBuf) {
        self.task(async move {
            let dir = p.clone();
            let ok = blocking(move || {
                if !crate::grants::is_active(&dir) {
                    crate::grants::restore();
                }
                crate::grants::is_active(&dir) && dir.is_dir()
            })
            .await
            .unwrap_or(false);
            if ok {
                self.open(p)
            } else {
                self.notice(tr(
                    "文件夹不可用，请连接磁盘或重新授权。",
                    "Folder unavailable. Reconnect the drive or grant access again.",
                ))
            }
        })
    }
    pub fn forget(self, p: &Path) {
        grants::remove(p);
        self.folders.set(grants::paths());
        self.notice(tr(
            "已移除授权。系统临时访问权限可能保留到退出。",
            "Access removed. Temporary access may last until you quit Kantu.",
        ));
    }
    pub fn reload(self) {
        self.pause();
        file_actions::close_preview();
        let path = self.file.get_untracked();
        let dir = self.dir.get_untracked();
        if !dir.as_os_str().is_empty() {
            // Release the visible thumbnail and picture leases before
            // invalidating path-keyed NSH entries, including animated files.
            let id = self.data.with(|l| {
                l.pipeline.reset();
                l.scan_id += 1;
                l.frame_id += 1;
                l.preview = None;
                l.detail_peak = None;
                l.scan_id
            });
            self.pending.set(true);
            self.panel.set(Panel::None);
            self.cropping.set(false);
            self.clear_picture();
            self.owner.run(|| {
                set_timeout(Duration::from_millis(35), move || {
                    if self.data.with(|l| l.scan_id) == id {
                        self.versions.with(DisplayVersions::clear);
                        self.scan(dir, (!path.as_os_str().is_empty()).then_some(path));
                    }
                });
            });
        }
    }
    pub fn open(self, path: PathBuf) {
        if path.is_dir() {
            self.scan(path, None)
        } else if album::supported(&path)
            && let Some(dir) = path.parent()
        {
            self.scan(dir.to_owned(), Some(path))
        } else {
            self.notice(tr(
                "请选择支持的图片或文件夹",
                "Choose a supported image or a folder.",
            ))
        }
    }
    fn scan(self, dir: PathBuf, selected: Option<PathBuf>) {
        self.pause();
        file_actions::close_preview();
        let same_folder = dir == self.dir.get_untracked();
        let can_reuse =
            same_folder && !self.pending.get_untracked() && !self.restricted.get_untracked();
        let (id, reused) = self.data.with(|l| {
            let old = l.album.index;
            let reused = can_reuse && selected.as_ref().is_some_and(|p| l.album.locate(p));
            if reused {
                l.pipeline.revalidate();
                l.direction = if l.album.index < old { -1 } else { 1 };
            } else {
                l.pipeline.reset();
                l.direction = 1;
                l.album = Album {
                    files: selected.iter().cloned().collect(),
                    index: 0,
                };
            }
            l.pending_step = 0;
            l.scan_id += 1;
            (l.scan_id, reused)
        });
        self.panel.set(Panel::None);
        self.cropping.set(false);
        self.pending.set(!reused);
        self.restricted.set(false);
        if !same_folder {
            self.clear_picture();
        }
        self.dir.set(dir.clone());
        self.display();
        if reused {
            // Collapse bursts of Finder opens into one background refresh.
            // Keep navigation and the filmstrip live while reading the folder.
            self.owner.run(|| {
                set_timeout(Duration::from_millis(160), move || {
                    if id == self.data.with(|l| l.scan_id) {
                        self.enumerate(id, dir, selected, true);
                    }
                });
            });
        } else {
            self.enumerate(id, dir, selected, false);
        }
    }

    fn enumerate(self, id: u64, dir: PathBuf, selected: Option<PathBuf>, reused: bool) {
        self.task(async move {
            let result = blocking(move || {
                grants::read_with_access(&dir, || album::scan(&dir, selected.as_deref()))
            })
            .await;
            if id != self.data.with(|l| l.scan_id) {
                return;
            }
            self.pending.set(false);
            match result {
                Ok(Ok(a)) => {
                    let changed = self.data.with(|l| {
                        let mut a = a;
                        if reused {
                            if a.files == l.album.files {
                                return false;
                            }
                            // The user may already have moved on since the
                            // re-scan began. Preserve that newer selection.
                            if let Some(path) = l.album.current() {
                                a.locate(path);
                            }
                        } else {
                            a.step(l.pending_step);
                            l.direction = l.pending_step.signum();
                        }
                        l.album = a;
                        true
                    });
                    if changed {
                        self.display();
                    }
                }
                Ok(Err(e)) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    if reused {
                        self.data.with(|l| {
                            l.album.files =
                                l.album.current().map(Path::to_owned).into_iter().collect();
                            l.album.index = 0;
                        });
                        self.display();
                    }
                    self.restricted.set(true);
                }
                _ => self.notice(tr(
                    "无法读取这个文件夹，请检查位置和访问权限",
                    "Couldn’t open this folder. Check its location and permissions.",
                )),
            }
        });
    }
    pub fn navigate(self, delta: isize) {
        if self.trash_busy.get_untracked() {
            return;
        }
        if matches!(self.panel.get_untracked(), Panel::Edit | Panel::Print) {
            return;
        }
        if self.pending.get_untracked() {
            self.data
                .with(|l| l.pending_step = l.pending_step.saturating_add(delta));
            return;
        }
        if self.data.with(|l| {
            l.direction = delta.signum();
            l.album.step(delta)
        }) {
            self.display()
        } else if self.restricted.get_untracked() {
            self.pick(Pick::Grant)
        }
    }
    pub fn select(self, index: usize) {
        if self.trash_busy.get_untracked() || self.pending.get_untracked() {
            return;
        }
        if !matches!(self.panel.get_untracked(), Panel::Edit | Panel::Print)
            && self.data.with(|l| {
                l.direction = if index < l.album.index { -1 } else { 1 };
                l.album.select(index)
            })
        {
            self.display()
        }
    }
    pub fn quick_look(self) {
        if self.position.get_untracked().1 == 0
            || self.trash_busy.get_untracked()
            || self.panel.get_untracked() == Panel::Print
        {
            return;
        }
        self.pause();
        let path = self.file.get_untracked();
        self.task(async move {
            if let Err(e) = file_actions::quick_look(path.clone()).await {
                self.notice(e);
            } else if self.file.get_untracked() != path {
                file_actions::sync_preview(&self.file.get_untracked());
            }
        });
    }
    /// A popup can outlive a Finder open event. Check its frame again at selection.
    pub fn browse_frame(self) -> Option<u64> {
        (self.loaded()
            && !self.trash_busy.get_untracked()
            && !matches!(self.panel.get_untracked(), Panel::Edit | Panel::Print))
        .then(|| self.data.with(|l| l.frame_id))
    }

    pub fn copy(self, kind: CopyKind) {
        if self.browse_frame().is_none() {
            return;
        }
        let image = kind == CopyKind::Image;
        if image
            && self
                .data
                .with(|l| std::mem::replace(&mut l.copying_image, true))
        {
            self.notice(tr("正在复制图片…", "Copying image…"));
            return;
        }
        let path = self.shown_file.get_untracked();
        let stamp = self.data.with(|l| l.pipeline.displayed_stamp());
        self.task(async move {
            let result = kind.write(path, stamp).await;
            if image {
                self.data.with(|l| l.copying_image = false);
            }
            match result {
                Ok(()) => self.notice_for(kind.confirmation(), Duration::from_millis(1500)),
                Err(message) => self.notice(message),
            }
        });
    }

    pub fn can_trash(self) -> bool {
        self.position.get().1 > 0
            && !matches!(self.panel.get(), Panel::Edit | Panel::Print)
            && !self.trash_busy.get()
            && !self.pending.get()
            && !self.switching.get()
            && !self.saving.get()
    }
    pub fn trash(self) {
        if !self.can_trash() {
            return;
        }
        self.pause();
        self.trash_busy.set(true);
        let path = self.file.get_untracked();
        let (scan, stamp) = self
            .data
            .with(|l| (l.scan_id, l.pipeline.displayed_stamp()));
        self.task(async move {
            let result = self.confirm_trash(scan, path.clone(), stamp).await;
            self.trash_busy.set(false);
            match result {
                Ok(true) => {
                    let removed = self.data.with(|l| {
                        if scan != l.scan_id || !l.album.remove(&path) {
                            return false;
                        }
                        // A background listing may still contain the trashed file.
                        l.scan_id += 1;
                        l.pipeline.evict(&path);
                        l.direction = 1;
                        true
                    });
                    if removed {
                        self.display();
                        if self.position.get_untracked().1 == 0 {
                            self.close_panel();
                            self.restricted.set(false);
                        }
                    }
                    self.notice(tr("已移入废纸篓", "Moved to Trash"));
                }
                Ok(false) => {}
                Err(e) => self.notice(e),
            }
        });
    }
    async fn confirm_trash(
        self,
        scan: u64,
        path: PathBuf,
        stamp: Option<crate::browse::Stamp>,
    ) -> Result<bool, String> {
        let expected = match stamp {
            Some(s) => s,
            None => {
                // A corrupt image may have no decoded frame. Pin the file
                // before asking, just as for a successfully decoded image.
                let p = path.clone();
                blocking(move || crate::browse::Stamp::read(&p))
                    .await
                    .map_err(|_| tr("无法读取文件", "Could not read this file."))??
            }
        };
        if self.data.with(|l| l.scan_id) != scan || self.file.get_untracked() != path {
            return Ok(false);
        }
        file_actions::trash(path, expected).await
    }
    fn cancel_slide(self) {
        if let Some(timer) = self.data.with(|l| l.slide_timer.take()) {
            timer.cancel();
        }
    }
    pub fn pause(self) {
        if self.playing.get_untracked() {
            self.cancel_slide();
            self.playing.set(false);
        }
    }
    pub fn toggle_strip(self) {
        let hidden = self.playing.get_untracked() || !self.strip.get_untracked();
        self.pause();
        self.strip.set(hidden);
    }
    pub fn toggle_play(self) {
        if self.playing.get_untracked() {
            self.pause();
            return;
        }
        if self.pending.get_untracked()
            || self.trash_busy.get_untracked()
            || matches!(self.panel.get_untracked(), Panel::Edit | Panel::Print)
        {
            return;
        }
        let (index, n) = self.position.get_untracked();
        if n < 2 {
            self.notice(tr(
                "请打开含有多张图片的文件夹",
                "Open a folder with at least two images.",
            ));
            return;
        }
        file_actions::close_preview();
        self.close_panel();
        self.fit();
        self.playing.set(true);
        if index + 1 == n && !self.prefs.repeat.get_untracked() {
            self.select(0);
        } else {
            self.arm_slide();
        }
    }
    // Start the clock after decoding each frame, including manual navigation.
    // Never accumulate timers or skip a slow image on a network volume.
    fn arm_slide(self) {
        if !self.playing.get_untracked() || self.switching.get_untracked() {
            return;
        }
        self.cancel_slide();
        let delay = Duration::from_secs(self.prefs.interval.get_untracked());
        let timer = self.owner.run(|| {
            set_timeout(delay, move || {
                self.data.with(|l| l.slide_timer = None);
                if !self.playing.get_untracked() {
                    return;
                }
                let next = self
                    .data
                    .with(|l| l.album.next_slide(self.prefs.repeat.get_untracked()));
                if let Some(index) = next {
                    self.select(index);
                } else {
                    self.pause();
                }
            })
        });
        self.data.with(|l| l.slide_timer = Some(timer));
    }
    pub fn thumbnails(self, count: usize) -> Vec<(usize, PathBuf)> {
        self.position.get();
        self.file.get();
        if self.size.get().0 == 0 && self.photo_error.get().is_empty() {
            // Keep the filmstrip layout but leave the native decode queue
            // to the first image. Normal navigation never unmounts the strip.
            return Vec::new();
        }
        self.data.with(|l| {
            l.album
                .neighbors(count)
                .map(|i| (i, l.album.files[i].clone()))
                .collect()
        })
    }
    fn display(self) {
        let (path, index, n, changed) = self.data.with(|l| {
            let a = &l.album;
            let changed = l.pipeline.focus(a, l.direction);
            (
                a.current().unwrap_or(Path::new("")).to_owned(),
                a.index,
                a.files.len(),
                changed,
            )
        });
        self.position.set((index, n));
        if changed || n == 0 {
            let id = self.data.with(|l| {
                l.frame_id += 1;
                l.preview = None;
                l.detail_peak = None;
                l.scheduled = false;
                l.frame_id
            });
            if self.file.get_untracked() != path
                && matches!(self.panel.get_untracked(), Panel::Edit | Panel::Print)
            {
                self.close_panel();
            }
            self.cancel_slide();
            file_actions::sync_preview(&path);
            self.file.set(path);
            self.photo_error.set(String::new());
            self.switching.set(n > 0);
            self.slow_load.set(false);
            if n == 0 {
                self.clear_picture();
            } else {
                // Never time out the last good frame. A slow disk can take
                // seconds, so indicate progress without clearing the canvas.
                self.layers.update(Layers::cancel);
                self.owner.run(|| {
                    set_timeout(Duration::from_millis(250), move || {
                        if self.switching.get_untracked() && self.data.with(|l| l.frame_id) == id {
                            self.slow_load.set(true);
                        }
                    });
                });
            }
        }
        self.drive();
    }

    fn clear_picture(self) {
        self.layers.set(Layers::default());
        self.shown_file.set(PathBuf::new());
        self.slow_load.set(false);
        self.size.set((0, 0));
        self.bytes.set(0);
    }

    // The cursor can move ahead of decoding. Keep the title, EXIF and
    // dimensions aligned with what the user actually sees.
    pub fn displayed_path(self) -> PathBuf {
        if self.has_picture() {
            self.shown_file.get()
        } else {
            self.file.get()
        }
    }

    #[cfg(test)]
    pub(crate) fn show_fixture(self, path: PathBuf) {
        self.file.set(path.clone());
        self.shown_file.set(path);
        self.size.set((1600, 900));
        self.workspace.set((800., 600.));
        self.position.set((0, 1));
    }

    pub fn current_image(self) -> ImageSrc {
        self.layers
            .with(|l| l.current().map_or_else(|| "".into(), |p| p.src.clone()))
    }

    fn drive(self) {
        let first = self.switching.get_untracked() && !self.has_picture_untracked();
        while let Some(mut job) = self.data.with(|l| l.pipeline.next(!first)) {
            let (w, h) = self.workspace.get_untracked();
            let ratio = pixel_ratio();
            job.viewport = ((w * ratio).ceil() as u32, (h * ratio).ceil() as u32);
            self.task(async move {
                let work = job.clone();
                let result = blocking(move || work.load()).await.unwrap_or_else(|_| {
                    Err(tr("无法解码图片", "Couldn’t decode the image.").into())
                });
                let update = self.data.with(|l| l.pipeline.finish(&job, result));
                match update {
                    Some((detail, Ok(photo))) => {
                        // Remove path-keyed native layers before reusing a
                        // filename that now points at different image data.
                        if self
                            .versions
                            .with(|v| v.replaced(self.file.get_untracked(), &photo))
                        {
                            self.reload();
                            return;
                        }
                        self.stage(photo, detail);
                    }
                    Some((false, Err(message))) => self.failed(message),
                    Some((true, Err(message))) => self.notice(message),
                    None => {}
                }
                self.drive();
            });
        }
    }

    fn stage(self, photo: Photo, detail: bool) {
        let id = self.data.with(|l| {
            l.revision += 1;
            Ticket {
                frame: l.frame_id,
                detail,
                revision: l.revision,
            }
        });
        self.layers.update(|layers| layers.stage(id, photo));
    }

    fn failed(self, message: String) {
        self.clear_picture();
        self.switching.set(false);
        self.photo_error.set(message);
        self.arm_slide();
    }

    // Only the actual native load event can promote a layer. The keyed
    // image keeps its own underlying CALayer, including its decoded pixels.
    pub fn image_ready(self, id: Ticket, ok: bool) {
        let mut layers = self.layers.get_untracked();
        let retiring_native = layers.current().is_some_and(Photo::is_native);
        if self.data.with(|l| l.frame_id) != id.frame || !layers.finish(id, ok) {
            return;
        }
        batch(|| {
            if !ok {
                if id.detail {
                    self.layers.set(layers);
                    self.notice(tr(
                        "无法加载高清图，已保留预览。",
                        "Couldn’t load the full image. Showing the preview.",
                    ));
                } else {
                    self.failed(
                        tr(
                            "无法显示这张图片，请检查文件内容和权限",
                            "Couldn’t display this image. Check the file and its permissions.",
                        )
                        .into(),
                    );
                    self.drive();
                }
                return;
            }
            if !id.detail {
                let photo = layers.current().expect("ready layer");
                self.data.with(|l| {
                    // Keep the small original preview while zoomed, even
                    // if a large native layer evicts it from the shared LRU.
                    l.preview = photo.can_refine().then(|| photo.clone());
                });
                self.camera.set(Camera::default());
                self.bytes.set(photo.bytes());
                self.size.set(photo.size);
                self.shown_file.set(self.file.get_untracked());
                self.switching.set(false);
                self.slow_load.set(false);
            } else if layers
                .current()
                .is_some_and(|photo| photo.native_color && photo.is_native())
            {
                // The native layer preserves the embedded color space. Never
                // fall back to sRGB when zooming out of a wide-gamut photo.
                self.data.with(|l| l.preview = None);
            }
            self.layers.set(layers);
            let trim = self.data.with(|l| {
                l.trim_native |= retiring_native;
                l.trim_native
            });
            if trim {
                // Wait for the old layer to unmount and navigation to settle.
                // Do not purge between individual key repeats.
                self.owner.run(|| {
                    set_timeout(Duration::from_millis(280), move || {
                        self.data.with(|l| {
                            if l.revision == id.revision && l.frame_id == id.frame && l.trim_native
                            {
                                l.pipeline.trim_native();
                                l.trim_native = false;
                            }
                        });
                    });
                });
            }
            self.task(async move {
                // Cross a display commit before unmounting the old layer.
                nsh_core::element::next_frame().await;
                nsh_core::element::next_frame().await;
                self.layers.update(|layers| layers.release_previous(id));
            });
            if !id.detail {
                self.refine();
                self.arm_slide();
                self.drive();
            }
        });
    }

    fn requested_side(self) -> u32 {
        let size = self.size.get_untracked();
        let frame = self.camera.get_untracked().frame(
            size,
            self.workspace.get_untracked(),
            self.cropping.get_untracked(),
        );
        ((frame.w.max(frame.h) * pixel_ratio()).ceil() as u32).min(size.0.max(size.1))
    }

    // Coalesce wheel events. NSH upgrades a native layer when it grows, but
    // needs a new layer to decode at a smaller size when it shrinks.
    fn refine(self) {
        let pixels = self.requested_side();
        let Some(id) = self.data.with(|l| {
            if let Some(peak) = &mut l.detail_peak {
                *peak = (*peak).max(pixels);
            } else if l.preview.is_none() {
                return None;
            }
            if l.scheduled {
                return None;
            }
            l.scheduled = true;
            Some(l.frame_id)
        }) else {
            return;
        };
        self.owner.run(|| {
            set_timeout(Duration::from_millis(105), move || {
                let pixels = self.requested_side();
                let restore = self.data.with(|l| {
                    if id != l.frame_id {
                        return None;
                    }
                    l.scheduled = false;
                    let needs_detail = l
                        .preview
                        .as_ref()
                        .is_none_or(|p| p.native_color || pixels > p.side);
                    match (l.detail_peak, needs_detail) {
                        (None, true) => {
                            l.detail_peak = Some(pixels);
                            l.pipeline.refine();
                        }
                        (Some(_), false) => {
                            l.detail_peak = None;
                            l.pipeline.cancel_detail();
                            return l.preview.clone();
                        }
                        (Some(peak), true)
                            if pixels > 0 && pixels.saturating_add(pixels / 2) < peak =>
                        {
                            let layers = self.layers.get_untracked();
                            if let Some(current) = layers.current().filter(|p| p.is_native()) {
                                l.detail_peak = Some(pixels);
                                return Some(current.clone());
                            }
                        }
                        _ => {}
                    }
                    None
                });
                if let Some(photo) = restore {
                    // Reuse the swap protocol without resetting the camera,
                    // selection, slideshow clock or metadata.
                    self.layers.update(Layers::cancel);
                    if photo.is_native() || self.current_image() != photo.src {
                        self.stage(photo, true);
                    }
                }
                self.drive();
            });
        });
    }

    pub fn layout(self, size: XY) {
        if self.workspace.get_untracked() != size {
            self.workspace.set(size);
            self.refine();
        }
    }

    fn has_picture_untracked(self) -> bool {
        self.size.get_untracked().0 != 0 && self.photo_error.get_untracked().is_empty()
    }
    pub fn has_picture(self) -> bool {
        self.size.get().0 != 0 && self.photo_error.get().is_empty()
    }
    pub fn loaded(self) -> bool {
        !self.switching.get() && self.has_picture()
    }
    pub fn info(self) -> String {
        let (w, h) = self.size.get();
        if w == 0 {
            return String::new();
        }
        let b = self.bytes.get() as f64;
        let length = if b >= 1_048_576. {
            format!("{:.1} MB", b / 1_048_576.)
        } else {
            format!("{:.0} KB", b / 1024.)
        };
        format!("{w} × {h}   ·   {length}")
    }
    pub fn frame(self) -> Frame {
        self.camera
            .get()
            .frame(self.size.get(), self.workspace.get(), self.cropping.get())
    }
    pub fn scale(self) -> f32 {
        self.frame().w / self.size.get().0.max(1) as f32
    }
    pub fn fit(self) {
        self.camera.set(Camera::default());
        self.refine();
    }
    pub fn zoom(self, factor: f32, point: Option<XY>) {
        if !self.loaded() || self.cropping.get_untracked() {
            return;
        }
        self.pause();
        let view = self.workspace.get_untracked();
        let focus = point.unwrap_or((view.0 / 2., view.1 / 2.));
        let scale = if factor == 0. {
            1. / pixel_ratio()
        } else {
            self.scale() * factor
        };
        self.camera.set(Camera::zoom(
            self.frame(),
            self.size.get(),
            view,
            scale,
            focus,
        ));
        self.refine();
    }
    pub fn swipe(self, dx: f32) {
        let now = Instant::now();
        let step = self.data.with(|l| {
            let entry = l.swipe.get_or_insert((now, 0., false));
            if now.duration_since(entry.0) > Duration::from_millis(180) {
                *entry = (now, 0., false)
            }
            entry.0 = now;
            entry.1 += dx;
            if entry.2 || entry.1.abs() < 42. {
                return 0;
            }
            entry.2 = true;
            if entry.1 > 0. { 1 } else { -1 }
        });
        if step != 0 {
            self.navigate(step)
        }
    }
    pub fn begin_tool(self, panel: Panel) {
        self.pause();
        file_actions::close_preview();
        self.data.with(|l| l.pending_step = 0);
        self.panel.set(panel);
    }
    pub fn edit(self, cropping: bool) {
        if !self.loaded() || self.saving.get_untracked() {
            return;
        }
        if self.panel.get_untracked() != Panel::Edit {
            self.begin_tool(Panel::Edit);
            self.set_crop(centered(self.size.get_untracked(), (0, 0)));
            let file = self.file.get_untracked();
            self.format.set(
                match file
                    .extension()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase()
                    .as_str()
                {
                    "jpg" | "jpeg" | "jpe" => Format::Jpeg,
                    "heic" | "heif" => Format::Heic,
                    "tif" | "tiff" => Format::Tiff,
                    _ => Format::Png,
                },
            );
        }
        self.fit();
        self.cropping.set(
            cropping || self.crop.get_untracked() != centered(self.size.get_untracked(), (0, 0)),
        );
    }
    pub fn close_panel(self) {
        self.panel.set(Panel::None);
        self.cropping.set(false);
    }
    pub fn toggle_folders(self) {
        self.toggle_panel(Panel::Folders)
    }
    pub fn toggle_panel(self, panel: Panel) {
        if self.panel.get_untracked() == Panel::Print || self.saving.get_untracked() {
            return;
        }
        if panel == Panel::Info && self.position.get_untracked().1 == 0 {
            return;
        }
        if self.panel.get_untracked() == panel {
            self.close_panel()
        } else {
            self.cropping.set(false);
            self.begin_tool(panel)
        }
    }
    pub fn set_crop(self, crop: Crop) {
        self.crop.set(crop);
        self.percent(100)
    }
    pub fn percent(self, p: u32) {
        let [_, _, w, h] = self.crop.get_untracked();
        self.width.set(proportional(w, 100, p).to_string());
        self.height.set(proportional(h, 100, p).to_string());
    }
    pub fn set_dimension(self, horizontal: bool, value: &str) {
        let [_, _, w, h] = self.crop.get_untracked();
        let (input, other, a, b) = if horizontal {
            (self.width, self.height, w, h)
        } else {
            (self.height, self.width, h, w)
        };
        input.set(value.to_string());
        if self.linked.get_untracked()
            && let Ok(n @ 1..=65535) = value.parse::<u32>()
        {
            other.set(proportional(n, a, b).to_string());
        }
    }
    pub fn destination_size(self) -> Option<Pixels> {
        let w = self.width.get().parse::<u32>().ok()?;
        let h = self.height.get().parse::<u32>().ok()?;
        (w > 0 && h > 0 && w <= 65535 && h <= 65535 && w as u64 * h as u64 <= 120_000_000)
            .then_some((w, h))
    }
    pub fn reveal(self) {
        if self.position.get_untracked().1 != 0 {
            let _request = reveal_path(self.file.get_untracked());
        }
    }
    pub fn save(self) {
        if self.saving.get_untracked() || !self.loaded() {
            return;
        }
        if self.panel.get_untracked() != Panel::Edit {
            self.edit(false);
            return;
        }
        let Some(size) = self.destination_size() else {
            self.notice(tr("请输入有效的导出尺寸", "Enter a valid export size."));
            return;
        };
        let (source, format, crop, quality) = (
            self.file.get_untracked(),
            self.format.get_untracked(),
            self.crop.get_untracked(),
            self.quality.get_untracked(),
        );
        let frame = self.data.with(|l| l.frame_id);
        let stem = source.file_stem().unwrap_or_default().to_string_lossy();
        let ext = format.ext();
        let panel = SaveDialog::new()
            .title(tr(
                "另存副本，请使用新文件名",
                "Save a Copy Under a New Name",
            ))
            .button_label(tr("导出", "Export"))
            .directory(self.dir.get_untracked())
            .file_name(if crate::prefs::english() {
                format!("{stem}-copy.{ext}")
            } else {
                format!("{stem}-副本.{ext}")
            })
            .filter(FileFilter::new(ext, [ext]));
        self.saving.set(true);
        self.task(async move {
            match pick_save_path(panel).await {
                Ok(Some(dest))
                    if dest
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case(ext)) =>
                {
                    let name = filename(&dest);
                    let result = blocking(move || {
                        codec::export(&source, &dest, crop, size, format, quality)
                    })
                    .await;
                    match result {
                        Ok(Ok(())) => {
                            if self.data.with(|l| l.frame_id) == frame {
                                self.close_panel();
                                self.reload();
                            }
                            self.notice(if crate::prefs::english() {
                                format!("Exported  {name}")
                            } else {
                                format!("已导出  {name}")
                            });
                        }
                        Ok(Err(e)) => self.notice(e),
                        Err(_) => self.notice(tr("导出失败，请重试", "Export failed. Try again.")),
                    }
                }
                Ok(Some(_)) => self.notice(if crate::prefs::english() {
                    format!("Use the .{ext} extension.")
                } else {
                    format!("请将文件扩展名设为 .{ext}")
                }),
                Err(e) => self.notice(e),
                _ => {}
            }
            self.saving.set(false);
        });
    }
}

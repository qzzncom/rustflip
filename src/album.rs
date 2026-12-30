//! One folder in Finder name order. Scanning never decodes image data.
use nsh_platform_macos::{objc2::rc::autoreleasepool, objc2_foundation::NSString};
use std::{
    cmp::Ordering,
    fs, io,
    ops::Range,
    os::macos::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub const EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "jpe", "png", "heic", "heif", "avif", "gif", "tiff", "tif", "bmp", "webp",
    "ico", "cr2", "dng",
];

pub fn supported(p: &Path) -> bool {
    p.extension()
        .is_some_and(|ext| EXTENSIONS.iter().any(|s| ext.eq_ignore_ascii_case(s)))
}

#[derive(Default, Debug)]
pub struct Album {
    pub files: Vec<PathBuf>,
    pub index: usize,
}

/// `selected` may be a full path or just the filename. Propagate directory
/// errors so the caller can offer to grant access to a Finder-opened file's
/// siblings. Individual entries can disappear during enumeration.
pub fn scan(dir: &Path, selected: Option<&Path>) -> io::Result<Album> {
    const UF_HIDDEN: u32 = 0x8000;
    let selected = selected.map(|p| {
        if p.parent() == Some(Path::new("")) {
            dir.join(p)
        } else {
            p.to_owned()
        }
    });
    // Case and Unicode normalization can differ between an incoming file
    // URL and the name read from disk. Prefer an exact path over an alias.
    let id = |m: &fs::Metadata| (m.st_dev(), m.st_ino());
    let selected_id = selected
        .as_ref()
        .and_then(|p| p.metadata().ok())
        .as_ref()
        .map(id);
    let mut resolved = None;
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)?.flatten() {
        let name = entry.file_name();
        if !supported(Path::new(&name)) {
            continue;
        }
        let path = entry.path();
        let direct = selected.as_ref() == Some(&path);
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() && !(direct && meta.is_symlink() && path.is_file()) {
            continue;
        }
        let hidden = name.as_encoded_bytes().starts_with(b".") || meta.st_flags() & UF_HIDDEN != 0;
        if hidden && !direct {
            continue;
        }
        if direct || (resolved.is_none() && selected_id == Some(id(&meta))) {
            resolved = Some(path.clone());
        }
        // Convert once per filename, never inside the sort comparator.
        entries.push((NSString::from_str(&name.to_string_lossy()), path));
    }
    autoreleasepool(|_| {
        entries.sort_unstable_by(|(a, pa), (b, pb)| {
            Ordering::from(a.localizedStandardCompare(b)).then_with(|| pa.cmp(pb))
        });
    });
    let files: Vec<_> = entries.into_iter().map(|(_, path)| path).collect();
    let index = resolved
        .and_then(|p| files.iter().position(|f| *f == p))
        .unwrap_or(0);
    Ok(Album { files, index })
}

impl Album {
    pub fn locate(&mut self, path: &Path) -> bool {
        let Some(index) = self.files.iter().position(|p| p == path) else {
            return false;
        };
        self.index = index;
        true
    }

    pub fn current(&self) -> Option<&Path> {
        self.files.get(self.index).map(PathBuf::as_path)
    }

    pub fn select(&mut self, index: usize) -> bool {
        if index >= self.files.len() || index == self.index {
            return false;
        }
        self.index = index;
        true
    }

    pub fn next_slide(&self, repeat: bool) -> Option<usize> {
        if self.files.len() < 2 {
            return None;
        }
        if self.index + 1 < self.files.len() {
            Some(self.index + 1)
        } else {
            repeat.then_some(0)
        }
    }

    /// Keep the selected photo when removing a different one. Otherwise
    /// show its successor or, at the end of the folder, its predecessor.
    pub fn remove(&mut self, path: &Path) -> bool {
        let Some(pos) = self.files.iter().position(|p| p == path) else {
            return false;
        };
        self.files.remove(pos);
        if pos < self.index || self.index >= self.files.len() {
            self.index = self.index.saturating_sub(1);
        }
        true
    }

    pub fn step(&mut self, delta: isize) -> bool {
        self.select(
            self.index
                .saturating_add_signed(delta)
                .min(self.files.len().saturating_sub(1)),
        )
    }

    /// Shift the visible range at either edge to keep the filmstrip filled.
    pub fn neighbors(&self, count: usize) -> Range<usize> {
        let count = count.min(self.files.len());
        let start = self
            .index
            .saturating_sub(count / 2)
            .min(self.files.len() - count);
        start..start + count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slide_edges_and_removal_preserve_selection() {
        let mut album = Album {
            files: ["A", "B", "C", "D"].map(PathBuf::from).to_vec(),
            index: 1,
        };
        assert_eq!(album.next_slide(false), Some(2));
        assert!(!album.remove(Path::new("Z")));
        assert!(album.remove(Path::new("A")));
        assert_eq!(album.current(), Some(Path::new("B")));
        assert!(album.remove(Path::new("B")));
        assert_eq!(album.current(), Some(Path::new("C")));
        assert!(album.step(1));
        assert_eq!(album.next_slide(false), None);
        assert_eq!(album.next_slide(true), Some(0));
        assert!(album.remove(Path::new("D")));
        assert_eq!(album.current(), Some(Path::new("C")));
        assert_eq!(album.next_slide(true), None);
        assert!(album.remove(Path::new("C")));
        assert_eq!(album.current(), None);
        assert_eq!(album.index, 0);
        assert_eq!(album.next_slide(true), None);
    }

    #[test]
    fn sorts_like_finder_and_selects_named_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for name in [
            "照片10.tif",
            "照片1.HEIC",
            "照片2.JPG",
            "notes.txt",
            ".hidden.png",
        ] {
            fs::write(dir.join(name), []).unwrap();
        }
        fs::create_dir(dir.join("nested.png")).unwrap();
        fs::write(dir.join("nested.png/other.gif"), []).unwrap();
        let target = dir.join("照片2.JPG");
        let album = scan(dir, Some(&target)).unwrap();
        assert_eq!(album.index, 1);
        assert_eq!(album.current(), Some(target.as_path()));
        assert_eq!(
            album.files,
            ["照片1.HEIC", "照片2.JPG", "照片10.tif"].map(|n| dir.join(n))
        );

        let album = scan(dir, Some(Path::new(".hidden.png"))).unwrap();
        assert_eq!(album.files.len(), 4);
        assert_eq!(album.current(), Some(dir.join(".hidden.png").as_path()));
        assert_eq!(
            scan(dir, Some(Path::new("notes.txt"))).unwrap().files.len(),
            3
        );
    }

    #[test]
    fn hidden_hard_links_and_directory_symlinks_stay_out() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let original = dir.join("actual.jpg");
        fs::write(&original, []).unwrap();
        fs::hard_link(&original, dir.join(".hidden.jpg")).unwrap();
        std::os::unix::fs::symlink(dir, dir.join("loop.png")).unwrap();
        let alias = dir.join("alias.jpg");
        std::os::unix::fs::symlink(&original, &alias).unwrap();
        assert_eq!(scan(dir, Some(&original)).unwrap().files, [original]);
        let album = scan(dir, Some(&alias)).unwrap();
        assert_eq!(album.files.len(), 2);
        assert_eq!(album.current(), Some(alias.as_path()));
    }

    #[test]
    fn case_and_numbers_in_multiple_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let names = [
            "Frame2-1.JPEG",
            "frame2-9.png",
            "FRAME2-11.webp",
            "frame10-1.CR2",
        ];
        for name in names.iter().rev() {
            fs::write(tmp.path().join(name), []).unwrap();
        }
        let album = scan(tmp.path(), None).unwrap();
        assert_eq!(album.files, names.map(|name| tmp.path().join(name)));
        assert!(!supported(Path::new("no-extension")));
        assert!(!supported(Path::new("photo.jpg.bak")));
    }

    #[test]
    fn missing_and_empty_folders_are_distinct() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(scan(&tmp.path().join("missing"), None).is_err());
        let mut album = scan(tmp.path(), None).unwrap();
        assert_eq!(album.current(), None);
        assert!(!album.select(0));
        assert!(!album.step(1));
        assert!(!album.step(-1));
        assert_eq!(album.neighbors(9), 0..0);
    }

    #[test]
    fn repeated_keys_stop_at_edges_and_keep_selection_in_view() {
        let mut album = Album {
            files: (0..10).map(|i| PathBuf::from(format!("{i}.jpg"))).collect(),
            index: 0,
        };
        assert_eq!(album.neighbors(5), 0..5);
        assert!(!album.step(-1));
        assert!(album.step(1));
        assert!(album.select(5));
        assert!(!album.select(5));
        assert!(!album.select(10));
        assert_eq!(album.neighbors(5), 3..8);
        assert_eq!(album.neighbors(4), 3..7);
        assert_eq!(album.neighbors(0), 5..5);
        assert_eq!(album.neighbors(usize::MAX), 0..10);
        assert!(album.step(isize::MAX));
        assert_eq!(album.index, 9);
        assert_eq!(album.neighbors(5), 5..10);
        for _ in 0..100 {
            assert!(!album.step(1));
        }
        assert!(album.step(isize::MIN));
        assert_eq!(album.index, 0);
    }
}

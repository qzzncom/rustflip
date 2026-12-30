use super::*;
use nsh_core::image::{Budget, rgba_png};
use std::fs;

fn album(index: usize) -> Album {
    Album {
        files: (0..20).map(|i| PathBuf::from(format!("{i}.png"))).collect(),
        index,
    }
}

fn sample(path: &Path, w: u32) {
    fs::write(
        path,
        rgba_png(w, 4, &[25, 50, 75, 255].repeat(w as usize * 4)),
    )
    .unwrap();
}

#[test]
fn prioritizes_direction_and_reuses_an_inflight_neighbour() {
    let mut p = Pipeline::default();
    let a = album(7);
    p.focus(&a, -1);
    assert_eq!(
        p.waiting.iter().map(|k| k.path.clone()).collect::<Vec<_>>(),
        [7, 6, 8, 5].map(|i| a.files[i].clone())
    );
    let old = p.next(true).unwrap();
    let next = p.next(true).unwrap();
    assert!(p.next(true).is_none());
    p.focus(&album(6), -1);
    assert!(!next.cancelled());
    assert!(p.waiting.iter().all(|key| *key != next.key));
    assert!(p.finish(&old, Err("old error".into())).is_none());
    assert!(matches!(
        p.finish(&next, Err("current error".into())),
        Some((false, Err(_)))
    ));
    p.focus(&album(0), -1);
    assert_eq!(p.waiting.len(), 2);
    p.focus(&album(19), 1);
    assert_eq!(p.waiting.len(), 2);
}

#[test]
fn reset_while_all_slots_busy_preserves_the_finder_request() {
    let mut p = Pipeline::default();
    p.focus(&album(1), 1);
    let left = p.next(true).unwrap();
    let right = p.next(true).unwrap();
    p.focus(&album(10), 1);
    let jump = p.next(true).unwrap();
    assert!(left.cancelled() && right.cancelled());
    assert!(p.next(true).is_none());
    p.reset();
    assert!(jump.cancelled());
    let a = album(1);
    p.focus(
        &Album {
            files: vec![a.files[1].clone()],
            index: 0,
        },
        1,
    );
    assert!(p.next(true).is_none());
    assert!(!p.focus(&a, 1));
    assert!(p.finish(&left, Err("stale".into())).is_none());
    let current = p.next(true).unwrap();
    assert_eq!(current.key, left.key);
    assert!(!current.cancelled());
    assert!(p.finish(&jump, Err("stale".into())).is_none());
}

#[test]
fn predecoded_neighbour_reuses_pixels_and_reload_rejects_late_results() {
    let tmp = tempfile::tempdir().unwrap();
    let mut a = album(1);
    a.files[2] = tmp.path().join("小图.png");
    sample(&a.files[2], 60);
    let mut p = Pipeline::default();
    p.focus(&a, 1);
    let _foreground = p.next(true).unwrap();
    let preload = p.next(true).unwrap();
    let photo = preload.load().unwrap();
    assert_eq!(photo.backend, Backend::Rust);
    assert!(p.finish(&preload, Ok(photo.clone())).is_none());
    assert!(a.step(1));
    p.focus(&a, 1);
    let hit = p.next(true).unwrap();
    let cached = hit.load().unwrap();
    assert_eq!(cached.src, photo.src);
    p.reset();
    assert!(p.finish(&hit, Ok(cached)).is_none());
    assert!(p.cache.is_empty());
}

#[test]
fn refinement_is_bound_to_the_version_of_the_preview() {
    let tmp = tempfile::tempdir().unwrap();
    let mut a = album(1);
    a.files[1] = tmp.path().join("large.png");
    sample(&a.files[1], 4096);
    let mut p = Pipeline::default();
    p.focus(&a, 1);
    let j = p.next(true).unwrap();
    let preview = j.load().unwrap();
    assert_eq!(preview.size, (4096, 4));
    assert_eq!(preview.side, PREVIEW);
    assert!(preview.can_refine());
    p.finish(&j, Ok(preview));
    p.refine();
    let full = p.next(true).unwrap();
    let photo = full.load().unwrap();
    assert_eq!(photo.side, 4096);
    assert!(!photo.can_refine());
    assert_eq!(photo.backend, Backend::Native);
    p.finish(&full, Ok(photo));
    assert!(!p.cache.contains(&full.key));
    p.refine();
    let j = p.next(true).unwrap();
    let new = tmp.path().join("replacement.png");
    sample(&new, 50);
    fs::rename(new, &a.files[1]).unwrap();
    assert!(j.load().is_err());
    p.finish(&j, Err("replaced".into()));
    p.focus(&album(8), 1);
    p.focus(&a, -1);
    let j = p.next(true).unwrap();
    let new = j.load().unwrap();
    assert_eq!(new.size, (50, 4));
    p.finish(&j, Ok(new));
    assert!(!p.cache.contains(&full.key));
}

#[test]
fn fallback_preserves_animation_and_recovers_after_broken_file() {
    let tmp = tempfile::tempdir().unwrap();
    let files: Vec<_> = ["broken.jpg", "movie.gif", "misnamed.jpg"]
        .map(|s| tmp.path().join(s))
        .into();
    fs::write(&files[0], b"bad").unwrap();
    let mut gif = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff".to_vec();
    for i in [0x44, 0x4c] {
        gif.extend_from_slice(b"\x21\xf9\x04\0\x08\0\0\0\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02");
        gif.extend_from_slice(&[i, 1, 0]);
    }
    gif.push(0x3b);
    fs::write(&files[1], gif).unwrap();
    sample(&files[2], 32);
    let mut p = Pipeline::default();
    p.focus(&Album { files, index: 0 }, 1);
    for expected in [None, Some(Backend::Native), Some(Backend::ImageIo)] {
        let job = p.next(true).unwrap();
        let result = job.load();
        assert_eq!(result.as_ref().ok().map(|s| s.backend), expected);
        p.finish(&job, result);
    }
}

#[test]
fn evicts_unleased_images_under_memory_pressure() {
    let tmp = tempfile::tempdir().unwrap();
    let mut a = album(1);
    for (i, file) in a.files.iter_mut().take(4).enumerate() {
        *file = tmp.path().join(format!("{i}.png"));
        sample(file, 64);
    }
    let limit = 11000;
    let budget = Budget::new(limit);
    let mut p = Pipeline::default();
    p.cache = MemoryCache::new(&budget);
    p.focus(&a, 1);
    let first = p.waiting[0].clone();
    while let Some(job) = p.next(true) {
        let photo = job.load().unwrap();
        p.finish(&job, Ok(photo));
        assert!(budget.used() <= limit);
    }
    assert!(!p.cache.contains(&first));
    assert_eq!(p.cache.len(), 2);
    p.reset();
    assert_eq!(budget.used(), 0);
}

#[test]
fn first_frame_leaves_neighbours_queued_until_native_load() {
    let mut p = Pipeline::default();
    let mut a = album(4);
    p.focus(&a, 1);
    let first = p.next(false).unwrap();
    assert_eq!(first.key.path, a.files[4]);
    assert!(p.next(false).is_none());
    assert_eq!(p.waiting.len(), 3);
    a.step(1);
    p.focus(&a, 1);
    let second = p.next(false).unwrap();
    assert_eq!(second.key.path, a.files[5]);
    assert!(p.finish(&first, Err("late".into())).is_none());
    assert!(p.next(false).is_none());
    assert!(p.finish(&second, Err("corrupt".into())).is_some());
    assert_eq!(p.next(true).unwrap().key.path, a.files[6]);
}

#[test]
fn finder_reopen_reuses_pixels_but_detects_a_replaced_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.png");
    let mut p = Pipeline::default();
    let a = Album {
        files: vec![path.clone()],
        index: 0,
    };
    sample(&path, 50);
    p.focus(&a, 1);
    let j = p.next(true).unwrap();
    let first = j.load().unwrap();
    let mut versions = DisplayVersions::default();
    assert!(!versions.replaced(path.clone(), &first));
    p.finish(&j, Ok(first.clone()));
    p.revalidate();
    assert!(p.focus(&a, 1));
    let j = p.next(true).unwrap();
    let hit = j.load().unwrap();
    assert!(!versions.replaced(path.clone(), &hit));
    assert_eq!(hit.src, first.src);
    p.finish(&j, Ok(hit));

    let tmp = dir.path().join("temp.png");
    sample(&tmp, 80);
    fs::rename(tmp, &path).unwrap();
    p.revalidate();
    assert!(p.focus(&a, 1));
    let j = p.next(true).unwrap();
    let fresh = j.load().unwrap();
    assert!(versions.replaced(path, &fresh));
    assert_eq!(fresh.size, (80, 4));
    assert_ne!(fresh.src, first.src);
}

#[test]
fn finder_can_promote_a_preload_without_starting_it_twice() {
    let mut p = Pipeline::default();
    let mut a = album(1);
    p.focus(&a, 1);
    let _old = p.next(true).unwrap();
    let preload = p.next(true).unwrap();
    let path = a.files[2].clone();
    assert!(a.locate(&path));
    p.revalidate();
    assert!(p.focus(&a, 1));
    assert!(!preload.cancelled());
    assert!(!p.waiting.contains(&preload.key));
    assert!(matches!(
        p.finish(&preload, Err("bad".into())),
        Some((false, Err(_)))
    ));
}

#[test]
fn viewport_preserves_fit_resolution_without_decoding_unseen_pixels() {
    let view = (2160, 1164);
    assert_eq!(preview_side((3072, 4608), view), 1280);
    assert_eq!(preview_side((4608, 3072), view), 1792);
    assert_eq!(preview_side((800, 600), view), 800);
    assert_eq!(preview_side((6000, 4000), (0, 0)), PREVIEW);
    assert_eq!(preview_side((6000, 4000), (7680, 4320)), PREVIEW);
}

#[test]
fn long_browse_evicts_distant_images_even_when_the_budget_has_room() {
    let tmp = tempfile::tempdir().unwrap();
    let mut a = album(0);
    for path in &mut a.files {
        *path = tmp.path().join(&*path);
        sample(path, 50);
    }
    let mut p = Pipeline::default();
    for i in 0..a.files.len() {
        a.index = i;
        p.focus(&a, if i == 0 { 0 } else { 1 });
        while let Some(job) = p.next(true) {
            p.finish(&job, Ok(job.load().unwrap()));
        }
        assert!(p.cache.len() <= 4);
        for (k, path) in a.files.iter().enumerate() {
            let kept = p.cache.contains(&Key {
                path: path.clone(),
                detail: false,
            });
            let end = i + if i == 0 { 1 } else { 2 };
            assert_eq!(kept, (i.saturating_sub(1)..=end).contains(&k));
        }
    }
    assert_eq!(p.cache.len(), 2);
}

#[test]
fn zooming_back_cancels_queued_and_running_detail_only() {
    let tmp = tempfile::tempdir().unwrap();
    let mut a = album(0);
    a.files[0] = tmp.path().join("zoom.png");
    sample(&a.files[0], 4096);
    let mut p = Pipeline::default();
    p.focus(&a, 1);
    let preview = p.next(true).unwrap();
    p.finish(&preview, Ok(preview.load().unwrap()));
    p.refine();
    p.cancel_detail();
    assert!(p.waiting.iter().all(|k| !k.detail));
    p.refine();
    let detail = p.next(true).unwrap();
    assert!(detail.key.detail);
    p.cancel_detail();
    assert!(detail.cancelled());
    assert!(p.finish(&detail, Err("late".into())).is_none());
    assert!(p.cache.contains(&preview.key));
    assert_eq!(p.next(true).unwrap().key.path, a.files[1]);
}

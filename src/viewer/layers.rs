//! A decoded bitmap still has to reach a native image layer. Give each
//! attempt a unique node and keep the old one mounted until its replacement
//! fires Load. At most two layers are mounted, including during refinement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ticket {
    pub frame: u64,
    pub revision: u64,
    pub detail: bool,
}

#[derive(Clone, PartialEq)]
pub struct Layers<T> {
    retiring: Option<(Ticket, T)>,
    front: Option<(Ticket, T)>,
    pending: Option<(Ticket, T)>,
}

impl<T> Default for Layers<T> {
    fn default() -> Self {
        Self {
            retiring: None,
            front: None,
            pending: None,
        }
    }
}

impl<T> Layers<T> {
    pub fn visible(&self, id: Ticket) -> bool {
        self.front.as_ref().is_some_and(|(key, _)| *key == id)
    }

    pub fn current(&self) -> Option<&T> {
        self.front.as_ref().map(|(_, frame)| frame)
    }

    pub fn items(&self) -> Vec<(Ticket, T)>
    where
        T: Clone,
    {
        self.retiring
            .iter()
            .chain(self.front.iter())
            .chain(self.pending.iter())
            .cloned()
            .collect()
    }

    pub fn stage(&mut self, id: Ticket, frame: T) {
        self.retiring = None;
        self.pending = Some((id, frame));
    }

    pub fn release_previous(&mut self, id: Ticket) {
        if self.visible(id) {
            self.retiring = None;
        }
    }

    pub fn cancel(&mut self) {
        self.pending = None;
    }

    /// An event can arrive after a different file was selected, even
    /// after returning to the same path. The ticket also separates a
    /// full resolution request from the preview it replaces.
    pub fn finish(&mut self, id: Ticket, success: bool) -> bool {
        if self.pending.as_ref().is_none_or(|(key, _)| *key != id) {
            return false;
        }
        let candidate = self.pending.take();
        if success {
            // Removing the old NSView immediately can drop its presentation
            // layer before the new opacity commits. Keep both nodes in place
            // during the swap, then release the now-invisible one.
            self.retiring = self.front.take();
            self.front = candidate;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview(frame: u64) -> Ticket {
        Ticket {
            frame,
            revision: 0,
            detail: false,
        }
    }

    #[test]
    fn rapid_navigation_never_blanks_or_promotes_an_old_callback() {
        let mut layers = Layers::default();
        layers.stage(preview(1), "landscape");
        assert!(layers.finish(preview(1), true));
        for n in 2..=100 {
            layers.cancel();
            assert_eq!(layers.current(), Some(&"landscape"));
            layers.stage(
                preview(n),
                if n % 2 == 0 { "portrait" } else { "landscape" },
            );
            assert!(!layers.finish(preview(n - 1), n % 2 == 0));
            assert_eq!(layers.items().len(), 2);
            assert!(layers.visible(preview(1)));
            assert!(!layers.visible(preview(n)));
        }
        assert!(layers.finish(preview(100), true));
        assert_eq!(
            layers.items(),
            [(preview(1), "landscape"), (preview(100), "portrait")]
        );
        assert!(!layers.visible(preview(1)));
        layers.release_previous(preview(1));
        assert_eq!(layers.items().len(), 2);
        layers.release_previous(preview(100));
        assert_eq!(layers.items(), [(preview(100), "portrait")]);
        assert!(!layers.finish(preview(100), false));
    }

    #[test]
    fn zooming_back_ignores_an_older_load_for_the_same_file() {
        let mut layers = Layers::default();
        let first = preview(1);
        let zoom = Ticket {
            detail: true,
            revision: 1,
            ..first
        };
        let fit = Ticket {
            revision: 2,
            ..zoom
        };
        layers.stage(first, "fit");
        assert!(layers.finish(first, true));
        layers.stage(zoom, "actual");
        assert!(layers.finish(zoom, true));
        layers.stage(fit, "fit");
        assert!(!layers.finish(zoom, true));
        assert_eq!(layers.current(), Some(&"actual"));
        assert!(layers.finish(fit, true));
        layers.release_previous(fit);
        assert_eq!(layers.items(), [(fit, "fit")]);
    }

    #[test]
    fn failed_or_cancelled_detail_keeps_only_the_preview() {
        let mut layers = Layers::default();
        let first = preview(1);
        let full = Ticket {
            detail: true,
            ..first
        };
        layers.stage(first, "preview");
        layers.finish(first, true);
        layers.stage(full, "detail");
        assert!(!layers.finish(first, false));
        assert!(layers.finish(full, false));
        assert_eq!(layers.items(), [(first, "preview")]);
        layers.stage(full, "detail");
        layers.cancel();
        assert!(!layers.finish(full, true));
        assert!(layers.visible(first));
    }

    #[test]
    fn a_ready_detail_replaces_the_preview_without_a_third_layer() {
        let mut layers = Layers::default();
        let first = preview(1);
        let full = Ticket {
            detail: true,
            ..first
        };
        layers.stage(first, 1);
        layers.finish(first, true);
        layers.stage(full, 2);
        assert_eq!(layers.current(), Some(&1));
        layers.finish(full, true);
        assert_eq!(layers.items(), [(first, 1), (full, 2)]);
        assert!(layers.visible(full));
        layers.stage(preview(2), 3);
        assert_eq!(layers.current(), Some(&2));
        assert_eq!(layers.items().len(), 2);
    }
}

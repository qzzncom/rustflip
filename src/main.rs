mod album;
mod association;
mod browse;
mod clipboard;
mod codec;
mod fast;
mod file_actions;
mod geometry;
mod grants;
mod heap;
mod metadata;
mod prefs;
mod printing;
mod ui;
mod viewer;

use nsh_core::{
    Size,
    desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes},
    element::{
        desktop::{self, window},
        effect, next_open_files, set_timeout, spawn, stored, untracked,
    },
    prelude::*,
};
use nsh_platform_macos as platform;
use std::{path::PathBuf, time::Duration};
use viewer::{Panel, Pick, Viewer};

fn main() -> impl std::process::Termination {
    prefs::init_language();
    grants::prewarm();
    browse::configure_memory();
    platform::run_app(
        platform::AppSource::Rust(
            platform::Root::of::<Kantu>().url_schemes([nsh_core::file_type::FILE_SCHEME]),
        ),
        platform::AppOptions {
            title: prefs::tr("看图", "Kantu").into(),
            app_id: "local.lei.kantu".into(),
            size: (1080, 720),
            appearance: prefs::appearance(),
            ..Default::default()
        },
    )
}

#[derive(Clone, PartialEq)]
enum OpenRequest {
    Path(PathBuf),
    Pick(Pick),
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowLife {
    Open,
    Closing,
    Reopening,
    Idle,
}

impl WindowLife {
    fn request(self) -> Self {
        match self {
            // NSH must observe open=false before we can mount the next window.
            Self::Closing | Self::Reopening => Self::Reopening,
            Self::Open | Self::Idle => Self::Open,
        }
    }
}

#[component]
fn Kantu() -> impl IntoElement {
    desktop::set_quit_mode(nsh_core::desktop::QuitMode::Explicit);
    let life = signal(WindowLife::Open);
    let versions = stored(browse::DisplayVersions::default());
    let idle_id = stored(0_u64);
    let pending = signal(None::<OpenRequest>);
    let wake = move || life.update(|s| *s = s.request());
    let deliver = move |request| {
        pending.set(Some(request));
        wake();
    };
    // Keep the sole Finder event consumer on the app owner. Finder sends a
    // second reopen notification, which must not erase the pending document.
    desktop::on_reopen(wake);
    spawn(async move {
        if let Some(arg) = std::env::args_os()
            .nth(1)
            .filter(|s| !s.to_string_lossy().starts_with('-'))
            && let Ok(path) = std::path::absolute(arg)
        {
            deliver(OpenRequest::Path(path));
        }
        loop {
            let paths = next_open_files().await;
            if paths.is_empty() {
                break;
            }
            if let Some(path) = paths
                .into_iter()
                .find(|p| album::supported(p) || p.is_dir())
            {
                deliver(OpenRequest::Path(path));
            }
        }
    });

    desktop::on_last_window_closed(move || {
        if life.get_untracked() == WindowLife::Reopening {
            life.set(WindowLife::Open);
            return;
        }
        if !prefs::fast_reopen() {
            desktop::quit();
            return;
        }
        life.set(WindowLife::Idle);
        ui::idle_menu(deliver);
        let id = idle_id.with(|n| {
            *n += 1;
            *n
        });
        let still_idle =
            move || life.get_untracked() == WindowLife::Idle && idle_id.with(|n| *n == id);
        // Give AppKit time to release the last presentation layers' leases.
        set_timeout(Duration::from_millis(300), move || {
            if still_idle() {
                versions.with(browse::DisplayVersions::clear);
            }
        });
        set_timeout(Duration::from_secs(5 * 60), move || {
            if still_idle() {
                desktop::quit();
            }
        });
    });

    let mut attrs = WindowAttributes::default();
    let mut title = TitleBarOptions::default();
    title.style = TitleBarStyle::Hidden;
    title.height = Some(px(56.));
    attrs.title_bar = Some(title);
    attrs.min_size = Some(Some(Size::new(px(780.), px(540.))));
    let caption = signal(prefs::tr("看图", "Kantu").to_string());
    window()
        .id("main")
        .open(move || life.get() == WindowLife::Open)
        .on_open_change(move |_| {
            life.set(WindowLife::Closing);
            file_actions::close_preview();
            caption.set(prefs::tr("看图", "Kantu").to_string());
        })
        .default_size(Size::new(px(1080.), px(720.)))
        .restore_bounds(true)
        .attributes(attrs)
        .title(caption)
        .content(move || {
            // Scope all picture state, timers and decoders to this window.
            let ui = Viewer::new(versions);
            effect(move || {
                caption.set(if ui.position.get().1 > 0 {
                    viewer::filename(&ui.displayed_path())
                } else {
                    ui.prefs.language.get();
                    prefs::tr("看图", "Kantu").to_string()
                });
            });
            effect(move || {
                if let Some(request) = pending.get() {
                    untracked(|| {
                        pending.set(None);
                        match request {
                            OpenRequest::Path(path) => ui.open(path),
                            OpenRequest::Pick(what) => ui.pick(what),
                            OpenRequest::Settings => ui.toggle_panel(Panel::Settings),
                        }
                    });
                }
            });
            ui::workspace(ui)
        })
}

#[cfg(test)]
mod tests {
    use super::WindowLife::*;

    #[test]
    fn finder_and_dock_reopens_are_idempotent_even_during_close() {
        assert!(Idle.request().request() == Open);
        assert!(Open.request() == Open);
        assert!(Closing.request().request() == Reopening);
    }
}

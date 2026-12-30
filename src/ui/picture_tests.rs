//! Exercise the actual NSH event handlers without touching the system clipboard.
use super::*;
use nsh_core::{
    ApproxTextEngine, Command, Core, EventKind, EventPayload, MountItem, PayloadValue, PointerType,
    ROOT_ID,
    desktop::{DesktopCommand, MenuItem},
    element::{Environment, Root},
    platform::Os,
};

const PATH: &str = "/tmp/中文 路径/样图 #1.jpg";

#[component]
fn TestPicture() -> impl IntoElement {
    let ui = Viewer::new(stored(crate::browse::DisplayVersions::default()));
    ui.show_fixture(PATH.into());
    let print = PrintUi::new(ui);
    view()
        .child(
            text("canvas").on_context_menu(move |e: &ContextMenuEvent| picture_menu(ui, print, e)),
        )
        .child(text(move || {
            if ui.panel.get() == Panel::Info {
                "info"
            } else {
                "plain"
            }
        }))
}

#[test]
fn popup_actions_reach_the_viewer() {
    for kind in [Some(CopyKind::Path), Some(CopyKind::Name), None] {
        let mut core = Core::new(ApproxTextEngine, size(px(800.), px(600.)));
        core.set_environment(Environment {
            os: Os::MacOs,
            ..Default::default()
        });
        core.mount_root(&Root::of::<TestPicture>());
        let canvas = core
            .commit()
            .unwrap()
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::Text { id, text, .. } if text.text == "canvas" => Some(*id),
                _ => None,
            })
            .unwrap();
        let at = point(px(400.), px(300.));
        let event = ContextMenuEvent::new(at, at, Default::default(), Some(PointerType::Mouse));
        assert!(core.component_event(
            canvas,
            EventKind::ContextMenu,
            &EventPayload::ContextMenu(event)
        ));
        let label = kind.map_or_else(|| tr("图片信息", "Image Info"), CopyKind::label);
        let id = core
            .commit()
            .unwrap()
            .items
            .iter()
            .find_map(|item| {
                let MountItem::Command {
                    command: Command::Desktop(cmd),
                    ..
                } = item
                else {
                    return None;
                };
                let DesktopCommand::PopupMenu { items, .. } = &**cmd else {
                    return None;
                };
                items.iter().find_map(|entry| match entry {
                    MenuItem::Action(a) if a.label == label && a.enabled => Some(a.id),
                    _ => None,
                })
            })
            .expect("enabled popup item");
        assert!(core.component_event(
            ROOT_ID,
            EventKind::Menu,
            &EventPayload::Map(vec![("id", PayloadValue::Number(f64::from(id)))])
        ));
        core.component_event(
            ROOT_ID,
            EventKind::Menu,
            &EventPayload::Map(vec![
                ("id", PayloadValue::Number(0.)),
                ("closed", PayloadValue::Bool(true)),
            ]),
        );
        let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            core.run_component_tasks();
            if core.commit().is_some_and(|batch| {
                batch.items.iter().any(|item| match item {
                    MountItem::Command {
                        command: Command::SetClipboard(s),
                        ..
                    } => match kind {
                        Some(CopyKind::Path) => s == PATH,
                        Some(CopyKind::Name) => s == "样图 #1.jpg",
                        _ => false,
                    },
                    MountItem::Text { text, .. } => kind.is_none() && text.text == "info",
                    _ => false,
                })
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < end,
                "menu action failed: {label}"
            );
            std::thread::yield_now();
        }
    }
}

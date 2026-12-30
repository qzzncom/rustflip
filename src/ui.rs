//! All windows, controls, gestures and images use NSH's Rust component API.
mod associations;
mod metadata;
#[cfg(test)]
mod picture_tests;
mod print;
mod settings;
use crate::prefs::tr;
use crate::{
    clipboard::CopyKind,
    codec::Format,
    geometry::{Camera, Selection, XY, centered, proportional},
    viewer::{Panel, Pick, Viewer, filename},
};
use associations::AssociationUi;
use nsh_base::button;
use nsh_core::{
    ResizeMode, TouchPhase,
    desktop::MenuRole,
    element::{
        AdaptiveColor, ContextMenuEvent, ImageSrc, KeyOptions, blocking,
        desktop::{MenuItem as Menu, popup_menu_at, set_application_menu},
        dynamic, effect, input, on_key_with, pixel_ratio, spawn, stored, untracked,
    },
    keymap::When,
    prelude::*,
};
use print::PrintUi;
use std::{path::PathBuf, sync::OnceLock};

const BAR: u32 = 0x212226;
const BASE: u32 = 0x141518;
const FG: u32 = 0xf5f5f6;
const DIM: u32 = 0xaeb1ba;
const SOFT: u32 = 0x36383e;
const LINE: u32 = 0x38393e;
const BLUE: u32 = 0x2469db;
const SKY: u32 = 0x84bdff;

// NSH resolves both variants on system appearance changes, including
// tinting monochrome toolbar symbols without touching the displayed image.
fn rgb(dark: u32) -> AdaptiveColor {
    let light = match dark {
        BAR => 0xf9f9fb,
        BASE => 0xe9ebef,
        FG => 0x1d1d1f,
        DIM => 0x565961,
        SOFT => 0xe3e5ea,
        LINE | 0x42444a => 0xd4d6db,
        SKY => 0x085eb7,
        BLUE | 0x77b6ff => 0x1465d8,
        0x35527a => 0xcde2ff,
        0x414550 | 0x484951 => 0xffffff,
        0x45474e | 0x4a4c54 | 0x505259 => 0xd9dce4,
        0x242e3c => 0xdbeaff,
        0xffac84 => 0xb6440f,
        0x87dbbb => 0x187553,
        _ => dark,
    };
    AdaptiveColor::rgb(light, dark)
}

fn asset(file: &str) -> String {
    static RES: OnceLock<PathBuf> = OnceLock::new();
    let r = RES.get_or_init(|| {
        let path = std::env::current_exe().unwrap();
        let packaged = path.parent().unwrap().join("../Resources");
        if packaged.join("welcome.png").is_file() {
            packaged
        } else {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets")
        }
    });
    r.join(file).to_string_lossy().into_owned()
}

fn icon(name: &str, size: f32) -> nsh_core::element::Image {
    image(asset(&format!("ui/{name}.png")))
        .tint_color(rgb(FG))
        .w(px(size))
        .h(px(size))
        .object_fit(ResizeMode::Contain)
        .pointer_events(PointerEvents::None)
}
fn glyph(name: &'static str, tip: &'static str, action: impl Fn() + 'static) -> impl IntoElement {
    toggle(name, tip, || false, action)
}
fn toggle(
    name: &'static str,
    tip: &'static str,
    active: impl Fn() -> bool + 'static,
    action: impl Fn() + 'static,
) -> impl IntoElement {
    button()
        .h(px(32.))
        .w(px(34.))
        .rounded(px(8.))
        .items_center()
        .justify_center()
        .selected(active)
        .selected_style(|s| s.bg(rgb(0x35527a)))
        .hover(|s| s.bg(rgb(0x45474e)))
        .active(|s| s.opacity(0.6))
        .accessibility_label(tip)
        .tooltip(hint(tip))
        .on_press(action)
        .child(icon(name, 19.))
}
fn action(
    label: &'static str,
    symbol: &'static str,
    primary: bool,
    press: impl Fn() + 'static,
) -> impl IntoElement {
    let ink = rgb(if primary { 0xffffff } else { FG });
    button()
        .h(px(34.))
        .rounded(px(9.))
        .px(px(13.))
        .flex_row()
        .gap(px(7.))
        .items_center()
        .justify_center()
        .bg(rgb(if primary { BLUE } else { SOFT }))
        .hover(|s| s.opacity(0.87))
        .active(|s| s.opacity(0.63))
        .on_press(press)
        .when(!symbol.is_empty(), |b| {
            b.child(icon(symbol, 17.).tint_color(ink))
        })
        .child(
            text(label)
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink)
                .number_of_lines(1),
        )
}
fn divider() -> impl IntoElement {
    view().w(px(1.)).h(px(19.)).mx(px(6.)).bg(rgb(0x42444a))
}
fn label(name: &'static str) -> impl IntoElement {
    text(name)
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(13.))
        .text_color(rgb(FG))
}
pub fn idle_menu(open: impl Fn(crate::OpenRequest) + Copy + 'static) {
    use crate::OpenRequest;
    set_application_menu(vec![
        Menu::submenu(
            tr("看图", "Kantu"),
            [
                Menu::role(MenuRole::About).label(tr("关于看图", "About Kantu")),
                Menu::new(tr("设置…", "Settings…")).on_select(move || open(OpenRequest::Settings)),
                Menu::separator(),
                Menu::role(MenuRole::Hide).label(tr("隐藏看图", "Hide Kantu")),
                Menu::role(MenuRole::Quit).label(tr("退出看图", "Quit Kantu")),
            ],
        ),
        Menu::submenu(
            tr("文件", "File"),
            [
                Menu::new(tr("打开图片…", "Open Image…"))
                    .shortcut("mod+o")
                    .on_select(move || open(OpenRequest::Pick(Pick::File))),
                Menu::new(tr("打开文件夹…", "Open Folder…"))
                    .shortcut("mod+shift+o")
                    .on_select(move || open(OpenRequest::Pick(Pick::Folder))),
            ],
        ),
    ]);
}
fn menu(ui: Viewer, print: PrintUi, assoc: AssociationUi, browse: bool) {
    use MenuRole::*;
    // Keep the standard responder for text selections and editing fields.
    let copy = if browse && ui.panel.get() == Panel::None {
        Menu::new(CopyKind::Image.label())
            .shortcut("mod+c")
            .on_select(move || ui.copy(CopyKind::Image))
    } else {
        Menu::role(Copy).label(tr("拷贝", "Copy"))
    };
    set_application_menu(vec![
        Menu::submenu(
            tr("看图", "Kantu"),
            [
                Menu::role(About).label(tr("关于看图", "About Kantu")),
                Menu::separator(),
                Menu::new(tr("设置…", "Settings…"))
                    .on_select(move || ui.toggle_panel(Panel::Settings)),
                Menu::new(tr("文件夹授权…", "Folder Access…"))
                    .shortcut("mod+,")
                    .on_select(move || ui.toggle_folders()),
                Menu::new(tr("文件关联…", "File Associations…"))
                    .shortcut("mod+alt+,")
                    .on_select(move || assoc.toggle()),
                Menu::separator(),
                Menu::role(Hide).label(tr("隐藏看图", "Hide Kantu")),
                Menu::role(HideOthers).label(tr("隐藏其他应用", "Hide Others")),
                Menu::role(ShowAll).label(tr("显示全部", "Show All")),
                Menu::separator(),
                Menu::role(Quit).label(tr("退出看图", "Quit Kantu")),
            ],
        ),
        Menu::submenu(
            tr("文件", "File"),
            [
                Menu::new(tr("打开图片…", "Open Image…"))
                    .shortcut("mod+o")
                    .on_select(move || ui.pick(Pick::File)),
                Menu::new(tr("打开文件夹…", "Open Folder…"))
                    .shortcut("mod+shift+o")
                    .on_select(move || ui.pick(Pick::Folder)),
                Menu::new(tr("授权文件夹…", "Grant Folder Access…"))
                    .shortcut("mod+alt+o")
                    .on_select(move || ui.pick(Pick::Grant)),
                Menu::separator(),
                Menu::new(tr("在访达中显示", "Show in Finder"))
                    .shortcut("mod+shift+r")
                    .on_select(move || ui.reveal()),
                Menu::new(tr("刷新文件夹", "Refresh Folder"))
                    .shortcut("mod+r")
                    .on_select(move || ui.reload()),
                Menu::separator(),
                Menu::new(tr("移入废纸篓…", "Move to Trash…"))
                    .shortcut("mod+backspace")
                    .shortcut_when(When::NotEditing)
                    .disabled(!browse)
                    .on_select(move || ui.trash()),
                Menu::separator(),
                Menu::new(tr("导出副本…", "Export Copy…"))
                    .shortcut("mod+s")
                    .on_select(move || ui.save()),
                Menu::new(tr("打印…", "Print…"))
                    .shortcut("mod+p")
                    .on_select(move || print.open()),
                Menu::role(Close).label(tr("关闭窗口", "Close Window")),
            ],
        ),
        Menu::submenu(
            tr("编辑", "Edit"),
            [
                Menu::new(tr("裁剪图片", "Crop Image"))
                    .shortcut("mod+k")
                    .on_select(move || ui.edit(true)),
                Menu::new(tr("调整大小与格式…", "Resize and Convert…"))
                    .shortcut("mod+e")
                    .on_select(move || ui.edit(false)),
                Menu::separator(),
                Menu::role(Undo).label(tr("撤销", "Undo")),
                Menu::role(Redo).label(tr("重做", "Redo")),
                Menu::role(Cut).label(tr("剪切", "Cut")),
                copy,
                Menu::new(CopyKind::Path.label())
                    .shortcut("mod+alt+c")
                    .disabled(!browse)
                    .on_select(move || ui.copy(CopyKind::Path)),
                Menu::role(Paste).label(tr("粘贴", "Paste")),
                Menu::role(SelectAll).label(tr("全选", "Select All")),
            ],
        ),
        Menu::submenu(
            tr("显示", "View"),
            [
                Menu::new(tr("上一张", "Previous Image")).on_select(move || ui.navigate(-1)),
                Menu::new(tr("下一张", "Next Image")).on_select(move || ui.navigate(1)),
                Menu::separator(),
                Menu::new(tr("快速预览", "Quick Look")).on_select(move || ui.quick_look()),
                Menu::new(tr("图片信息", "Image Info"))
                    .shortcut("mod+i")
                    .on_select(move || ui.toggle_panel(Panel::Info)),
                Menu::new(if ui.playing.get() {
                    tr("暂停幻灯片", "Pause Slideshow")
                } else {
                    tr("播放幻灯片", "Play Slideshow")
                })
                .on_select(move || ui.toggle_play()),
                Menu::new(tr("显示或隐藏缩略图", "Toggle Thumbnails"))
                    .shortcut("mod+t")
                    .on_select(move || ui.toggle_strip()),
                Menu::separator(),
                Menu::new(tr("适合窗口", "Fit to Window"))
                    .shortcut("mod+0")
                    .on_select(move || ui.fit()),
                Menu::new(tr("实际像素", "Actual Pixels"))
                    .shortcut("mod+1")
                    .on_select(move || ui.zoom(0., None)),
                Menu::new(tr("放大", "Zoom In"))
                    .shortcut("mod+=")
                    .on_select(move || ui.zoom(1.25, None)),
                Menu::new(tr("缩小", "Zoom Out"))
                    .shortcut("mod+-")
                    .on_select(move || ui.zoom(0.8, None)),
                Menu::separator(),
                Menu::role(ToggleFullScreen).label(tr("切换全屏", "Toggle Full Screen")),
            ],
        ),
        Menu::submenu(
            tr("窗口", "Window"),
            [
                Menu::role(Minimize).label(tr("最小化", "Minimize")),
                Menu::role(Zoom).label(tr("缩放", "Zoom")),
            ],
        ),
    ]);
}
fn keys(ui: Viewer, print: PrintUi) {
    for (key, delta) in [
        ("left", -1),
        ("right", 1),
        ("home", isize::MIN),
        ("end", isize::MAX),
    ] {
        on_key_with(
            key,
            KeyOptions {
                when: When::NotEditing,
                repeat: true,
                ..Default::default()
            },
            move |_| ui.navigate(delta),
        )
    }
    for key in [
        "g",
        "escape",
        "=",
        "-",
        "0",
        "1",
        "c",
        "space",
        "p",
        "i",
        "backspace",
        "mod+backspace",
        "delete",
    ] {
        on_key_with(
            key,
            KeyOptions {
                over_focused: nsh_core::keymap::OverFocused::Pointer,
                when: if key == "escape" {
                    When::Always
                } else {
                    When::NotEditing
                },
                ..Default::default()
            },
            move |_| match key {
                "space" => ui.quick_look(),
                "p" => ui.toggle_play(),
                "i" => ui.toggle_panel(Panel::Info),
                "delete" | "backspace" | "mod+backspace" => ui.trash(),
                "g" => ui.toggle_strip(),
                "c" => ui.edit(true),
                "escape" => {
                    if crate::file_actions::close_preview() {
                        return;
                    }
                    if ui.playing.get_untracked() {
                        ui.pause()
                    } else if ui.panel.get_untracked() == Panel::Print {
                        print.back()
                    } else if ui.panel.get_untracked() != Panel::None {
                        ui.close_panel()
                    } else {
                        ui.fit()
                    }
                }
                "=" => ui.zoom(1.25, None),
                "-" => ui.zoom(0.8, None),
                "0" => ui.fit(),
                "1" => ui.zoom(0., None),
                _ => {}
            },
        )
    }
}

fn header(ui: Viewer, print: PrintUi, assoc: AssociationUi) -> impl IntoElement {
    view()
        .h(px(56.))
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .bg(rgb(BAR))
        .pl(px(88.))
        .on_layout(move |b: &Bounds<Points>| {
            let wide = b.size.width.0 >= 980.;
            if ui.wide.get_untracked() != wide {
                ui.wide.set(wide);
            }
        })
        .pr(px(15.))
        .gap(px(4.))
        .window_drag(true)
        .child(
            view()
                .flex_1()
                .min_w(px(0.))
                .gap(px(2.))
                .justify_center()
                .window_drag(true)
                .child(
                    text(move || {
                        if ui.position.get().1 == 0 {
                            tr("看图", "Kantu").to_string()
                        } else {
                            filename(&ui.displayed_path())
                        }
                    })
                    .text_size(px(14.))
                    .number_of_lines(1)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(FG)),
                )
                .child(when(
                    move || ui.has_picture(),
                    move || {
                        text(move || ui.info())
                            .text_size(px(11.))
                            .text_color(rgb(DIM))
                            .number_of_lines(1)
                            .tabular_nums()
                    },
                )),
        )
        .child(when(
            move || ui.position.get().1 > 0,
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(2.))
                    .child(when(
                        move || ui.wide.get(),
                        move || {
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(2.))
                                .child(glyph(
                                    "photo",
                                    tr("打开图片  ⌘O", "Open Image  ⌘O"),
                                    move || ui.pick(Pick::File),
                                ))
                                .child(glyph(
                                    "folder",
                                    tr("打开文件夹  ⇧⌘O", "Open Folder  ⇧⌘O"),
                                    move || ui.pick(Pick::Folder),
                                ))
                                .child(divider())
                        },
                    ))
                    .child(glyph(
                        "minus.magnifyingglass",
                        tr("缩小  ⌘−", "Zoom Out  ⌘−"),
                        move || ui.zoom(0.8, None),
                    ))
                    .child(
                        button()
                            .w(px(57.))
                            .h(px(30.))
                            .rounded(px(7.))
                            .justify_center()
                            .items_center()
                            .hover(|s| s.bg(rgb(SOFT)))
                            .on_press(move || ui.zoom(0., None))
                            .tooltip(hint(tr("实际像素  ⌘1", "Actual Pixels  ⌘1")))
                            .child(
                                text(move || {
                                    if ui.has_picture() {
                                        format!("{:.0}%", ui.scale() * pixel_ratio() * 100.)
                                    } else {
                                        "—".into()
                                    }
                                })
                                .tabular_nums()
                                .text_color(rgb(FG))
                                .text_size(px(13.)),
                            ),
                    )
                    .child(glyph(
                        "plus.magnifyingglass",
                        tr("放大  ⌘=", "Zoom In  ⌘="),
                        move || ui.zoom(1.25, None),
                    ))
                    .child(glyph(
                        "arrow.up.left.and.arrow.down.right",
                        tr("适合窗口  ⌘0", "Fit to Window  ⌘0"),
                        move || ui.fit(),
                    ))
                    .child(divider())
                    .child(glyph(
                        "eye",
                        tr("快速预览  空格", "Quick Look  Space"),
                        move || ui.quick_look(),
                    ))
                    .child(toggle(
                        "info.circle",
                        tr("图片信息  ⌘I", "Image Info  ⌘I"),
                        move || ui.panel.get() == Panel::Info,
                        move || ui.toggle_panel(Panel::Info),
                    ))
                    .child(when(
                        move || ui.position.get().1 > 1,
                        move || {
                            when(
                                move || ui.playing.get(),
                                move || {
                                    toggle(
                                        "pause.fill",
                                        tr("暂停幻灯片  P", "Pause Slideshow  P"),
                                        || true,
                                        move || ui.pause(),
                                    )
                                },
                            )
                            .otherwise(move || {
                                glyph(
                                    "play.fill",
                                    tr("播放幻灯片  P", "Play Slideshow  P"),
                                    move || ui.toggle_play(),
                                )
                            })
                        },
                    ))
                    .child(toggle(
                        "film",
                        tr("显示或隐藏缩略图  G", "Toggle Thumbnails  G"),
                        move || ui.strip.get() && !ui.playing.get(),
                        move || ui.toggle_strip(),
                    ))
                    .child(toggle(
                        "crop",
                        tr("裁剪  C", "Crop  C"),
                        move || ui.cropping.get(),
                        move || ui.edit(true),
                    ))
                    .child(toggle(
                        "slider.horizontal.3",
                        tr("调整大小与格式  ⌘E", "Resize and Convert  ⌘E"),
                        move || ui.panel.get() == Panel::Edit,
                        move || {
                            if ui.panel.get_untracked() == Panel::Edit {
                                ui.close_panel()
                            } else {
                                ui.edit(false)
                            }
                        },
                    ))
            },
        ))
        .child(when(
            move || ui.position.get().1 > 0,
            move || {
                glyph("printer", tr("打印  ⌘P", "Print  ⌘P"), move || {
                    print.open()
                })
            },
        ))
        .child(when(
            move || ui.position.get().1 > 0 && ui.panel.get() != Panel::Edit,
            move || {
                glyph(
                    "trash",
                    tr("移入废纸篓  ⌘⌫", "Move to Trash  ⌘⌫"),
                    move || ui.trash(),
                )
            },
        ))
        .child(when(
            move || ui.position.get().1 == 0 || ui.wide.get(),
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .child(toggle(
                        "folder.badge.gearshape",
                        tr("文件夹授权  ⌘,", "Folder Access  ⌘,"),
                        move || ui.panel.get() == Panel::Folders,
                        move || ui.toggle_folders(),
                    ))
                    .child(toggle(
                        "link",
                        tr("文件关联  ⌥⌘,", "File Associations  ⌥⌘,"),
                        move || ui.panel.get() == Panel::Associations,
                        move || assoc.toggle(),
                    ))
            },
        ))
        .child(toggle(
            "gearshape",
            tr("设置", "Settings"),
            move || ui.panel.get() == Panel::Settings,
            move || ui.toggle_panel(Panel::Settings),
        ))
        .child(when(
            move || ui.position.get().1 > 0 && ui.wide.get() && ui.panel.get() != Panel::Edit,
            move || {
                view().ml(px(6.)).child(action(
                    tr("导出", "Export"),
                    "square.and.arrow.up",
                    true,
                    move || ui.edit(false),
                ))
            },
        ))
}

fn welcome(ui: Viewer, assoc: AssociationUi) -> impl IntoElement {
    view()
        .flex_1()
        .justify_center()
        .items_center()
        .pb(px(44.))
        .gap(px(11.))
        .child(
            image(asset("welcome.png"))
                .w(px(256.))
                .h(px(142.))
                .object_fit(ResizeMode::Contain),
        )
        .child(
            text(move || {
                if ui.pending.get() {
                    tr("正在读取文件夹…", "Reading folder…").to_owned()
                } else if !ui.dir.get().as_os_str().is_empty() {
                    filename(&ui.dir.get())
                } else {
                    tr("看图", "Kantu").to_owned()
                }
            })
            .font_weight(FontWeight::BOLD)
            .text_size(px(26.))
            .text_color(rgb(FG))
            .number_of_lines(1),
        )
        .child(
            text(move || {
                if ui.dir.get().as_os_str().is_empty() {
                    tr(
                        "拖入图片或文件夹，用 ←  → 浏览同一文件夹里的图片",
                        "Drop an image or folder here. Use ← and → to browse.",
                    )
                } else if ui.restricted.get() {
                    tr("需要文件夹访问权限", "Folder access required")
                } else if ui.pending.get() {
                    tr("正在按文件名排序", "Sorting by filename…")
                } else {
                    tr(
                        "这个文件夹里没有可显示的图片",
                        "No supported images in this folder.",
                    )
                }
            })
            .text_color(rgb(DIM))
            .text_size(px(14.)),
        )
        .child(
            view()
                .flex_row()
                .gap(px(12.))
                .mt(px(15.))
                .child(action(
                    tr("打开图片", "Open Image"),
                    "photo",
                    true,
                    move || ui.pick(Pick::File),
                ))
                .child(action(
                    tr("打开文件夹", "Open Folder"),
                    "folder",
                    false,
                    move || ui.pick(Pick::Folder),
                )),
        )
        .child(
            view()
                .flex_row()
                .gap(px(14.))
                .items_center()
                .mt(px(4.))
                .child(
                    button()
                        .h(px(34.))
                        .items_center()
                        .justify_center()
                        .hover(|s| s.opacity(0.75))
                        .on_press(move || ui.toggle_folders())
                        .child(
                            text(move || match ui.folders.get().len() {
                                0 => tr("预先授权常用文件夹", "Grant Folder Access").to_string(),
                                n => {
                                    if crate::prefs::english() {
                                        format!("Manage Folders ({n})")
                                    } else {
                                        format!("管理已授权的文件夹（{n}）")
                                    }
                                }
                            })
                            .text_size(px(13.))
                            .text_color(rgb(SKY)),
                        ),
                )
                .child(view().w(px(1.)).h(px(13.)).bg(rgb(LINE)))
                .child(
                    button()
                        .h(px(34.))
                        .justify_center()
                        .hover(|s| s.opacity(0.75))
                        .on_press(move || assoc.toggle())
                        .child(
                            text(tr("文件关联", "File Associations"))
                                .text_size(px(13.))
                                .text_color(rgb(SKY)),
                        ),
                ),
        )
}

fn folders(ui: Viewer) -> impl IntoElement {
    view()
        .w(px(294.))
        .bg(rgb(BAR))
        .p(px(18.))
        .gap(px(14.))
        .flex_shrink_0()
        .child(panel_title(tr("文件夹授权", "Folder Access"), ui))
        .child(
            text(tr("可一次选择多个上级文件夹，重启后仍可浏览其子文件夹中的图片。", "Choose one or more folders. Kantu remembers access to their subfolders when you reopen the app."))
                .text_size(px(13.))
                .text_color(rgb(DIM)),
        )
        .child(action(
            tr("添加文件夹…", "Add Folders…"),
            "folder.badge.plus",
            true,
            move || ui.pick(Pick::Grant),
        ))
        .child(scroll().flex_1().child(view().gap(px(6.)).child(each(
            move || ui.folders.get(),
            |p: &PathBuf| p.clone(),
            move |p, _| {
                view()
                    .flex_row()
                    .items_center()
                    .border_b(px(1.))
                    .border_color(rgb(LINE))
                    .py(px(9.))
                    .child(
                        button()
                            .flex_1()
                            .gap(px(4.))
                            .hover(|s| s.opacity(0.72))
                            .on_press(move || ui.open_grant(p.get_untracked()))
                            .child(
                                text(move || {
                                    if crate::grants::is_active(&p.get()) {
                                        filename(&p.get())
                                    } else {
                                        if crate::prefs::english() { format!("{} (Offline)", filename(&p.get())) } else { format!("{}（离线）", filename(&p.get())) }
                                    }
                                })
                                .number_of_lines(1)
                                .text_size(px(14.))
                                .text_color(rgb(FG)),
                            )
                            .child(
                                text(move || p.get().display().to_string())
                                    .text_size(px(11.))
                                    .text_color(rgb(DIM))
                                    .number_of_lines(3),
                            ),
                    )
                    .child(glyph("xmark", tr("移除授权", "Remove Access"), move || {
                        ui.forget(&p.get_untracked())
                    }))
            },
        ))))
        .child(
            text(tr("只在本机记住读取权限。移除授权不会删除任何文件。", "Read access is saved on this Mac. Removing access keeps your files intact."))
                .text_color(rgb(DIM))
                .text_size(px(12.)),
        )
}
fn panel_title(title: &'static str, ui: Viewer) -> impl IntoElement {
    view()
        .flex_row()
        .justify_between()
        .items_center()
        .child(
            text(title)
                .text_color(rgb(FG))
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(16.)),
        )
        .child(glyph(
            "xmark",
            tr("关闭侧栏  Esc", "Close Sidebar  Esc"),
            move || ui.close_panel(),
        ))
}
fn permission_bar(ui: Viewer) -> impl IntoElement {
    view()
        .h(px(50.))
        .flex_shrink_0()
        .flex_row()
        .gap(px(14.))
        .items_center()
        .justify_center()
        .bg(rgb(0x242e3c))
        .child(
            text(tr(
                "当前仅能打开单张图片。授权所在文件夹后，即可左右翻图。",
                "Allow folder access to browse with ← and →.",
            ))
            .text_color(rgb(FG))
            .text_size(px(13.)),
        )
        .child(action(
            tr("授权文件夹…", "Grant Folder Access…"),
            "folder.badge.plus",
            true,
            move || ui.pick(Pick::Grant),
        ))
}
fn step_button(ui: Viewer, prev: bool) -> impl IntoElement {
    let tip = if prev {
        tr("上一张  ←", "Previous Image  ←")
    } else {
        tr("下一张  →", "Next Image  →")
    };
    button()
        .h(px(34.))
        .w(px(36.))
        .rounded(px(10.))
        .bg(rgb(SOFT))
        .items_center()
        .justify_center()
        .disabled(move || {
            let (i, n) = ui.position.get();
            if prev { i == 0 } else { i + 1 >= n }
        })
        .accessibility_label(tip)
        .tooltip(hint(tip))
        .disabled_style(|s| s.opacity(0.34))
        .hover(|s| s.bg(rgb(0x4a4c54)))
        .active(|s| s.opacity(0.7))
        .on_press(move || ui.navigate(if prev { -1 } else { 1 }))
        .child(icon(
            if prev {
                "chevron.left"
            } else {
                "chevron.right"
            },
            17.,
        ))
}
fn thumbnail(path: PathBuf) -> nsh_core::element::Image {
    // Filmstrip items only need a still. A path-backed animated image would
    // otherwise decode and keep every frame, even at thumbnail dimensions.
    static DECODERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let src = signal(ImageSrc::from(""));
    spawn(async move {
        let Ok(slot) = DECODERS.acquire().await else {
            return;
        };
        let result = blocking(move || {
            // Hold the permit until the decode finishes even if a fast scroll
            // unmounts this thumbnail while ImageIO is still reading.
            let _slot = slot;
            crate::codec::preview(&path, 160)
        })
        .await;
        src.set(match result {
            Ok(Ok(img)) => img,
            _ => asset("ui/exclamationmark.triangle.png").into(),
        });
    });
    image(move || src.get())
}

fn footer(ui: Viewer) -> impl IntoElement {
    let visible =
        move || !ui.playing.get() && ui.strip.get() && ui.position.get().1 > 1 && !ui.pending.get();
    let count = signal(7usize);
    view()
        .flex_shrink_0()
        .bg(rgb(BAR))
        .h(move || px(if visible() { 82. } else { 44. }))
        .flex_row()
        .gap(px(12.))
        .items_center()
        .px(px(18.))
        .on_layout(move |b: &Bounds<Points>| {
            let max = ((b.size.width.0 - 332.) / 68.).floor().clamp(3., 17.) as usize;
            count.set(if max.is_multiple_of(2) { max - 1 } else { max });
        })
        .child(
            button()
                .flex_1()
                .flex_row()
                .gap(px(7.))
                .items_center()
                .hover(|s| s.opacity(0.7))
                .tooltip(hint(tr("在访达中显示  ⇧⌘R", "Show in Finder  ⇧⌘R")))
                .on_press(move || ui.reveal())
                .child(icon("folder", 15.))
                .child(
                    text(move || filename(&ui.dir.get()))
                        .number_of_lines(1)
                        .flex_1()
                        .text_color(rgb(DIM))
                        .text_size(px(12.)),
                ),
        )
        .child(step_button(ui, true))
        .child(
            when(visible, move || {
                view().flex_row().gap(px(6.)).items_center().child(each(
                    move || ui.thumbnails(count.get()),
                    |v: &(usize, PathBuf)| v.1.clone(),
                    move |item, _| {
                        button()
                            .w(px(62.))
                            .h(px(58.))
                            .p(px(3.))
                            .rounded(px(9.))
                            .border(px(2.))
                            .border_color(move || {
                                rgb(if item.get().0 == ui.position.get().0 {
                                    0x77b6ff
                                } else {
                                    BAR
                                })
                            })
                            .hover(|s| s.bg(rgb(0x505259)))
                            .on_press(move || ui.select(item.get_untracked().0))
                            .accessibility_label(move || Some(filename(&item.get().1).into()))
                            .child(
                                thumbnail(item.get_untracked().1)
                                    .size_full()
                                    .bg(rgb(BASE))
                                    .rounded(px(5.))
                                    .overflow_hidden()
                                    .object_fit(ResizeMode::Cover),
                            )
                    },
                ))
            })
            .otherwise(move || {
                text(move || {
                    let (i, n) = ui.position.get();
                    if ui.playing.get() {
                        format!("{} s   ·   {} / {n}", ui.prefs.interval.get(), i + 1)
                    } else {
                        format!("{} / {n}", i + 1)
                    }
                })
                .text_color(rgb(FG))
                .tabular_nums()
                .text_size(px(13.))
            }),
        )
        .child(step_button(ui, false))
        .child(view().flex_1().items_end().child(when(visible, move || {
            text(move || {
                let (i, n) = ui.position.get();
                format!("{}  /  {n}", i + 1)
            })
            .tabular_nums()
            .text_color(rgb(FG))
            .text_size(px(13.))
        })))
}
pub fn workspace(ui: Viewer) -> impl IntoElement {
    let print = PrintUi::new(ui);
    let assoc = AssociationUi::new(ui);
    // Rebuild the system menu on mode changes, never on each decoded frame.
    let browse = nsh_core::element::computed(move || {
        ui.position.get().1 > 0 && !matches!(ui.panel.get(), Panel::Edit | Panel::Print)
    });
    effect(move || {
        ui.prefs.language.get();
        if !ui.startup.get() {
            menu(ui, print, assoc, browse.get());
        }
    });
    keys(ui, print);
    ui.start();
    dynamic(move || {
        ui.prefs.language.get();
        untracked(|| workspace_body(ui, print, assoc))
    })
}

fn workspace_body(ui: Viewer, print: PrintUi, assoc: AssociationUi) -> impl IntoElement {
    let dragging = signal(false);
    view()
        .size_full()
        .bg(rgb(BASE))
        .on_file_drag_enter(move || dragging.set(true))
        .on_file_drag_leave(move || dragging.set(false))
        .on_file_drop(move |e: &FileDropEvent| {
            dragging.set(false);
            if let Some(p) = e
                .uris
                .iter()
                .find_map(|u| nsh_core::access::file_url_path(u))
            {
                ui.open(p)
            }
        })
        .child(
            when(move || ui.panel.get() == Panel::Print, move || print.page()).otherwise(
                move || {
                    view()
                        .flex_1()
                        .child(header(ui, print, assoc))
                        .child(when(
                            move || ui.restricted.get(),
                            move || permission_bar(ui),
                        ))
                        .child(
                            view()
                                .flex_1()
                                .flex_row()
                                .child(
                                    view()
                                        .flex_1()
                                        .child(
                                            when(
                                                move || ui.position.get().1 == 0,
                                                move || {
                                                    when(
                                                        move || !ui.startup.get(),
                                                        move || welcome(ui, assoc),
                                                    )
                                                },
                                            )
                                            .otherwise(move || picture(ui, print)),
                                        )
                                        .child(when(
                                            move || {
                                                ui.position.get().1 > 0
                                                    && ui.panel.get() != Panel::Edit
                                            },
                                            move || footer(ui),
                                        )),
                                )
                                .child(when(
                                    move || ui.panel.get() == Panel::Info,
                                    move || metadata::sidebar(ui),
                                ))
                                .child(when(
                                    move || ui.panel.get() == Panel::Settings,
                                    move || settings::sidebar(ui, assoc),
                                ))
                                .child(when(
                                    move || ui.panel.get() == Panel::Folders,
                                    move || folders(ui),
                                ))
                                .child(when(
                                    move || ui.panel.get() == Panel::Associations,
                                    move || assoc.sidebar(),
                                ))
                                .child(when(
                                    move || ui.panel.get() == Panel::Edit,
                                    move || editor(ui),
                                )),
                        )
                },
            ),
        )
        .child(when(
            move || !ui.note.get().is_empty(),
            move || {
                view()
                    .absolute()
                    .top(px(70.))
                    .self_center()
                    .px(px(18.))
                    .py(px(10.))
                    .rounded(px(12.))
                    .bg(rgb(0x414550))
                    .on_press(move || ui.note.set(String::new()))
                    .child(
                        text(move || ui.note.get())
                            .text_size(px(13.))
                            .text_color(rgb(FG))
                            .number_of_lines(2),
                    )
            },
        ))
        .child(when(
            move || dragging.get(),
            move || {
                view()
                    .absolute()
                    .inset(px(6.))
                    .border(px(3.))
                    .border_color(rgb(SKY))
                    .rounded(px(16.))
                    .pointer_events(PointerEvents::None)
            },
        ))
}
fn hint(tip: &'static str) -> AnyElement {
    view()
        .rounded(px(6.))
        .bg(rgb(0x484951))
        .px(px(9.))
        .py(px(5.))
        .child(text(tip).text_color(rgb(FG)).text_size(px(12.)))
        .into_element()
}

fn picture_menu(ui: Viewer, print: PrintUi, e: &ContextMenuEvent) {
    let Some(id) = ui.browse_frame() else { return };
    let f = ui.frame();
    if e.pointer_type.is_some()
        && (!(f.x..f.x + f.w).contains(&e.position.x.0)
            || !(f.y..f.y + f.h).contains(&e.position.y.0))
    {
        return;
    }
    ui.pause();
    let action = move |label, run: fn(Viewer, PrintUi)| {
        Menu::new(label).on_select(move || {
            if ui.browse_frame() == Some(id) {
                run(ui, print);
            }
        })
    };
    let mut copy = action(CopyKind::Image.label(), |v, _| v.copy(CopyKind::Image));
    if ui.panel.get_untracked() == Panel::None {
        copy = copy.shortcut("mod+c");
    }
    let zoom = if ui.camera.get_untracked().scale == 0. {
        action(tr("实际像素", "Actual Pixels"), |v, _| v.zoom(0., None)).shortcut("mod+1")
    } else {
        action(tr("适合窗口", "Fit to Window"), |v, _| v.fit()).shortcut("mod+0")
    };
    let items = vec![
        copy,
        action(CopyKind::Path.label(), |v, _| v.copy(CopyKind::Path)).shortcut("mod+alt+c"),
        action(CopyKind::Name.label(), |v, _| v.copy(CopyKind::Name)),
        action(CopyKind::File.label(), |v, _| v.copy(CopyKind::File)),
        Menu::separator(),
        action(tr("在访达中显示", "Show in Finder"), |v, _| {
            v.reveal()
        })
        .shortcut("mod+shift+r"),
        action(tr("图片信息", "Image Info"), |v, _| {
            v.toggle_panel(Panel::Info)
        })
        .checked(ui.panel.get_untracked() == Panel::Info)
        .shortcut("mod+i"),
        zoom,
        Menu::separator(),
        action(tr("裁剪图片", "Crop Image"), |v, _| v.edit(true)).shortcut("mod+k"),
        action(
            tr("调整大小与格式…", "Resize and Convert…"),
            |v, _| v.edit(false),
        )
        .shortcut("mod+e"),
        action(tr("打印…", "Print…"), |_, p| p.open()).shortcut("mod+p"),
        Menu::separator(),
        action(tr("移入废纸篓…", "Move to Trash…"), |v, _| {
            v.trash()
        })
        .disabled(!ui.can_trash())
        .shortcut("mod+backspace"),
    ];
    drop(popup_menu_at(items, e.page_position));
}

fn picture(ui: Viewer, print: PrintUi) -> impl IntoElement {
    let drag = stored(None::<(XY, Camera, Option<Selection>)>);
    let clicked = stored(None::<(f64, XY)>);
    let frame = computed(move || ui.frame());
    view()
        .flex_1()
        .overflow_hidden()
        .items_center()
        .justify_center()
        .on_layout(move |b: &Bounds<Points>| ui.layout((b.size.width.0, b.size.height.0)))
        .cursor(move || {
            if ui.cropping.get() {
                Cursor::Crosshair
            } else if ui.camera.get().scale > 0. {
                Cursor::Grab
            } else {
                Cursor::Auto
            }
        })
        .on_context_menu(move |e: &ContextMenuEvent| {
            drag.with(|d| *d = None);
            clicked.with(|last| *last = None);
            picture_menu(ui, print, e);
        })
        .on_touch(move |t: &nsh_core::element::TouchEvent| {
            if !ui.loaded() {
                return;
            }
            let Some(point) = t.points.first() else {
                return;
            };
            let p = (point.location.x.0, point.location.y.0);
            let f = frame.get_untracked();
            let size = ui.size.get_untracked();
            match t.phase {
                TouchPhase::Start => {
                    let crop = ui
                        .cropping
                        .get_untracked()
                        .then(|| Selection::begin(f, size, ui.crop.get_untracked(), p));
                    let camera = Camera {
                        scale: ui.camera.get_untracked().scale,
                        pan: (
                            f.x - (ui.workspace.get_untracked().0 - f.w) / 2.,
                            f.y - (ui.workspace.get_untracked().1 - f.h) / 2.,
                        ),
                    };
                    drag.with(|d| *d = Some((p, camera, crop)));
                }
                TouchPhase::Move | TouchPhase::End => {
                    let Some((start, mut cam, crop)) = drag.with(|d| *d) else {
                        return;
                    };
                    let (dx, dy) = (p.0 - start.0, p.1 - start.1);
                    if let Some(crop) = crop {
                        let rect = crop.update(f, size, p);
                        if rect != ui.crop.get_untracked() {
                            ui.set_crop(rect)
                        }
                    } else if t.phase == TouchPhase::End && dx.hypot(dy) < 3. {
                        clicked.with(|last| {
                            if last.is_some_and(|(ms, q)| {
                                t.timestamp - ms < 350. && (q.0 - p.0).hypot(q.1 - p.1) < 5.
                            }) {
                                if cam.scale == 0. {
                                    ui.zoom(0., Some(p))
                                } else {
                                    ui.fit()
                                }
                                *last = None;
                            } else {
                                *last = Some((t.timestamp, p))
                            }
                        })
                    } else if cam.scale != 0. {
                        cam.pan = (cam.pan.0 + dx, cam.pan.1 + dy);
                        ui.camera.set(cam);
                    }
                    if t.phase == TouchPhase::End {
                        drag.with(|d| *d = None)
                    }
                }
                TouchPhase::Cancel => drag.with(|d| *d = None),
            }
        })
        .on_pinch(move |e: &PinchEvent| {
            ui.zoom(1. + e.delta.0, Some((e.position.x.0, e.position.y.0)))
        })
        .on_wheel(move |e: &WheelEvent| {
            let d = e.delta.points(px(25.));
            if d.x.0.abs() > d.y.0.abs() {
                ui.swipe(d.x.0)
            } else if d.y.0 != 0. {
                ui.zoom(
                    (-d.y.0 * 0.005).clamp(-0.7, 0.7).exp(),
                    Some((e.position.x.0, e.position.y.0)),
                )
            }
        })
        .child(each(
            move || ui.layers.with(|l| l.items()),
            |(id, _)| *id,
            move |row, _| {
                let (id, photo) = row.get_untracked();
                let visible = computed(move || ui.layers.with(|l| l.visible(id)));
                // The old layer keeps its own bounds. A portrait candidate
                // must not change the on-screen landscape image's layout.
                let bounds = computed(move || {
                    if id.detail || visible.get() {
                        frame.get()
                    } else {
                        Camera::default().frame(photo.size, ui.workspace.get(), false)
                    }
                });
                image(photo.src)
                    .key(format!("frame-{}-{}", id.frame, id.revision))
                    .absolute()
                    .left(move || px(bounds.get().x))
                    .top(move || px(bounds.get().y))
                    .w(move || -> Length {
                        let w = bounds.get().w;
                        if w > 0. {
                            px(w).into()
                        } else {
                            relative(1.).into()
                        }
                    })
                    .h(move || -> Length {
                        let h = bounds.get().h;
                        if h > 0. {
                            px(h).into()
                        } else {
                            relative(1.).into()
                        }
                    })
                    .object_fit(ResizeMode::Contain)
                    .fade_duration(0.)
                    .pointer_events(PointerEvents::None)
                    // The first frame has nothing to cover. AppKit can draw
                    // it as soon as the bitmap arrives, before on_load makes
                    // the round trip to Rust. Later swaps remain atomic.
                    .opacity(move || {
                        if visible.get() || ui.layers.with(|l| l.current().is_none()) {
                            1.0_f32
                        } else {
                            0.0
                        }
                    })
                    .on_load(move |_: &Size<DevicePixels>| ui.image_ready(id, true))
                    .on_error(move |e: &str| {
                        eprintln!("NSH image: {e}");
                        ui.image_ready(id, false)
                    })
            },
        ))
        .child(when(
            move || ui.slow_load.get() && ui.has_picture(),
            move || {
                view()
                    .absolute()
                    .top(px(12.))
                    .self_center()
                    .rounded(px(9.))
                    .px(px(12.))
                    .py(px(7.))
                    .bg(rgb(BAR))
                    .pointer_events(PointerEvents::None)
                    .child(
                        text(move || {
                            format!("{} {}", tr("正在打开", "Opening"), filename(&ui.file.get()))
                        })
                        .text_size(px(12.))
                        .text_color(rgb(DIM))
                        .number_of_lines(1),
                    )
            },
        ))
        .child(when(
            move || !ui.photo_error.get().is_empty() || (!ui.has_picture() && ui.slow_load.get()),
            move || {
                view()
                    .items_center()
                    .gap(px(12.))
                    .child(when(
                        move || !ui.photo_error.get().is_empty(),
                        || icon("exclamationmark.triangle", 36.),
                    ))
                    .child(
                        text(move || {
                            if ui.photo_error.get().is_empty() {
                                tr("正在打开…", "Opening…").to_string()
                            } else {
                                ui.photo_error.get()
                            }
                        })
                        .text_size(px(14.))
                        .text_color(rgb(DIM)),
                    )
            },
        ))
        .child(when(
            move || ui.panel.get() == Panel::Edit && ui.loaded() && ui.cropping.get(),
            move || crop_overlay(ui),
        ))
}

fn crop_overlay(ui: Viewer) -> impl IntoElement {
    let r = computed(move || ui.frame().region(ui.crop.get(), ui.size.get()));
    let left = move || px(r.get().x);
    let top = move || px(r.get().y);
    let width = move || px(r.get().w);
    let height = move || px(r.get().h);
    let right = move || px(r.get().x + r.get().w);
    let bottom = move || px(r.get().y + r.get().h);
    let shade = || view().absolute().bg(rgba(0x060709a8));
    let mut outline = view()
        .absolute()
        .left(left)
        .top(top)
        .w(width)
        .h(height)
        .border(px(1.))
        .border_color(rgb(0xffffff));
    for i in [1., 2.] {
        outline = outline
            .child(
                view()
                    .absolute()
                    .left(move || px(r.get().w * i / 3.))
                    .h_full()
                    .w(px(1.))
                    .bg(rgba(0xffffff70)),
            )
            .child(
                view()
                    .absolute()
                    .top(move || px(r.get().h * i / 3.))
                    .w_full()
                    .h(px(1.))
                    .bg(rgba(0xffffff70)),
            );
    }
    for (a, b) in [
        (0., 0.),
        (1., 0.),
        (0., 1.),
        (1., 1.),
        (0.5, 0.),
        (0.5, 1.),
        (0., 0.5),
        (1., 0.5),
    ] {
        outline = outline.child(
            view()
                .absolute()
                .left(move || px(r.get().w * a - 5.))
                .top(move || px(r.get().h * b - 5.))
                .w(px(9.))
                .h(px(9.))
                .rounded(px(3.))
                .bg(rgb(0xffffff))
                .shadow_sm(),
        );
    }
    view()
        .absolute()
        .inset(px(0.))
        .pointer_events(PointerEvents::None)
        .child(shade().top(px(0.)).left(px(0.)).w_full().h(top))
        .child(shade().left(px(0.)).top(bottom).bottom(px(0.)).w_full())
        .child(shade().top(top).h(height).left(px(0.)).w(left))
        .child(shade().top(top).h(height).left(right).right(px(0.)))
        .child(outline)
}

fn option(
    label: &'static str,
    selected: impl Fn() -> bool + 'static,
    action: impl Fn() + 'static,
) -> impl IntoElement {
    button()
        .h(px(30.))
        .flex_1()
        .rounded(px(7.))
        .items_center()
        .justify_center()
        .bg(rgb(SOFT))
        .selected(selected)
        .selected_style(|s| s.bg(AdaptiveColor::rgb(0xcce3ff, BLUE)))
        .hover(|s| s.opacity(0.85))
        .on_press(action)
        .child(
            text(label)
                .number_of_lines(1)
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(12.))
                .text_color(rgb(FG)),
        )
}
fn dimension(ui: Viewer, wide: bool) -> impl IntoElement {
    let key = if wide { tr("宽", "W") } else { tr("高", "H") };
    let value = if wide { ui.width } else { ui.height };
    view()
        .flex_row()
        .flex_1()
        .items_center()
        .gap(px(6.))
        .bg(rgb(BASE))
        .rounded(px(8.))
        .px(px(9.))
        .h(px(34.))
        .child(text(key).text_color(rgb(DIM)).text_size(px(12.)))
        .child(
            input()
                .flex_1()
                .h(px(30.))
                .text_color(rgb(FG))
                .text_size(px(14.))
                .label(key)
                .value(move || value.get())
                .on_change(move |s: &str| ui.set_dimension(wide, s)),
        )
}
fn editor(ui: Viewer) -> impl IntoElement {
    let mut ratios = view().flex_row().gap(px(4.));
    for (name, ratio) in [
        (tr("整张", "Full"), (0, 0)),
        ("1:1", (1, 1)),
        ("4:3", (4, 3)),
        ("16:9", (16, 9)),
        ("3:4", (3, 4)),
    ] {
        ratios = ratios.child(option(
            name,
            move || {
                ui.crop.get() == centered(ui.size.get(), ratio)
                    && (ratio.0 == 0 || ui.crop.get() != centered(ui.size.get(), (0, 0)))
            },
            move || {
                ui.edit(true);
                ui.set_crop(centered(ui.size.get_untracked(), ratio))
            },
        ));
    }
    let mut formats = view().flex_row().gap(px(5.));
    for (name, format) in [
        ("PNG", Format::Png),
        ("JPEG", Format::Jpeg),
        ("HEIC", Format::Heic),
        ("TIFF", Format::Tiff),
    ] {
        formats = formats.child(option(
            name,
            move || ui.format.get() == format,
            move || ui.format.set(format),
        ));
    }
    let mut scales = view().flex_row().gap(px(5.));
    for (name, percent) in [("25%", 25), ("50%", 50), ("75%", 75), ("100%", 100)] {
        scales = scales.child(option(
            name,
            move || {
                let [_, _, w, h] = ui.crop.get();
                ui.destination_size()
                    == Some((proportional(w, 100, percent), proportional(h, 100, percent)))
            },
            move || ui.percent(percent),
        ));
    }
    let line = || view().h(px(1.)).my(px(5.)).bg(rgb(LINE));
    view()
        .w(px(290.))
        .flex_shrink_0()
        .bg(rgb(BAR))
        .p(px(17.))
        .gap(px(12.))
        .child(panel_title(tr("编辑与导出", "Edit and Export"), ui))
        .child(
            scroll().flex_1().child(
                view()
                    .gap(px(11.))
                    .pb(px(12.))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(label(tr("裁剪", "Crop")))
                            .child(
                                text(move || {
                                    let [_, _, w, h] = ui.crop.get();
                                    format!("{w} × {h}")
                                })
                                .tabular_nums()
                                .text_size(px(12.))
                                .text_color(rgb(DIM)),
                            ),
                    )
                    .child(
                        when(
                            move || ui.cropping.get(),
                            move || {
                                text(tr(
                                    "拖动框线调整范围，拖动框内移动选区。",
                                    "Drag an edge to resize the crop or drag inside to move it.",
                                ))
                                .text_size(px(12.))
                                .text_color(rgb(DIM))
                            },
                        )
                        .otherwise(move || {
                            action(
                                tr("在图上框选", "Select Crop Area"),
                                "crop",
                                false,
                                move || ui.edit(true),
                            )
                        }),
                    )
                    .child(ratios)
                    .child(line())
                    .child(label(tr("输出尺寸（像素）", "Output Size (pixels)")))
                    .child(
                        view()
                            .flex_row()
                            .gap(px(6.))
                            .items_center()
                            .child(dimension(ui, true))
                            .child(toggle(
                                "link",
                                tr("锁定宽高比", "Lock Aspect Ratio"),
                                move || ui.linked.get(),
                                move || {
                                    ui.linked.set(!ui.linked.get_untracked());
                                    if ui.linked.get_untracked() {
                                        ui.set_dimension(true, &ui.width.get_untracked())
                                    }
                                },
                            ))
                            .child(dimension(ui, false)),
                    )
                    .child(scales)
                    .child(when(
                        move || ui.destination_size().is_none(),
                        || {
                            text(tr(
                                "宽高需为 1 至 65535，总像素不超过 1.2 亿。",
                                "Use 1–65,535 pixels per side and up to 120 megapixels in total.",
                            ))
                            .text_color(rgb(0xffac84))
                            .text_size(px(12.))
                        },
                    ))
                    .child(line())
                    .child(label(tr("图片格式", "Image Format")))
                    .child(formats)
                    .child(when(
                        move || matches!(ui.format.get(), Format::Jpeg | Format::Heic),
                        move || {
                            view()
                                .gap(px(6.))
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(5.))
                                        .child(
                                            text(tr("质量", "Quality"))
                                                .text_size(px(13.))
                                                .text_color(rgb(FG))
                                                .flex_1(),
                                        )
                                        .child(glyph(
                                            "minus",
                                            tr("降低质量", "Decrease Quality"),
                                            move || {
                                                ui.quality.set(
                                                    ui.quality
                                                        .get_untracked()
                                                        .saturating_sub(5)
                                                        .max(1),
                                                )
                                            },
                                        ))
                                        .child(
                                            text(move || format!("{}%", ui.quality.get()))
                                                .w(px(44.))
                                                .text_size(px(13.))
                                                .text_center()
                                                .tabular_nums()
                                                .text_color(rgb(FG)),
                                        )
                                        .child(glyph(
                                            "plus",
                                            tr("提高质量", "Increase Quality"),
                                            move || {
                                                ui.quality
                                                    .set((ui.quality.get_untracked() + 5).min(100))
                                            },
                                        )),
                                )
                                .child(
                                    text(tr(
                                        "透明区域将填充为白色。",
                                        "Transparent areas will be filled with white.",
                                    ))
                                    .text_size(px(12.))
                                    .text_color(rgb(DIM)),
                                )
                        },
                    ))
                    .child(
                        text(tr(
                            "导出静态副本，不修改原图。",
                            "Export a still copy and keep the original unchanged.",
                        ))
                        .text_size(px(12.))
                        .text_color(rgb(DIM)),
                    ),
            ),
        )
        .child(
            view()
                .flex_row()
                .gap(px(8.))
                .items_center()
                .child(action(tr("取消", "Cancel"), "", false, move || {
                    ui.close_panel()
                }))
                .child(
                    button()
                        .flex_1()
                        .h(px(35.))
                        .bg(rgb(BLUE))
                        .items_center()
                        .justify_center()
                        .rounded(px(9.))
                        .disabled(move || ui.saving.get() || ui.destination_size().is_none())
                        .disabled_style(|s| s.opacity(0.45))
                        .hover(|s| s.opacity(0.8))
                        .on_press(move || ui.save())
                        .child(
                            text(move || {
                                if ui.saving.get() {
                                    tr("正在导出…", "Exporting…")
                                } else {
                                    tr("导出副本…", "Export Copy…")
                                }
                            })
                            .text_color(rgb(0xffffff))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.)),
                        ),
                ),
        )
}

use super::*;
use crate::prefs::{INTERVALS, Language};
use nsh_core::platform::Appearance;

pub(super) fn sidebar(ui: Viewer, assoc: AssociationUi) -> impl IntoElement {
    let prefs = ui.prefs;
    let row = || view().flex_row().gap(px(5.));
    let line = || view().h(px(1.)).my(px(4.)).bg(rgb(LINE));
    let system = tr("系统", "System");
    let mut languages = row();
    for (name, value) in [
        (system, Language::System),
        ("中文", Language::Chinese),
        ("English", Language::English),
    ] {
        languages = languages.child(option(
            name,
            move || prefs.language.get() == value,
            move || prefs.language(value),
        ));
    }
    let mut themes = row();
    for (name, value) in [
        (system, Appearance::System),
        (tr("浅色", "Light"), Appearance::Light),
        (tr("深色", "Dark"), Appearance::Dark),
    ] {
        themes = themes.child(option(
            name,
            move || prefs.theme.get() == value,
            move || prefs.appearance(value),
        ));
    }
    let mut intervals = row();
    for (seconds, name) in INTERVALS.into_iter().zip([
        tr("2 秒", "2 s"),
        tr("3 秒", "3 s"),
        tr("5 秒", "5 s"),
        tr("10 秒", "10 s"),
    ]) {
        intervals = intervals.child(option(
            name,
            move || prefs.interval.get() == seconds,
            move || prefs.interval(seconds),
        ));
    }
    view()
        .w(px(310.))
        .p(px(18.))
        .flex_shrink_0()
        .gap(px(12.))
        .bg(rgb(BAR))
        .child(panel_title(tr("设置", "Settings"), ui))
        .child(
            scroll().flex_1().child(
                view()
                    .gap(px(11.))
                    .pb(px(10.))
                    .child(label("语言 / Language"))
                    .child(languages)
                    .child(label(tr("外观", "Appearance")))
                    .child(themes)
                    .child(label(tr("关闭窗口后", "After Closing the Window")))
                    .child(
                        row()
                            .child(option(
                                tr("快速重开", "Quick Reopen"),
                                move || prefs.fast_reopen.get(),
                                move || prefs.fast_reopen(true),
                            ))
                            .child(option(
                                tr("立即退出", "Quit Immediately"),
                                move || !prefs.fast_reopen.get(),
                                move || prefs.fast_reopen(false),
                            )),
                    )
                    .child(
                        text(tr(
                            "快速重开会释放图片，待命 5 分钟后退出。按 ⌘Q 可立即退出。",
                            "Quick Reopen releases photos and quits after 5 minutes. Press ⌘Q to quit now.",
                        ))
                        .text_size(px(12.))
                        .text_color(rgb(DIM)),
                    )
                    .child(line())
                    .child(label(tr("幻灯片间隔", "Slideshow Interval")))
                    .child(intervals)
                    .child(
                        row()
                            .child(option(
                                tr("循环播放", "Repeat"),
                                move || prefs.repeat.get(),
                                move || prefs.repeat(true),
                            ))
                            .child(option(
                                tr("播完停止", "Stop at End"),
                                move || !prefs.repeat.get(),
                                move || prefs.repeat(false),
                            )),
                    )
                    .child(
                        text(tr(
                            "按 P 播放或暂停，按 Esc 停止。",
                            "Press P to play or pause, Esc to stop.",
                        ))
                        .text_size(px(12.))
                        .text_color(rgb(DIM)),
                    )
                    .child(line())
                    .child(action(
                        tr("文件夹授权…", "Folder Access…"),
                        "folder.badge.gearshape",
                        false,
                        move || ui.toggle_folders(),
                    ))
                    .child(action(
                        tr("文件关联…", "File Associations…"),
                        "link",
                        false,
                        move || assoc.toggle(),
                    )),
            ),
        )
}

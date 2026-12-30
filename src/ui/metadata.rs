//! Only the open sidebar requests metadata. A new file cancels the old
//! resource task and discards late results, including a rapid A → B → A.
use super::*;
use crate::{
    metadata::{Section, read},
    prefs::tr,
};
use std::time::Duration;

pub(super) fn sidebar(ui: Viewer) -> impl IntoElement {
    let details = resource(
        move || {
            let file = ui.displayed_path();
            (!file.as_os_str().is_empty()).then_some(file)
        },
        |path, _| async move {
            // Don't compete with the foreground decoder during key repeats.
            nsh_core::element::timer(Duration::from_millis(55)).await;
            blocking(move || read(&path)).await.map_err(|_| ())
        },
    );
    view()
        .w(px(318.))
        .bg(rgb(BAR))
        .p(px(18.))
        .gap(px(12.))
        .flex_shrink_0()
        .child(panel_title(tr("图片信息", "Image Info"), ui))
        .child(dynamic(move || {
            // Resource retains the previous value during refresh and after
            // errors. Never show the previous photograph's GPS or EXIF.
            let note = if ui.displayed_path().as_os_str().is_empty() {
                tr("请先打开图片", "Open an image first")
            } else if details.loading() {
                tr("正在读取…", "Reading…")
            } else if details.error().is_some() {
                tr("无法读取图片信息", "Cannot read image info")
            } else if let Some(sections) = details.get() {
                return fields(sections).into_element();
            } else {
                ""
            };
            text(note)
                .text_size(px(13.))
                .text_color(rgb(DIM))
                .into_element()
        }))
}

fn fields(sections: Vec<Section>) -> impl IntoElement {
    let mut content = view().pr(px(7.)).gap(px(14.)).selectable(true);
    for section in sections {
        let mut group = view().gap(px(8.)).child(
            text(section.title)
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(SKY)),
        );
        for (key, value) in section.fields {
            group = group.child(
                view()
                    .flex_row()
                    .gap(px(7.))
                    .child(text(key).w(px(91.)).text_color(rgb(DIM)).text_size(px(12.)))
                    .child(text(value).flex_1().text_color(rgb(FG)).text_size(px(13.))),
            );
        }
        content = content.child(group.pb(px(13.)).border_b(px(1.)).border_color(rgb(LINE)));
    }
    scroll().flex_1().child(content)
}

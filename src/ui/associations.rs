//! The list only stages changes. A separate review step precedes any
//! NSWorkspace write. Never batch through a refusal or a closed panel.
use super::*;
use crate::association::{self, FORMATS, Handler};
use crate::prefs::tr;

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Reading,
    Select,
    Review,
    Applying,
}

fn candidates(apps: &[Handler], common: bool) -> u32 {
    FORMATS
        .iter()
        .zip(apps)
        .enumerate()
        .fold(0, |mask, (i, (fmt, app))| {
            let popular = matches!(
                fmt.uti,
                "public.jpeg"
                    | "public.png"
                    | "public.heic"
                    | "public.heif"
                    | "org.webmproject.webp"
            );
            if app.available && !app.ours && (!common || popular) {
                mask | (1 << i)
            } else {
                mask
            }
        })
}

fn chosen(mask: u32) -> impl Iterator<Item = usize> {
    (0..FORMATS.len()).filter(move |i| mask & (1 << i) != 0)
}

#[derive(Clone, Copy)]
pub(super) struct AssociationUi {
    ui: Viewer,
    apps: Signal<Vec<Handler>>,
    mask: Signal<u32>,
    stage: Signal<Stage>,
    status: Signal<String>,
}

impl AssociationUi {
    pub fn new(ui: Viewer) -> Self {
        Self {
            ui,
            apps: signal(vec![]),
            mask: signal(0),
            stage: signal(Stage::Select),
            status: signal(String::new()),
        }
    }
    pub fn toggle(self) {
        if self.ui.panel.get_untracked() == Panel::Associations {
            self.ui.close_panel();
            return;
        }
        self.ui.cropping.set(false);
        self.ui.begin_tool(Panel::Associations);
        if !matches!(self.stage.get_untracked(), Stage::Applying | Stage::Reading) {
            self.refresh();
        }
    }
    fn refresh(self) {
        self.stage.set(Stage::Reading);
        self.mask.set(0);
        self.status
            .set(tr("正在读取默认应用…", "Checking default apps…").into());
        self.ui.task(async move {
            let handlers = blocking(association::query).await.unwrap_or_default();
            let status = if handlers.len() != FORMATS.len() {
                tr(
                    "无法读取默认应用，请重试。",
                    "Couldn’t check default apps. Try again.",
                )
                .to_string()
            } else {
                let count = handlers.iter().filter(|a| a.ours).count();
                if crate::prefs::english() {
                    let formats = if count == 1 { "format" } else { "formats" };
                    format!("Kantu is the default for {count} {formats}. Unchecked formats won’t change.")
                } else {
                    format!("已关联 {count} 项 · 未勾选的格式保持不变")
                }
            };
            self.apps.set(handlers);
            self.status.set(status);
            self.stage.set(Stage::Select);
        });
    }
    fn apply(self) {
        if self.stage.get_untracked() != Stage::Review
            || self.ui.panel.get_untracked() != Panel::Associations
        {
            return;
        }
        let mask = self.mask.get_untracked() & candidates(&self.apps.get_untracked(), false);
        if mask == 0 {
            return;
        }
        self.stage.set(Stage::Applying);
        self.ui.task(async move {
            let mut error = None;
            for i in chosen(mask) {
                if self.ui.panel.get_untracked() != Panel::Associations {
                    break;
                }
                let name = FORMATS[i].label;
                self.status.set(if crate::prefs::english() {
                    format!("Setting the default for {name}. Confirm if macOS asks.")
                } else {
                    format!("正在设置 {name}，请留意系统确认窗口。")
                });
                if let Err(e) = association::set_default(i).await {
                    error = Some(format!("{name}  {e}"));
                    break;
                }
            }
            // Read back what the system accepted. A dismissed prompt and a
            // partial batch must never be presented as full success.
            let handlers = blocking(association::query).await.unwrap_or_default();
            let done = chosen(mask)
                .filter(|&i| handlers.get(i).is_some_and(|a| a.ours))
                .count();
            let total = mask.count_ones() as usize;
            let message = if handlers.len() != FORMATS.len() {
                tr(
                    "无法核对结果，请刷新后查看。",
                    "Couldn’t verify the changes. Click Refresh to check.",
                )
                .to_string()
            } else if done == total {
                if crate::prefs::english() {
                    if done == 1 {
                        "Kantu is now the default for one format.".to_string()
                    } else {
                        format!("Kantu is now the default for {done} formats.")
                    }
                } else {
                    format!("已将 {done} 项格式的默认应用设为「看图」。")
                }
            } else if let Some(err) = error {
                if crate::prefs::english() {
                    format!("Changed {done} of {total}. {err}")
                } else {
                    format!("已关联 {done}/{total} 项。{err}")
                }
            } else if crate::prefs::english() {
                format!("Changed {done} of {total}. Click Refresh to check the rest.")
            } else {
                format!("已关联 {done}/{total} 项，其余请刷新后核对。")
            };
            self.mask.set(0);
            self.apps.set(handlers);
            self.status.set(message.clone());
            self.stage.set(Stage::Select);
            if self.ui.panel.get_untracked() != Panel::Associations {
                self.ui.notice(message)
            }
        });
    }
    fn choose(self, index: usize) {
        let bit = 1u32 << index;
        if self.stage.get_untracked() == Stage::Select
            && candidates(&self.apps.get_untracked(), false) & bit != 0
        {
            self.mask.update(|v| *v ^= bit);
        }
    }
    fn row(self, i: usize) -> impl IntoElement {
        let name = FORMATS[i].label;
        let bit = 1u32 << i;
        let ours = move || self.apps.get().get(i).is_some_and(|h| h.ours);
        let checked = move || ours() || self.mask.get() & bit != 0;
        let app = move || {
            self.apps.get().get(i).map_or_else(
                || "—".into(),
                |h| {
                    if !h.available {
                        tr("系统不支持", "Unsupported").to_string()
                    } else if h.ours {
                        tr("看图", "Kantu").to_string()
                    } else {
                        h.name.clone()
                    }
                },
            )
        };
        button()
            .flex_row()
            .h(px(33.))
            .flex_shrink_0()
            .items_center()
            .gap(px(9.))
            .px(px(8.))
            .rounded(px(7.))
            .accessibility_label(move || {
                let description = if crate::prefs::english() {
                    format!("{name}, current default app is {}", app())
                } else {
                    format!("{name}，当前默认应用 {}", app())
                };
                Some(description.into())
            })
            .disabled(move || {
                self.stage.get() != Stage::Select || candidates(&self.apps.get(), false) & bit == 0
            })
            .hover(|s| s.bg(rgb(SOFT)))
            .selected(checked)
            .on_press(move || self.choose(i))
            .child(
                view()
                    .w(px(16.))
                    .h(px(16.))
                    .rounded(px(5.))
                    .bg(move || {
                        rgb(if ours() {
                            0x396555
                        } else if checked() {
                            BLUE
                        } else {
                            SOFT
                        })
                    })
                    .items_center()
                    .justify_center()
                    .child(
                        text(move || if checked() { "✓" } else { "" })
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(12.))
                            .text_color(rgb(0xffffff)),
                    ),
            )
            .child(
                view().flex_1().child(
                    text(name)
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(13.))
                        .text_color(rgb(FG)),
                ),
            )
            .child(
                text(app)
                    .number_of_lines(1)
                    .max_w(px(128.))
                    .text_size(px(12.))
                    .text_color(move || rgb(if ours() { 0x87dbbb } else { DIM })),
            )
    }
    fn select_page(self) -> impl IntoElement {
        let mut list = view().gap(px(1.)).pr(px(6.));
        for i in 0..FORMATS.len() {
            list = list.child(self.row(i));
        }
        let preset = move |title: &'static str, common: Option<bool>| {
            button()
                .h(px(28.))
                .flex_1()
                .rounded(px(7.))
                .bg(rgb(SOFT))
                .items_center()
                .justify_center()
                .hover(|s| s.opacity(0.8))
                .disabled(move || self.stage.get() != Stage::Select)
                .on_press(move || {
                    self.mask
                        .set(common.map_or(0, |c| candidates(&self.apps.get_untracked(), c)))
                })
                .child(text(title).text_color(rgb(FG)).text_size(px(12.)))
        };
        view()
            .flex_1()
            .gap(px(10.))
            .child(
                text(tr(
                    "勾选要用「看图」打开的图片格式。",
                    "Choose which formats open in Kantu.",
                ))
                .text_size(px(13.))
                .text_color(rgb(DIM)),
            )
            .child(
                view()
                    .flex_row()
                    .gap(px(6.))
                    .items_center()
                    .child(preset(tr("选常用", "Common"), Some(true)))
                    .child(preset(tr("全选", "Select All"), Some(false)))
                    .child(preset(tr("清空", "Clear"), None))
                    .child(
                        button()
                            .w(px(52.))
                            .h(px(28.))
                            .items_center()
                            .justify_center()
                            .disabled(move || self.stage.get() != Stage::Select)
                            .on_press(move || self.refresh())
                            .child(
                                text(tr("刷新", "Refresh"))
                                    .text_color(rgb(SKY))
                                    .text_size(px(12.)),
                            ),
                    ),
            )
            .child(
                view()
                    .flex_row()
                    .justify_between()
                    .px(px(9.))
                    .child(
                        text(tr("文件格式", "Format"))
                            .text_size(px(11.))
                            .text_color(rgb(DIM)),
                    )
                    .child(
                        text(tr("当前默认应用", "Default App"))
                            .text_size(px(11.))
                            .text_color(rgb(DIM)),
                    ),
            )
            .child(scroll().flex_1().child(list))
            .child(
                text(move || self.status.get())
                    .text_color(rgb(DIM))
                    .text_size(px(12.))
                    .number_of_lines(3),
            )
            .child(
                button()
                    .h(px(36.))
                    .items_center()
                    .justify_center()
                    .rounded(px(9.))
                    .bg(rgb(BLUE))
                    .hover(|s| s.opacity(0.85))
                    .disabled_style(|s| s.opacity(0.45))
                    .disabled(move || self.mask.get() == 0 || self.stage.get() != Stage::Select)
                    .on_press(move || self.stage.set(Stage::Review))
                    .child(
                        text(move || match self.mask.get().count_ones() {
                            0 => tr("设为默认应用", "Set as Default").to_string(),
                            n if crate::prefs::english() => format!("Set as Default ({n})…"),
                            n => format!("设为默认应用（{n} 项）…"),
                        })
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(0xffffff)),
                    ),
            )
    }
    fn review_page(self) -> impl IntoElement {
        let mut list = view().gap(px(3.));
        for i in chosen(self.mask.get_untracked()) {
            list = list.child(self.row(i));
        }
        let explanation = tr(
            "访达中双击这些文件时会打开「看图」。macOS 可能逐项询问，取消后会停止处理剩余格式。",
            "These files will open in Kantu when you double-click them in Finder. macOS may ask about each format. Cancel to skip the rest.",
        );
        view()
            .flex_1()
            .gap(px(14.))
            .child(
                text(tr(
                    "将以下格式的默认应用改为「看图」？",
                    "Make Kantu the default app?",
                ))
                .text_size(px(14.))
                .text_color(rgb(FG))
                .font_weight(FontWeight::SEMIBOLD),
            )
            .child(text(explanation).text_size(px(13.)).text_color(rgb(DIM)))
            .child(
                text(tr("格式及当前默认应用", "Formats and Current Default Apps"))
                    .text_size(px(12.))
                    .text_color(rgb(DIM)),
            )
            .child(scroll().flex_1().child(list))
            .child(action(
                tr("确认更改", "Confirm Changes"),
                "link",
                true,
                move || self.apply(),
            ))
            .child(action(
                tr("返回选择", "Back to Selection"),
                "",
                false,
                move || self.stage.set(Stage::Select),
            ))
    }
    pub fn sidebar(self) -> impl IntoElement {
        view()
            .w(px(328.))
            .flex_shrink_0()
            .bg(rgb(BAR))
            .p(px(17.))
            .gap(px(13.))
            .child(panel_title(tr("文件关联", "File Associations"), self.ui))
            .child(
                when(
                    move || self.stage.get() == Stage::Review,
                    move || self.review_page(),
                )
                .otherwise(move || self.select_page()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_never_changes_an_existing_association_or_unavailable_type() {
        let mut list = vec![
            Handler {
                name: "其他应用".into(),
                ours: false,
                available: true
            };
            FORMATS.len()
        ];
        list[0].ours = true;
        list[1].available = false;
        let all = candidates(&list, false);
        assert_eq!(all & 3, 0);
        assert_eq!(chosen(all).count(), FORMATS.len() - 2);
        let common = candidates(&list, true);
        assert_eq!(common & !all, 0);
        assert!(chosen(common).any(|i| FORMATS[i].uti == "public.heic"));
        assert!(chosen(common).all(|i| FORMATS[i].uti != "com.adobe.raw-image"));
        assert_eq!(candidates(&[], false), 0);
    }
}

//! Paper preview in NSH. Both paths to output use the same settings and
//! point-based geometry, independent of the viewer zoom and Retina scale.
use super::*;
use crate::prefs::tr;
use crate::printing::{self, Mode, Paper, Settings};
use nsh_core::element::pick_save_path;
use nsh_core::file_dialog::{FileFilter, SaveDialog};

#[derive(Clone, Copy)]
pub(super) struct PrintUi {
    viewer: Viewer,
    settings: Signal<Settings>,
    dpi: Signal<f64>,
    busy: Signal<bool>,
    previous: Signal<Panel>,
}

fn defaults(landscape: bool) -> Settings {
    Settings {
        turns: 0,
        gray: false,
        mode: Mode::Fit,
        scale: 100,
        landscape,
        paper: Paper::A4,
        margin: 10,
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Layout {
    page: (f32, f32),
    margin: f32,
    image: (f32, f32),
    clipped: bool,
}
fn layout(s: Settings, pixels: (u32, u32), dpi: f64, view: (f32, f32)) -> Layout {
    let (pw, ph) = s.paper_points();
    let margin = s.margin as f64 * 72. / 25.4;
    let (dw, dh) = (pw - 2. * margin, ph - 2. * margin);
    let (w, h) = s.image_points(pixels, dpi, (dw, dh));
    let clipped = w > dw + 0.01 || h > dh + 0.01;
    let k = ((view.0 as f64 - 68.) / pw)
        .min((view.1 as f64 - 68.) / ph)
        .max(0.);
    let (iw, ih) = if s.turns % 2 == 1 { (h, w) } else { (w, h) };
    Layout {
        page: ((pw * k) as f32, (ph * k) as f32),
        margin: (margin * k) as f32,
        image: ((iw * k) as f32, (ih * k) as f32),
        clipped,
    }
}

impl PrintUi {
    pub fn new(viewer: Viewer) -> Self {
        Self {
            viewer,
            settings: signal(defaults(false)),
            dpi: signal(72.),
            busy: signal(false),
            previous: signal(Panel::None),
        }
    }
    pub fn open(self) {
        let ui = self.viewer;
        if !ui.loaded() || self.busy.get_untracked() {
            return;
        }
        if ui.panel.get_untracked() == Panel::Print {
            self.output(false);
            return;
        }
        let size = ui.size.get_untracked();
        self.previous.set(ui.panel.get_untracked());
        ui.begin_tool(Panel::Print);
        self.settings.set(defaults(size.0 > size.1));
        self.dpi.set(72.);
        let path = ui.file.get_untracked();
        ui.task(async move {
            let file = path.clone();
            let dpi = blocking(move || printing::dpi(&file)).await.unwrap_or(72.);
            if ui.file.get_untracked() == path {
                self.dpi.set(dpi)
            }
        });
    }
    pub fn back(self) {
        if !self.busy.get_untracked() {
            self.viewer.panel.set(self.previous.get_untracked())
        }
    }
    fn output(self, pdf: bool) {
        if self.busy.get_untracked() {
            return;
        }
        let ui = self.viewer;
        let file = ui.file.get_untracked();
        let settings = self.settings.get_untracked();
        self.busy.set(true);
        ui.task(async move {
            let result = if pdf {
                self.pdf(&file, settings).await
            } else {
                printing::show(&file, settings).await
            };
            self.busy.set(false);
            match result {
                Ok(true) if pdf => ui.notice(tr("已保存单页 PDF", "Saved the one-page PDF.")),
                Ok(true) => ui.notice(tr("已完成系统打印操作", "Print request completed.")),
                Err(e) => ui.notice(e),
                Ok(false) => {}
            }
        });
    }
    async fn pdf(self, file: &std::path::Path, s: Settings) -> Result<bool, String> {
        let name = file.file_stem().unwrap_or_default().to_string_lossy();
        let dialog = SaveDialog::new()
            .title(tr(
                "保存打印预览，请使用新文件名",
                "Save Print Preview Under a New Name",
            ))
            .button_label(tr("存储", "Save"))
            .directory(self.viewer.dir.get_untracked())
            .file_name(if crate::prefs::english() {
                format!("{name}-print.pdf")
            } else {
                format!("{name}-打印.pdf")
            })
            .filter(FileFilter::new("PDF", ["pdf"]));
        let Some(dest) = pick_save_path(dialog).await? else {
            return Ok(false);
        };
        if !dest
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
        {
            return Err(tr("请将文件扩展名设为 .pdf", "Use the .pdf extension.").into());
        }
        let file = file.to_owned();
        blocking(move || printing::pdf(&file, &dest, s))
            .await
            .map_err(|_| tr("无法创建 PDF", "Couldn’t create the PDF."))??;
        Ok(true)
    }
    fn preview(self) -> impl IntoElement {
        let ui = self.viewer;
        let s = self.settings;
        let bounds = signal((0., 0.));
        let frame = computed(move || layout(s.get(), ui.size.get(), self.dpi.get(), bounds.get()));
        let img = move |gray: bool| {
            image(move || ui.current_image())
                .absolute()
                .left(move || {
                    let m = frame.get();
                    px((m.page.0 - m.image.0) * 0.5 - m.margin)
                })
                .top(move || {
                    let m = frame.get();
                    px((m.page.1 - m.image.1) * 0.5 - m.margin)
                })
                .w(move || px(frame.get().image.0))
                .h(move || px(frame.get().image.1))
                .object_fit(ResizeMode::Contain)
                .origin_center()
                .rotate(move || nsh_core::geometry::deg(90. * s.get().turns as f32))
                .when(gray, |v| v.grayscale(1.))
        };
        view()
            .flex_1()
            .child(
                view()
                    .flex_1()
                    .overflow_hidden()
                    .items_center()
                    .justify_center()
                    .on_layout(move |b: &Bounds<Points>| {
                        bounds.set((b.size.width.0, b.size.height.0))
                    })
                    .child(
                        view()
                            .w(move || px(frame.get().page.0))
                            .h(move || px(frame.get().page.1))
                            .bg(rgb(0xffffff))
                            .shadow_lg()
                            .child(
                                view()
                                    .absolute()
                                    .inset(move || px(frame.get().margin))
                                    .overflow_hidden()
                                    .child(
                                        when(move || s.get().gray, move || img(true))
                                            .otherwise(move || img(false)),
                                    ),
                            ),
                    ),
            )
            .child(
                view().h(px(40.)).items_center().child(
                    text(move || {
                        let (w, h) = s.get().paper_points();
                        let page = tr("第 1 页，共 1 页", "Page 1 of 1");
                        let content = if frame.get().clipped {
                            tr("超出部分将被裁切", "Edges will be cropped")
                        } else {
                            tr("完整图片", "Entire image")
                        };
                        format!(
                            "{page}     ·     {:.1} × {:.1} mm     ·     {content}",
                            w * 25.4 / 72.,
                            h * 25.4 / 72.,
                        )
                    })
                    .text_size(px(12.))
                    .text_color(rgb(DIM))
                    .tabular_nums(),
                ),
            )
    }

    fn stepper(self, margin: bool) -> impl IntoElement {
        let s = self.settings;
        let change = move |by: i32| {
            s.update(|v| {
                if margin {
                    v.margin = v.margin.saturating_add_signed(by).min(40)
                } else {
                    v.scale = v.scale.saturating_add_signed(by * 5).clamp(10, 400)
                }
            })
        };
        view()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .child(view().flex_1().child(label(if margin {
                tr("页边距", "Margins")
            } else {
                tr("缩放比例", "Scale")
            })))
            .child(glyph(
                "minus",
                if margin {
                    tr("减少 1 mm", "Reduce margins by 1 mm")
                } else {
                    tr("缩小 5%", "Zoom out 5%")
                },
                move || change(-1),
            ))
            .child(
                text(move || {
                    if margin {
                        format!("{} mm", s.get().margin)
                    } else {
                        format!("{}%", s.get().scale)
                    }
                })
                .text_color(rgb(FG))
                .tabular_nums()
                .w(px(62.))
                .text_center()
                .text_size(px(13.)),
            )
            .child(glyph(
                "plus",
                if margin {
                    tr("增加 1 mm", "Increase margins by 1 mm")
                } else {
                    tr("放大 5%", "Zoom in 5%")
                },
                move || change(1),
            ))
    }
    fn sidebar(self) -> impl IntoElement {
        let s = self.settings;
        let mut paper = view().flex_row().gap(px(5.));
        for (title, size) in [
            ("A4", Paper::A4),
            ("A3", Paper::A3),
            ("Letter", Paper::Letter),
            ("4 × 6″", Paper::Photo),
        ] {
            paper = paper.child(option(
                title,
                move || s.get().paper == size,
                move || s.update(|v| v.paper = size),
            ));
        }
        let pair = move |first: &'static str, a, second: &'static str, b| {
            view()
                .flex_row()
                .gap(px(5.))
                .child(option(
                    first,
                    move || s.get().mode == a,
                    move || s.update(|v| v.mode = a),
                ))
                .child(option(
                    second,
                    move || s.get().mode == b,
                    move || s.update(|v| v.mode = b),
                ))
        };
        let segment = move |a: &'static str, b: &'static str, color: bool| {
            let selected = move || {
                if color {
                    s.get().gray
                } else {
                    s.get().landscape
                }
            };
            let set = move |val| {
                s.update(|v| {
                    if color {
                        v.gray = val
                    } else {
                        v.landscape = val
                    }
                })
            };
            view()
                .flex_row()
                .gap(px(5.))
                .child(option(a, move || !selected(), move || set(false)))
                .child(option(b, selected, move || set(true)))
        };
        let line = || view().h(px(1.)).bg(rgb(LINE)).my(px(3.));
        view()
            .w(px(294.))
            .flex_shrink_0()
            .bg(rgb(BAR))
            .p(px(18.))
            .gap(px(12.))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        text(tr("打印设置", "Print Settings"))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.))
                            .text_color(rgb(FG)),
                    )
                    .child(glyph("xmark", tr("关闭打印预览  Esc", "Close print preview  Esc"), move || {
                        self.back()
                    })),
            )
            .child(
                scroll().flex_1().child(
                    view()
                        .gap(px(10.))
                        .pb(px(12.))
                        .child(label(tr("纸张", "Paper Size")))
                        .child(paper)
                        .child(segment(tr("纵向", "Portrait"), tr("横向", "Landscape"), false))
                        .child(line())
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(7.))
                                .child(view().flex_1().child(label(tr("旋转图片", "Rotate Image"))))
                                .child(glyph(
                                    "arrow.counterclockwise",
                                    tr("向左旋转 90°", "Rotate left 90°"),
                                    move || s.update(|v| v.turns = (v.turns + 3) % 4),
                                ))
                                .child(
                                    text(move || format!("{}°", s.get().turns as u32 * 90))
                                        .w(px(50.))
                                        .tabular_nums()
                                        .text_center()
                                        .text_color(rgb(FG))
                                        .text_size(px(13.)),
                                )
                                .child(glyph("arrow.clockwise", tr("向右旋转 90°", "Rotate right 90°"), move || {
                                    s.update(|v| v.turns = (v.turns + 1) % 4)
                                })),
                        )
                        .child(segment(tr("彩色", "Color"), tr("黑白", "Black & White"), true))
                        .child(line())
                        .child(label(tr("图片大小", "Image Size")))
                        .child(pair(tr("适合纸张", "Fit to Page"), Mode::Fit, tr("填满纸张", "Fill Page"), Mode::Fill))
                        .child(pair(tr("实际大小", "Actual Size"), Mode::Actual, tr("自定义比例", "Custom Scale"), Mode::Custom))
                        .child(when(
                            move || s.get().mode == Mode::Custom,
                            move || self.stepper(false),
                        ))
                        .child(self.stepper(true))
                        .child(
                            text(move || {
                                if matches!(s.get().mode, Mode::Actual | Mode::Custom) {
                                    if crate::prefs::english() {
                                        format!("Scaled using {:.0} dpi.", self.dpi.get())
                                    } else {
                                        format!("原图分辨率按 {:.0} dpi 计算。", self.dpi.get())
                                    }
                                } else {
                                    "".to_string()
                                }
                            })
                            .text_size(px(12.))
                            .text_color(rgb(DIM)),
                        )
                        .child(
                            text(tr("在系统打印面板中选择打印机和份数。实际页边距受打印机限制。", "Choose the printer and number of copies in the print dialog. Your printer may require larger margins."))
                                .text_size(px(12.))
                                .text_color(rgb(DIM)),
                        ),
                ),
            )
            .child(
                view()
                    .flex_row()
                    .gap(px(8.))
                    .child(
                        button()
                            .flex_1()
                            .h(px(35.))
                            .items_center()
                            .justify_center()
                            .rounded(px(8.))
                            .bg(rgb(SOFT))
                            .disabled(move || self.busy.get())
                            .disabled_style(|s| s.opacity(0.55))
                            .hover(|s| s.opacity(0.8))
                            .on_press(move || self.output(true))
                            .child(label(tr("存为 PDF…", "Save as PDF…"))),
                    )
                    .child(
                        button()
                            .flex_1()
                            .h(px(35.))
                            .items_center()
                            .justify_center()
                            .rounded(px(8.))
                            .bg(rgb(BLUE))
                            .disabled(move || self.busy.get())
                            .disabled_style(|s| s.opacity(0.55))
                            .hover(|s| s.opacity(0.8))
                            .on_press(move || self.output(false))
                            .child(
                                text(move || {
                                    if self.busy.get() {
                                        tr("处理中…", "Working…")
                                    } else {
                                        tr("打印…", "Print…")
                                    }
                                })
                                .text_color(rgb(0xffffff))
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD),
                            ),
                    ),
            )
    }
    pub fn page(self) -> impl IntoElement {
        view()
            .flex_1()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .h(px(56.))
                    .pl(px(88.))
                    .pr(px(18.))
                    .gap(px(14.))
                    .bg(rgb(BAR))
                    .window_drag(true)
                    .child(label(tr("打印预览", "Print Preview")))
                    .child(
                        text(move || filename(&self.viewer.file.get()))
                            .flex_1()
                            .number_of_lines(1)
                            .text_color(rgb(DIM))
                            .text_size(px(13.)),
                    )
                    .child(when(
                        move || self.previous.get() == Panel::Edit,
                        || {
                            text(tr(
                                "预览原图，未应用导出设置",
                                "Original image without export settings",
                            ))
                            .text_color(rgb(DIM))
                            .text_size(px(12.))
                        },
                    ))
                    .child(action(
                        tr("返回", "Back"),
                        "chevron.left",
                        false,
                        move || self.back(),
                    )),
            )
            .child(
                view()
                    .flex_1()
                    .flex_row()
                    .child(self.preview())
                    .child(self.sidebar()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rotate_and_fill() {
        let mut settings = defaults(false);
        let portrait = layout(settings, (1600, 900), 144., (1100., 700.));
        assert!(portrait.page.0 < portrait.page.1);
        assert!(portrait.image.0 > portrait.image.1);
        assert!(!portrait.clipped);
        settings.turns = 1;
        let rotated = layout(settings, (1600, 900), 144., (1100., 700.));
        assert!(rotated.image.0 > portrait.image.0);
        assert!(!rotated.clipped);
        settings.mode = Mode::Fill;
        assert!(layout(settings, (1600, 900), 144., (1100., 700.)).clipped);
    }
}

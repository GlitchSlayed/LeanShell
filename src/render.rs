//! Draws with Direct2D and DirectWrite in device-independent pixels (DIPs).
//! The render target's DPI controls scaling.

use leanshell_ui_d2d::ellipsized;
use std::collections::HashMap;
use std::sync::Arc;

use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows::core::{Interface, PCWSTR, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::indexer::IconPixels;
use crate::search::{Kind, ResultItem};
use crate::surface::nav::{self, Rect};
use crate::surface::{Input, Widget};
use crate::theme::Palette;

use layout::{HINT_W, ICON, ICON_X, INPUT_H, INPUT_TEXT_X, PAD, ROW_H, TEXT_X, WIDTH, input_top, row_top};
pub use leanshell_render::layout::{self, surface_origin, surface_width};
use leanshell_render::text::{
    LayoutSlot, align_rows, compose, encode_label, file_tag, file_tag_size, initial, write_hint,
};

pub struct Frame<'a> {
    pub palette: &'a Palette,
    pub text: &'a str,
    /// UTF-16 offsets into `text`.
    pub caret: u32,
    pub anchor: u32,
    pub caret_visible: bool,
    pub placeholder: &'a str,
    /// The open list's name, shown before the query, as in "Wi-Fi ›".
    pub chip: Option<&'a str>,
    pub results: &'a [ResultItem],
    pub selected: usize,
    pub scroll: usize,
    pub rows: usize,
    pub icons: &'a HashMap<String, Arc<IconPixels>>,
    /// Drawn instead of the results while a surface is open.
    pub surface: Option<SurfaceFrame<'a>>,
    /// The query box is at the bottom and results stack upward.
    pub bottom: bool,
    pub opacity: f32,
    pub dock_opacity: f32,
    pub shared: bool,
    pub radius: f32,
    pub content_size: Option<(f32, f32)>,
}

pub struct SurfaceFrame<'a> {
    pub widgets: &'a [Widget],
    /// From `nav::layout`, relative to the surface's top-left corner.
    pub rects: &'a [Rect],
    pub focus: usize,
    /// The cursor inside the focused widget, such as an output device.
    pub stop: usize,
    pub scroll: f32,
    pub rows: usize,
}

struct Formats {
    query: IDWriteTextFormat,
    title: IDWriteTextFormat,
    subtitle: IDWriteTextFormat,
    hint: IDWriteTextFormat,
    glyph: IDWriteTextFormat,
    search_glyph: IDWriteTextFormat,
    letter: IDWriteTextFormat,
    value: IDWriteTextFormat,
    small: IDWriteTextFormat,
}

struct Target {
    rt: ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
    accent: ID2D1SolidColorBrush,
    matched: ID2D1SolidColorBrush,
    bitmaps: HashMap<String, ID2D1Bitmap>,
    query_layout: LayoutSlot<IDWriteTextLayout>,
    chip_layout: LayoutSlot<IDWriteTextLayout>,
    first_title: usize,
    titles: Vec<LayoutSlot<IDWriteTextLayout>>,
    file_tags: Vec<LayoutSlot<Option<IDWriteTextLayout>>>,
    // Per-target scratch. Most frames fit without growing either buffer.
    wide: Vec<u16>,
    label: String,
}

pub struct Renderer {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    formats: Formats,
    target: Option<Target>,
    dpi: f32,
    input_scroll: f32,
}

impl Renderer {
    pub fn new() -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let fonts = Fonts::installed(&dwrite);
            let (ui, icons) = (fonts.text, fonts.icons);
            let formats = Formats {
                query: text_format(&dwrite, fonts.display, 20.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                title: ellipsized(&dwrite, text_format(&dwrite, ui, 14.5, DWRITE_FONT_WEIGHT_NORMAL)?)?,
                subtitle: ellipsized(&dwrite, text_format(&dwrite, ui, 12.0, DWRITE_FONT_WEIGHT_NORMAL)?)?,
                hint: text_format(&dwrite, ui, 12.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                glyph: text_format(&dwrite, icons, 16.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                search_glyph: text_format(&dwrite, icons, 17.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                letter: text_format(&dwrite, ui, 15.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
                value: text_format(&dwrite, fonts.display, 22.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
                small: ellipsized(&dwrite, text_format(&dwrite, ui, 12.0, DWRITE_FONT_WEIGHT_NORMAL)?)?,
            };
            formats.small.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            formats.hint.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
            for format in [&formats.glyph, &formats.search_glyph, &formats.letter] {
                format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            }
            Ok(Self {
                d2d,
                dwrite,
                formats,
                target: None,
                dpi: 96.0,
                input_scroll: 0.0,
            })
        }
    }

    pub fn set_dpi(&mut self, dpi: u32) {
        self.dpi = dpi as f32;
        if let Some(t) = &self.target {
            unsafe { t.rt.SetDpi(self.dpi, self.dpi) };
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if let Some(t) = &self.target {
            unsafe {
                let size = t.rt.GetPixelSize();
                if size.width != width || size.height != height {
                    let _ = t.rt.Resize(&D2D_SIZE_U { width, height });
                }
            }
        }
    }

    pub fn remove_icon(&mut self, key: &str) {
        if let Some(target) = &mut self.target {
            target.bitmaps.remove(key);
        }
    }

    pub fn draw(
        &mut self,
        hwnd: HWND,
        frame: &Frame,
        dock: impl FnOnce(&ID2D1HwndRenderTarget) -> Result<()>,
    ) -> Result<()> {
        if self.target.is_none() {
            self.target = Some(self.create_target(hwnd)?);
        }
        let target = self.target.as_mut().unwrap();
        // Direct2D requires EndDraw after BeginDraw even if drawing fails.
        let rt = target.rt.clone();
        let result = unsafe {
            rt.BeginDraw();
            if frame.shared {
                crate::theme::paint_background(&rt, &target.brush, frame.palette, frame.radius);
            } else {
                rt.Clear(Some(&frame.palette.background));
            }
            let size = rt.GetSize();
            let (width, height) = frame.content_size.unwrap_or((size.width, size.height));
            let (x, y) = crate::morph::content_offset(size.width, size.height, width, height);
            let layer = |opacity| D2D1_LAYER_PARAMETERS {
                contentBounds: rect(-10000., -10000., 10000., 10000.),
                opacity,
                maskTransform: Matrix3x2::identity(),
                ..Default::default()
            };
            if frame.dock_opacity > 0.0 && frame.dock_opacity < 1.0 {
                rt.PushLayer(&layer(frame.dock_opacity), None);
            }
            let dock_result = if frame.dock_opacity > 0.0 { dock(&rt) } else { Ok(()) };
            if frame.dock_opacity > 0.0 && frame.dock_opacity < 1.0 {
                rt.PopLayer();
            }
            if frame.opacity > 0.0 && frame.opacity < 1.0 {
                rt.PushLayer(&layer(frame.opacity), None);
            }
            rt.SetTransform(&Matrix3x2::translation(x, y));
            let drawn = if frame.opacity > 0.0 {
                draw_frame(&self.dwrite, &self.formats, target, &mut self.input_scroll, frame).and_then(|()| {
                    match &frame.surface {
                        Some(surface) => draw_surface(&self.formats, target, frame, surface),
                        None => Ok(()),
                    }
                })
            } else {
                Ok(())
            };
            rt.SetTransform(&Matrix3x2::identity());
            if frame.opacity > 0.0 && frame.opacity < 1.0 {
                rt.PopLayer();
            }
            let ended = {
                let _span = crate::util::perf::Span::new("present");
                rt.EndDraw(None, None)
            };
            if ended.is_ok() && drawn.is_ok() && frame.opacity > 0.0 {
                crate::util::perf::present();
            }
            dock_result.and(drawn).and(ended)
        };
        if let Err(e) = &result
            && e.code() == D2DERR_RECREATE_TARGET
        {
            self.target = None;
            return Ok(());
        }
        result
    }

    fn create_target(&self, hwnd: HWND) -> Result<Target> {
        unsafe {
            let mut rc = RECT::default();
            GetClientRect(hwnd, &mut rc)?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                // At this window size, software rendering takes about 1 ms per frame.
                // Avoiding the GPU driver saves about 30 MB of private memory.
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U {
                    width: rc.right as u32,
                    height: rc.bottom as u32,
                },
                presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
            };
            let rt = self.d2d.CreateHwndRenderTarget(&props, &hwnd_props)?;
            rt.SetDpi(self.dpi, self.dpi);
            // Use grayscale text antialiasing because ClearType needs an opaque background.
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let white = D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 1.0,
            };
            Ok(Target {
                brush: rt.CreateSolidColorBrush(&white, None)?,
                accent: rt.CreateSolidColorBrush(&white, None)?,
                matched: rt.CreateSolidColorBrush(&white, None)?,
                bitmaps: HashMap::new(),
                query_layout: LayoutSlot::default(),
                chip_layout: LayoutSlot::default(),
                first_title: 0,
                titles: Vec::new(),
                file_tags: Vec::new(),
                wide: Vec::with_capacity(512),
                label: String::with_capacity(128),
                rt,
            })
        }
    }
}

unsafe fn text_format(
    dw: &IDWriteFactory,
    family: PCWSTR,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
) -> Result<IDWriteTextFormat> {
    unsafe {
        let format = dw.CreateTextFormat(
            family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("en-us"),
        )?;
        format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        Ok(format)
    }
}

/// The font families LeanShell draws with. Windows 10 lacks the Windows 11 fonts,
/// and without an icon font every glyph draws as a box, so each falls back to
/// its Windows 10 counterpart.
#[derive(Clone, Copy)]
pub struct Fonts {
    pub text: PCWSTR,
    pub display: PCWSTR,
    pub icons: PCWSTR,
}

impl Fonts {
    pub fn installed(dw: &IDWriteFactory) -> Fonts {
        let mut collection = None;
        let collection = unsafe { dw.GetSystemFontCollection(&mut collection, false) }
            .ok()
            .and(collection);
        let pick = |preferred: PCWSTR, fallback: PCWSTR| {
            let Some(collection) = &collection else {
                return preferred;
            };
            let (mut index, mut exists) = (0, false.into());
            match unsafe { collection.FindFamilyName(preferred, &mut index, &mut exists) } {
                Ok(()) if !exists.as_bool() => fallback,
                _ => preferred,
            }
        };
        Fonts {
            text: pick(w!("Segoe UI Variable Text"), w!("Segoe UI")),
            display: pick(w!("Segoe UI Variable Display"), w!("Segoe UI")),
            icons: pick(w!("Segoe Fluent Icons"), w!("Segoe MDL2 Assets")),
        }
    }
}

fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}

fn rounded(r: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: r,
        radiusX: radius,
        radiusY: radius,
    }
}

struct TextPainter<'a> {
    rt: &'a ID2D1RenderTarget,
    wide: &'a mut Vec<u16>,
}

impl TextPainter<'_> {
    fn draw(&mut self, text: &str, format: &IDWriteTextFormat, area: D2D_RECT_F, brush: &ID2D1SolidColorBrush) {
        encode_label(self.wide, text);
        self.paint(format, area, brush);
    }

    fn draw_file_tag(
        &mut self,
        dw: &IDWriteFactory,
        format: &IDWriteTextFormat,
        slot: &mut LayoutSlot<Option<IDWriteTextLayout>>,
        tag: &str,
        area: D2D_RECT_F,
        brush: &ID2D1SolidColorBrush,
    ) -> bool {
        const AVAILABLE: f32 = ICON - 4.0;
        // SAFETY: shapes one complete, short ASCII label. Its range covers
        // exactly the provided UTF-16 slice. All objects belong to this target.
        unsafe {
            let Ok(Some(layout)) = slot.shape(tag, (ICON, ICON), &[], self.wide, |units| -> Result<_> {
                let layout = dw.CreateTextLayout(units, format, ICON, ICON)?;
                let mut metrics = DWRITE_TEXT_METRICS::default();
                layout.GetMetrics(&mut metrics)?;
                let Some(size) = file_tag_size(format.GetFontSize(), metrics.width, AVAILABLE) else {
                    return Ok(None);
                };
                layout.SetFontSize(
                    size,
                    DWRITE_TEXT_RANGE {
                        startPosition: 0,
                        length: units.len() as u32,
                    },
                )?;
                layout.GetMetrics(&mut metrics)?;
                Ok((metrics.width <= AVAILABLE && metrics.height <= ICON).then_some(layout))
            }) else {
                return false;
            };
            self.rt.DrawTextLayout(
                Vector2 {
                    X: area.left,
                    Y: area.top,
                },
                layout,
                brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
        true
    }

    fn paint(&self, format: &IDWriteTextFormat, area: D2D_RECT_F, brush: &ID2D1SolidColorBrush) {
        // SAFETY: the target and its brush are alive for this draw, and the
        // encoded text stays borrowed until Direct2D returns from DrawText.
        unsafe {
            self.rt.DrawText(
                self.wide,
                format,
                &area,
                brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}

unsafe fn caret_x(layout: &IDWriteTextLayout, pos: u32) -> f32 {
    let (mut x, mut y) = (0.0, 0.0);
    let mut metrics = DWRITE_HIT_TEST_METRICS::default();
    unsafe {
        let _ = layout.HitTestTextPosition(pos, false, &mut x, &mut y, &mut metrics);
    }
    x
}

unsafe fn draw_frame(
    dw: &IDWriteFactory,
    fm: &Formats,
    t: &mut Target,
    input_scroll: &mut f32,
    f: &Frame,
) -> Result<()> {
    unsafe {
        let rt: &ID2D1RenderTarget = &t.rt;
        let mut painter = TextPainter { rt, wide: &mut t.wide };
        let p = f.palette;
        let width = f.content_size.map_or(rt.GetSize().width, |s| s.0);
        let brush = &t.brush;
        let accent = &t.accent;
        accent.SetColor(&p.accent);
        // Cached title layouts retain this brush. A theme change updates
        // every highlight without invalidating layouts or tinting controls.
        t.matched.SetColor(&p.matched);

        // The query box is drawn from y = 0 and moved to where it sits.
        let window_h = f.content_size.map_or(rt.GetSize().height, |s| s.1);
        let (ox, oy) = crate::morph::content_offset(rt.GetSize().width, rt.GetSize().height, width, window_h);
        let input_y = input_top(window_h, f.bottom);
        rt.SetTransform(&Matrix3x2::translation(ox, oy + input_y));
        let mid = INPUT_H / 2.0;
        brush.SetColor(&p.placeholder);
        painter.draw("\u{E721}", &fm.search_glyph, rect(16.0, 0.0, 44.0, INPUT_H), brush);

        let mut text_x = INPUT_TEXT_X;
        if let Some(chip) = f.chip {
            let label = compose(&mut t.label, format_args!("{chip} \u{203A}"));
            let layout = t
                .chip_layout
                .shape(label, (240.0, INPUT_H), &[], painter.wide, |units| {
                    dw.CreateTextLayout(units, &fm.hint, 240.0, INPUT_H)
                })?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics)?;
            let chip_w = metrics.width + 16.0;
            brush.SetColor(&p.tile);
            rt.FillRoundedRectangle(
                &rounded(rect(text_x, mid - 12.0, text_x + chip_w, mid + 12.0), 5.0),
                brush,
            );
            brush.SetColor(&p.text);
            painter.draw(
                label,
                &fm.hint,
                rect(text_x + 8.0, mid - 12.0, text_x + chip_w - 8.0, mid + 12.0),
                brush,
            );
            text_x += chip_w + 10.0;
        }
        let text_right = width - 20.0;
        let box_w = text_right - text_x;
        let mut caret_at = text_x;
        if f.text.is_empty() {
            *input_scroll = 0.0;
            painter.draw(f.placeholder, &fm.query, rect(text_x, 0.0, text_right, INPUT_H), brush);
        } else {
            let layout = t
                .query_layout
                .shape(f.text, (100_000.0, INPUT_H), &[], painter.wide, |units| {
                    dw.CreateTextLayout(units, &fm.query, 100_000.0, INPUT_H)
                })?;
            let caret = caret_x(layout, f.caret);
            // Keep the caret in view when the text is wider than the box.
            if caret - *input_scroll > box_w - 2.0 {
                *input_scroll = caret - box_w + 2.0;
            } else if caret < *input_scroll {
                *input_scroll = caret;
            }
            let origin = text_x - *input_scroll;
            rt.PushAxisAlignedClip(
                &rect(text_x - 2.0, 0.0, text_right + 2.0, INPUT_H),
                D2D1_ANTIALIAS_MODE_ALIASED,
            );
            if f.anchor != f.caret {
                let anchor = caret_x(layout, f.anchor);
                brush.SetColor(&p.text_selection);
                rt.FillRectangle(
                    &rect(
                        origin + caret.min(anchor),
                        mid - 13.0,
                        origin + caret.max(anchor),
                        mid + 13.0,
                    ),
                    brush,
                );
            }
            brush.SetColor(&p.text);
            rt.DrawTextLayout(
                Vector2 { X: origin, Y: 0.0 },
                layout,
                brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
            rt.PopAxisAlignedClip();
            caret_at = origin + caret;
        }
        if f.caret_visible {
            rt.FillRectangle(&rect(caret_at, mid - 12.0, caret_at + 1.5, mid + 12.0), accent);
        }
        rt.SetTransform(&Matrix3x2::translation(ox, oy));

        let visible = if f.surface.is_some() {
            0
        } else {
            f.rows.min(f.results.len().saturating_sub(f.scroll))
        };
        align_rows(&mut t.titles, t.first_title, f.scroll, visible);
        if !t.file_tags.is_empty() {
            align_rows(&mut t.file_tags, t.first_title, f.scroll, visible);
        }
        t.first_title = f.scroll;

        let divider = if f.bottom { input_y - 1.0 } else { INPUT_H };
        if f.surface.is_some() {
            brush.SetColor(&p.divider);
            rt.FillRectangle(&rect(0.0, divider, width, divider + 1.0), brush);
        } else if f.rows > 0 {
            brush.SetColor(&p.divider);
            rt.FillRectangle(&rect(0.0, divider, width, divider + 1.0), brush);

            for (row, (index, item)) in f.results.iter().enumerate().skip(f.scroll).take(f.rows).enumerate() {
                let top = row_top(row, window_h, f.bottom);
                let mid = top + ROW_H / 2.0;
                let selected = index == f.selected;

                if selected {
                    brush.SetColor(&p.row_selected);
                    rt.FillRoundedRectangle(
                        &rounded(rect(PAD, top + 1.0, width - PAD, top + ROW_H - 1.0), 6.0),
                        brush,
                    );
                    rt.FillRoundedRectangle(&rounded(rect(PAD, mid - 9.0, PAD + 3.0, mid + 9.0), 1.5), accent);
                }

                let icon_rect = rect(ICON_X, mid - ICON / 2.0, ICON_X + ICON, mid + ICON / 2.0);
                let icon = item
                    .icon
                    .as_ref()
                    .and_then(|key| f.icons.get(key).and_then(|px| bitmap(&mut t.bitmaps, rt, key, px)));
                if let Some(icon) = icon {
                    rt.DrawBitmap(
                        &icon,
                        Some(&icon_rect),
                        1.0,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                } else {
                    brush.SetColor(&p.tile);
                    rt.FillRoundedRectangle(&rounded(icon_rect, 7.0), brush);
                    match item.kind {
                        Kind::App if item.glyph.is_none() => {
                            let letter = initial(&mut t.label, &item.title);
                            brush.SetColor(&p.subtext);
                            painter.draw(letter, &fm.letter, icon_rect, brush);
                        }
                        Kind::File if item.glyph.is_none() => {
                            // Real paths override display titles. Preview rows
                            // have no path and carry only the synthetic name.
                            let drawn = file_tag(&mut t.label, item.path().unwrap_or(&item.title)).is_some_and(|tag| {
                                if t.file_tags.is_empty() {
                                    t.file_tags.resize_with(visible, LayoutSlot::default);
                                }
                                brush.SetColor(&p.text);
                                painter.draw_file_tag(dw, &fm.letter, &mut t.file_tags[row], tag, icon_rect, brush)
                            });
                            if !drawn {
                                painter.draw("\u{E8A5}", &fm.glyph, icon_rect, accent);
                            }
                        }
                        kind => {
                            let glyph = item.glyph.unwrap_or(match kind {
                                Kind::Folder => "\u{E8B7}",
                                Kind::Calc => "\u{E8EF}",
                                Kind::Url => "\u{E71B}",
                                Kind::Shell => "\u{E756}",
                                _ => "\u{E774}",
                            });
                            painter.draw(glyph, &fm.glyph, icon_rect, accent);
                        }
                    }
                }

                // Reserve the same width whether selected or not. Otherwise
                // every selection change would rebuild two title layouts.
                let more = f.chip.is_none() && item.has_more();
                let hint_w = if more { HINT_W + 48.0 } else { HINT_W };
                let text_right = width - PAD - hint_w;
                let title_width = text_right - TEXT_X;
                let title = t.titles[row].shape(
                    &item.title,
                    (title_width, 20.0),
                    &item.highlights,
                    painter.wide,
                    |units| -> Result<_> {
                        // SAFETY: DirectWrite consumes the units during layout creation;
                        // the format and retained brush belong to this target.
                        let title = dw.CreateTextLayout(units, &fm.title, title_width, 20.0)?;
                        if !item.highlights.is_empty() {
                            let effect = t.matched.cast::<windows::core::IUnknown>()?;
                            for &(start, length) in &item.highlights {
                                let range = DWRITE_TEXT_RANGE {
                                    startPosition: start,
                                    length,
                                };
                                title.SetDrawingEffect(&effect, range)?;
                                title.SetFontWeight(DWRITE_FONT_WEIGHT_SEMI_BOLD, range)?;
                            }
                        }
                        Ok(title)
                    },
                )?;
                let title_top = if item.subtitle.is_empty() {
                    mid - 10.0
                } else {
                    mid - 19.0
                };
                brush.SetColor(&p.text);
                rt.DrawTextLayout(
                    Vector2 {
                        X: TEXT_X,
                        Y: title_top,
                    },
                    title,
                    brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
                if !item.subtitle.is_empty() {
                    brush.SetColor(&p.subtext);
                    painter.draw(
                        &item.subtitle,
                        &fm.subtitle,
                        rect(TEXT_X, mid + 1.0, text_right, mid + 18.0),
                        brush,
                    );
                }

                if selected && (more || !item.enter_label().is_empty()) {
                    brush.SetColor(&p.subtext);
                    write_hint(painter.wide, item.enter_label(), more);
                    painter.paint(&fm.hint, rect(text_right, top, width - PAD - 14.0, top + ROW_H), brush);
                }
            }

            if f.results.len() > f.rows {
                // Rows run upward at the bottom, so the track does too.
                let track_top = row_top(if f.bottom { f.rows - 1 } else { 0 }, window_h, f.bottom);
                let track_h = f.rows as f32 * ROW_H;
                let thumb_h = (track_h * f.rows as f32 / f.results.len() as f32).max(24.0);
                let max_scroll = (f.results.len() - f.rows) as f32;
                let progress = f.scroll as f32 / max_scroll;
                let progress = if f.bottom { 1.0 - progress } else { progress };
                let thumb_top = track_top + (track_h - thumb_h) * progress;
                brush.SetColor(&p.scrollbar);
                rt.FillRoundedRectangle(
                    &rounded(rect(width - 5.0, thumb_top, width - 2.5, thumb_top + thumb_h), 1.25),
                    brush,
                );
            }
        }

        Ok(())
    }
}

fn d2d(r: &Rect, dx: f32, dy: f32) -> D2D_RECT_F {
    rect(r.x + dx, r.y + dy, r.x + r.w + dx, r.bottom() + dy)
}

/// Dates, weekdays and commands share the hit-test geometry. All text reuses
/// the target's label and UTF-16 buffers, even for a full six-week grid.
fn draw_calendar(
    painter: &mut TextPainter<'_>,
    fm: &Formats,
    brush: &ID2D1SolidColorBrush,
    p: &Palette,
    widget: &Widget,
    bounds: Rect,
    label: &mut String,
) {
    use leanshell_render::calendar;
    let Input::Calendar { view, time, hover } = &widget.input else {
        return;
    };
    let weekday = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let area = |r: Rect| d2d(&r, 0.0, 0.0);
    // SAFETY: the UI thread owns the active render target and brush, and
    // all regions are finite DIPs relative to the clipped surface.
    unsafe {
        let title = area(calendar::title(&bounds));
        brush.SetColor(&p.text);
        painter.draw(
            time,
            &fm.value,
            rect(title.left, title.top, title.left + 80.0, title.bottom),
            brush,
        );
        painter.draw(
            &widget.detail,
            &fm.title,
            rect(title.left + 82.0, title.top, title.right, title.bottom),
            brush,
        );
        for (button, title, action) in calendar::buttons(&bounds, *view) {
            let b = area(button);
            brush.SetColor(&p.tile);
            painter.rt.FillRoundedRectangle(&rounded(b, 6.0), brush);
            if *hover == Some(action) {
                brush.SetColor(&p.accent);
                painter.rt.DrawRoundedRectangle(&rounded(b, 6.0), brush, 1.5, None);
            }
            brush.SetColor(&p.text);
            let format = if button.w < 40.0 { &fm.letter } else { &fm.small };
            painter.draw(title, format, b, brush);
        }
        brush.SetColor(&p.subtext);
        for column in 0..7 {
            let name = weekday[(usize::from(view.first_weekday) + column) % 7];
            painter.draw(name, &fm.small, area(calendar::weekday(&bounds, column)), brush);
        }
        for i in 0..view.rows() * 7 {
            let Some(date) = view.cell(i) else {
                continue;
            };
            let cell = calendar::cell(&bounds, i);
            let cx = cell.center_x();
            let badge = rounded(rect(cx - 18.0, cell.y + 2.0, cx + 18.0, cell.bottom() - 2.0), 10.0);
            let pointed = *hover == Some(leanshell_core::calendar::Change::Select(date));
            if date == view.today {
                brush.SetColor(&p.text);
                painter.rt.FillRoundedRectangle(&badge, brush);
                if pointed {
                    brush.SetColor(&p.accent);
                    painter.rt.DrawRoundedRectangle(&badge, brush, 1.5, None);
                }
                brush.SetColor(&p.background_solid);
            } else {
                if pointed {
                    brush.SetColor(&p.tile);
                    painter.rt.FillRoundedRectangle(&badge, brush);
                }
                if date == view.selected {
                    brush.SetColor(&p.accent);
                    painter.rt.DrawRoundedRectangle(&badge, brush, 1.5, None);
                }
                brush.SetColor(if date.month() == view.selected.month() {
                    &p.text
                } else {
                    &p.subtext
                });
            }
            let day = compose(label, format_args!("{}", date.day()));
            painter.draw(day, &fm.letter, area(cell), brush);
        }
    }
}

/// Draws a surface's widgets as tiles below the query box.
unsafe fn draw_surface(fm: &Formats, t: &mut Target, f: &Frame, s: &SurfaceFrame) -> Result<()> {
    unsafe {
        let rt: &ID2D1RenderTarget = &t.rt;
        let mut painter = TextPainter { rt, wide: &mut t.wide };
        let p = f.palette;
        let brush = &t.brush;
        let accent = &t.accent;
        let (ox, oy) = surface_origin(f.bottom);
        let view_h = s.rows as f32 * ROW_H;
        let dy = oy - s.scroll;
        rt.PushAxisAlignedClip(
            &rect(0.0, oy - 2.0, WIDTH, oy + view_h + 2.0),
            D2D1_ANTIALIAS_MODE_ALIASED,
        );
        if s.widgets.is_empty() {
            brush.SetColor(&p.subtext);
            painter.draw(
                "Nothing matches",
                &fm.small,
                rect(ox, oy, ox + surface_width(), oy + 48.0),
                brush,
            );
        }
        for (index, (widget, r)) in s.widgets.iter().zip(s.rects).enumerate() {
            if r.bottom() + dy < oy || r.y + dy > oy + view_h {
                continue;
            }
            let focused = index == s.focus;
            let tile = d2d(r, ox, dy);
            let (left, top, right) = (tile.left, tile.top, tile.right);
            if focused || !widget.quiet {
                brush.SetColor(if focused { &p.row_selected } else { &p.tile });
                rt.FillRoundedRectangle(&rounded(tile, 8.0), brush);
            }
            if focused && !widget.quiet {
                rt.DrawRoundedRectangle(
                    &rounded(rect(left + 0.75, top + 0.75, right - 0.75, tile.bottom - 0.75), 7.5),
                    accent,
                    1.5,
                    None,
                );
            }
            if widget.quiet
                && matches!(
                    widget.input,
                    Input::Info { .. } | Input::Link { .. } | Input::Toggle { .. }
                )
            {
                let end = right - 12.0;
                if widget.footer {
                    brush.SetColor(&p.subtext);
                    painter.draw(
                        &widget.label,
                        &fm.title,
                        rect(left + 12.0, top + 11.0, end, top + 33.0),
                        brush,
                    );
                    if !widget.detail.is_empty() {
                        painter.draw(
                            &widget.detail,
                            &fm.subtitle,
                            rect(left + 12.0, top + 35.0, end, top + 57.0),
                            brush,
                        );
                    }
                    continue;
                }
                let label_end = left + r.w * 0.48;
                brush.SetColor(&p.text);
                painter.draw(
                    &widget.label,
                    &fm.title,
                    rect(left + 12.0, top + 11.0, label_end, top + 33.0),
                    brush,
                );
                brush.SetColor(&p.subtext);
                match &widget.input {
                    Input::Toggle { on, .. } => {
                        painter.draw(
                            &widget.detail,
                            &fm.hint,
                            rect(label_end, top + 11.0, end - 48.0, top + 33.0),
                            brush,
                        );
                        let pill = rect(end - 36.0, top + 13.0, end, top + 31.0);
                        brush.SetColor(if *on { &p.text } else { &p.scrollbar });
                        rt.FillRoundedRectangle(&rounded(pill, 9.0), brush);
                        brush.SetColor(if *on { &p.background_solid } else { &p.text });
                        rt.FillEllipse(
                            &D2D1_ELLIPSE {
                                point: Vector2 {
                                    X: if *on { end - 9.0 } else { end - 27.0 },
                                    Y: top + 22.0,
                                },
                                radiusX: 6.0,
                                radiusY: 6.0,
                            },
                            brush,
                        );
                        brush.SetColor(&p.divider);
                        rt.FillRectangle(&rect(left + 12.0, tile.bottom - 1.0, end, tile.bottom), brush);
                    }
                    Input::Info { value } => {
                        let detail = if widget.detail.is_empty() {
                            value.as_str()
                        } else {
                            compose(&mut t.label, format_args!("{} \u{b7} {value}", widget.detail))
                        };
                        painter.draw(detail, &fm.hint, rect(label_end, top + 11.0, end, top + 33.0), brush);
                    }
                    Input::Link { action } => {
                        let opens_view = matches!(action, crate::search::Action::Panel(_));
                        let detail = if opens_view {
                            compose(&mut t.label, format_args!("{}  \u{203a}", widget.detail))
                        } else {
                            &widget.detail
                        };
                        painter.draw(detail, &fm.hint, rect(label_end, top + 11.0, end, top + 33.0), brush);
                    }
                    _ => {}
                }
                if let Some(password) = &widget.editor {
                    brush.SetColor(&p.divider);
                    rt.DrawRoundedRectangle(
                        &rounded(rect(left + 12.0, top + 45.0, end, top + 81.0), 6.0),
                        brush,
                        1.0,
                        None,
                    );
                    brush.SetColor(&p.subtext);
                    painter.draw(
                        password,
                        &fm.subtitle,
                        rect(left + 22.0, top + 51.0, end - 10.0, top + 75.0),
                        brush,
                    );
                }
                continue;
            }

            // The icon or glyph, then the label and detail.
            let icon_rect = rect(left + 12.0, top + 12.0, left + 36.0, top + 36.0);
            let icon = widget
                .icon
                .as_ref()
                .and_then(|key| f.icons.get(key).and_then(|px| bitmap(&mut t.bitmaps, rt, key, px)));
            let active = match &widget.input {
                Input::Toggle { on, .. } => *on,
                Input::Slider { muted, .. }
                | Input::SampleSlider(leanshell_core::preview::SampleLevel { muted, .. }) => !muted,
                _ => true,
            };
            if let Some(icon) = icon {
                rt.DrawBitmap(
                    &icon,
                    Some(&icon_rect),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            } else if !matches!(widget.input, Input::Calendar { .. }) {
                brush.SetColor(&p.subtext);
                painter.draw(widget.glyph, &fm.glyph, icon_rect, if active { accent } else { brush });
            }
            let text_x = left + 48.0;

            match &widget.input {
                Input::Calendar { .. } => {
                    draw_calendar(
                        &mut painter,
                        fm,
                        brush,
                        p,
                        widget,
                        Rect::new(left, top, r.w, r.h),
                        &mut t.label,
                    );
                }
                Input::Info { value } => {
                    brush.SetColor(&p.subtext);
                    let label = if widget.detail.is_empty() {
                        widget.label.as_str()
                    } else {
                        compose(&mut t.label, format_args!("{} · {}", widget.label, widget.detail))
                    };
                    painter.draw(
                        label,
                        &fm.subtitle,
                        rect(text_x, top + 10.0, right - 12.0, top + 28.0),
                        brush,
                    );
                    brush.SetColor(&p.text);
                    painter.draw(
                        value,
                        &fm.value,
                        rect(text_x, top + 28.0, right - 12.0, top + 60.0),
                        brush,
                    );
                }
                Input::Toggle { on, .. } => {
                    let switch_right = right - 14.0;
                    brush.SetColor(&p.text);
                    painter.draw(
                        &widget.label,
                        &fm.title,
                        rect(text_x, top + 13.0, switch_right - 46.0, top + 33.0),
                        brush,
                    );
                    brush.SetColor(&p.subtext);
                    painter.draw(
                        &widget.detail,
                        &fm.subtitle,
                        rect(text_x, top + 35.0, switch_right - 46.0, top + 53.0),
                        brush,
                    );
                    let mid = top + r.h / 2.0;
                    let pill = rect(switch_right - 36.0, mid - 9.0, switch_right, mid + 9.0);
                    if *on {
                        rt.FillRoundedRectangle(&rounded(pill, 9.0), accent);
                    } else {
                        brush.SetColor(&p.scrollbar);
                        rt.FillRoundedRectangle(&rounded(pill, 9.0), brush);
                    }
                    let knob_x = if *on { pill.right - 9.0 } else { pill.left + 9.0 };
                    brush.SetColor(if *on { &p.background_solid } else { &p.text });
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: Vector2 { X: knob_x, Y: mid },
                            radiusX: 6.0,
                            radiusY: 6.0,
                        },
                        brush,
                    );
                }
                Input::Slider { value, muted, .. }
                | Input::SampleSlider(leanshell_core::preview::SampleLevel { value, muted }) => {
                    let label = if *muted {
                        compose(&mut t.label, format_args!("{} · Muted", widget.label))
                    } else if widget.detail.is_empty() {
                        widget.label.as_str()
                    } else {
                        compose(&mut t.label, format_args!("{} · {}", widget.label, widget.detail))
                    };
                    brush.SetColor(&p.text);
                    painter.draw(
                        label,
                        &fm.title,
                        rect(text_x, top + 8.0, right - 64.0, top + 28.0),
                        brush,
                    );
                    brush.SetColor(&p.subtext);
                    painter.draw(
                        compose(&mut t.label, format_args!("{value}%")),
                        &fm.hint,
                        rect(right - 64.0, top + 8.0, right - 16.0, top + 28.0),
                        brush,
                    );
                    let (x0, x1) = nav::slider_track(r);
                    let (x0, x1) = (x0 + ox, x1 + ox);
                    let y = top + 40.0;
                    brush.SetColor(&p.scrollbar);
                    rt.FillRoundedRectangle(&rounded(rect(x0, y - 2.0, x1, y + 2.0), 2.0), brush);
                    let at = x0 + (x1 - x0) * (*value).min(100) as f32 / 100.0;
                    if *muted {
                        brush.SetColor(&p.subtext);
                        rt.FillRoundedRectangle(&rounded(rect(x0, y - 2.0, at, y + 2.0), 2.0), brush);
                    } else {
                        rt.FillRoundedRectangle(&rounded(rect(x0, y - 2.0, at, y + 2.0), 2.0), accent);
                    }
                    brush.SetColor(&p.text);
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: Vector2 { X: at, Y: y },
                            radiusX: if focused { 7.0 } else { 6.0 },
                            radiusY: if focused { 7.0 } else { 6.0 },
                        },
                        brush,
                    );
                }
                Input::Choice { options, selected } => {
                    brush.SetColor(&p.text);
                    painter.draw(
                        &widget.label,
                        &fm.title,
                        rect(text_x, top + 14.0, right - 12.0, top + 34.0),
                        brush,
                    );
                    for (stop, chip, name) in nav::visible_chips(r, options, s.scroll, view_h) {
                        let c = d2d(&chip, ox, dy);
                        if focused && stop == s.stop {
                            brush.SetColor(&p.scrollbar);
                            rt.FillRoundedRectangle(&rounded(c, 6.0), brush);
                        }
                        let border = if stop == *selected { accent } else { brush };
                        brush.SetColor(&p.divider);
                        rt.DrawRoundedRectangle(
                            &rounded(rect(c.left + 0.5, c.top + 0.5, c.right - 0.5, c.bottom - 0.5), 6.0),
                            border,
                            1.0,
                            None,
                        );
                        let text = rect(c.left + 8.0, c.top, c.right - 8.0, c.bottom);
                        if stop == *selected {
                            painter.draw(name, &fm.small, text, accent);
                        } else {
                            brush.SetColor(&p.text);
                            painter.draw(name, &fm.small, text, brush);
                        }
                    }
                }
                Input::Buttons { buttons } => {
                    let text_right = nav::button_strip_left(r, buttons.len()) + ox;
                    brush.SetColor(&p.text);
                    painter.draw(
                        &widget.label,
                        &fm.title,
                        rect(text_x, top + 12.0, text_right, top + 32.0),
                        brush,
                    );
                    brush.SetColor(&p.subtext);
                    painter.draw(
                        &widget.detail,
                        &fm.subtitle,
                        rect(text_x, top + 33.0, text_right, top + 51.0),
                        brush,
                    );
                    for (stop, (bounds, (glyph, _))) in nav::button_rects(r, buttons.len()).zip(buttons).enumerate() {
                        let button = d2d(&bounds, ox, dy);
                        if focused && stop == s.stop {
                            brush.SetColor(&p.scrollbar);
                            rt.FillEllipse(
                                &D2D1_ELLIPSE {
                                    point: Vector2 {
                                        X: button.left + 16.0,
                                        Y: button.top + 16.0,
                                    },
                                    radiusX: 16.0,
                                    radiusY: 16.0,
                                },
                                brush,
                            );
                        }
                        brush.SetColor(&p.text);
                        painter.draw(glyph, &fm.glyph, button, brush);
                    }
                }
                Input::Link { .. } => {
                    brush.SetColor(&p.text);
                    painter.draw(
                        &widget.label,
                        &fm.title,
                        rect(text_x, top + 13.0, right - 32.0, top + 33.0),
                        brush,
                    );
                    brush.SetColor(&p.subtext);
                    painter.draw(
                        &widget.detail,
                        &fm.subtitle,
                        rect(text_x, top + 35.0, right - 32.0, top + 53.0),
                        brush,
                    );
                    brush.SetColor(&p.subtext);
                    painter.draw(
                        "\u{E76C}",
                        &fm.glyph,
                        rect(right - 28.0, top + 22.0, right - 12.0, top + 42.0),
                        brush,
                    );
                }
            }
        }
        rt.PopAxisAlignedClip();

        let content = nav::content_height(s.rects);
        if content > view_h {
            let thumb_h = (view_h * view_h / content).max(24.0);
            let thumb_top = oy + (view_h - thumb_h) * (s.scroll / (content - view_h));
            brush.SetColor(&p.scrollbar);
            let x = WIDTH - 5.0;
            rt.FillRoundedRectangle(&rounded(rect(x, thumb_top, x + 2.5, thumb_top + thumb_h), 1.25), brush);
        }
        Ok(())
    }
}

/// Caches Direct2D bitmaps per render target; a new target needs new bitmaps.
pub(crate) unsafe fn bitmap(
    cache: &mut HashMap<String, ID2D1Bitmap>,
    rt: &ID2D1RenderTarget,
    key: &str,
    px: &IconPixels,
) -> Option<ID2D1Bitmap> {
    if let Some(bitmap) = cache.get(key) {
        return Some(bitmap.clone());
    }
    let props = D2D1_BITMAP_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
    };
    let bitmap = unsafe {
        rt.CreateBitmap(
            D2D_SIZE_U {
                width: px.width,
                height: px.height,
            },
            Some(px.bgra.as_ptr().cast()),
            px.width * 4,
            &props,
        )
        .ok()?
    };
    // A long search session can see thousands of distinct file icons.
    if cache.len() >= 2048 {
        cache.clear();
    }
    cache.insert(key.to_string(), bitmap.clone());
    Some(bitmap)
}

//! Small Direct2D renderer, separate from the launcher's renderer.

use super::logic::Part;
use super::status::Status;
use super::tray::Shown;
use super::{Item, logic};
use crate::indexer::IconPixels;
use crate::theme::Palette;
use crate::tray_host::Key;
use std::collections::HashMap;
use std::sync::Arc;
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HWND, RECT};
use windows::Win32::Graphics::Direct2D::{Common::*, *};
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetForegroundWindow};
use windows::core::{PCWSTR, Result, w};

/// Vertical layout, in DIPs, shared by the app slots and the status parts.
/// Icons sit a little above center to leave room for the running indicator.
use super::logic::{ICON_CENTER_Y, INDICATOR_TOP, TILE_BOTTOM, TILE_RADIUS, TILE_TOP};
const UPPER: (f32, f32) = (8.0, 29.0);
const LOWER: (f32, f32) = (28.0, 48.0);

struct CachedIcon {
    source: Arc<IconPixels>,
    bitmap: ID2D1Bitmap,
    visible: bool,
}

struct Target {
    rt: ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
    bitmaps: HashMap<String, CachedIcon>,
    exe_key: String,
    status_label: String,
    /// Notification-area icons, by their tray identity.
    tray: HashMap<Key, (Arc<IconPixels>, ID2D1Bitmap)>,
    size: D2D_SIZE_U,
}

struct Formats {
    /// A fallback tile's initial.
    letter: IDWriteTextFormat,
    time: IDWriteTextFormat,
    small: IDWriteTextFormat,
    /// Segoe Fluent Icons, for the search button and the status glyphs.
    search: IDWriteTextFormat,
    glyph: IDWriteTextFormat,
    chevron: IDWriteTextFormat,
    /// Tooltips: left-aligned and wrapping.
    tip: IDWriteTextFormat,
    /// One line of the window list, clipped at the card's edge.
    row: IDWriteTextFormat,
}

/// The factories, fonts and text formats every dock window draws with. The
/// dock and its popups share one set on the UI thread.
struct Shared {
    factory: ID2D1Factory,
    dw: IDWriteFactory,
    text_font: PCWSTR,
    display_font: PCWSTR,
    icon_font: PCWSTR,
    /// By font scale: the dock's icon size sets one, the popups use 1.
    formats: std::cell::RefCell<HashMap<u32, std::rc::Rc<Formats>>>,
}

impl Shared {
    fn get() -> Result<std::rc::Rc<Shared>> {
        // Never dropped: the set lives as long as LeanShell, and releasing it
        // while the process exits crashes in Direct2D's teardown.
        thread_local! {
            static SHARED: std::mem::ManuallyDrop<std::cell::OnceCell<std::rc::Rc<Shared>>> =
                const { std::mem::ManuallyDrop::new(std::cell::OnceCell::new()) };
        }
        SHARED.with(|cell| {
            if let Some(shared) = cell.get() {
                return Ok(shared.clone());
            }
            // SAFETY: Creates thread-local single-threaded Direct2D and shared DirectWrite factories once per UI thread.
            let shared = unsafe {
                let factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
                let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
                let fonts = crate::render::Fonts::installed(&dw);
                std::rc::Rc::new(Shared {
                    factory,
                    dw,
                    text_font: fonts.text,
                    display_font: fonts.display,
                    icon_font: fonts.icons,
                    formats: Default::default(),
                })
            };
            Ok(cell.get_or_init(|| shared).clone())
        })
    }

    fn formats(&self, scale: f32) -> Result<std::rc::Rc<Formats>> {
        if let Some(formats) = self.formats.borrow().get(&scale.to_bits()) {
            return Ok(formats.clone());
        }
        let formats = std::rc::Rc::new(create_formats(
            &self.dw,
            self.text_font,
            self.display_font,
            self.icon_font,
            scale,
        )?);
        self.formats.borrow_mut().insert(scale.to_bits(), formats.clone());
        Ok(formats)
    }
}

pub struct Renderer {
    shared: std::rc::Rc<Shared>,
    formats: std::rc::Rc<Formats>,
    format_scale: f32,
    target: Option<Target>,
    shared_target: Option<Target>,
    /// Reused by DirectWrite measurement and the popup paint pass.
    label_units: Vec<u16>,
}

pub struct Frame<'a> {
    pub layout: logic::AppLayout,
    pub dpi: u32,
    pub palette: &'a Palette,
    pub items: &'a [Item],
    pub icons: &'a HashMap<String, Arc<IconPixels>>,
    pub artwork: &'a super::artwork::Artwork,
    pub hover: Option<usize>,
    pub hover_levels: &'a [f32],
    pub app_icon_size: f32,
    pub layout_scale: f32,
    pub capacity: usize,
    pub scroll: usize,
    pub status: &'a Status,
    pub focus: leanshell_core::dock::focus::Readout,
    pub hover_part: Option<Part>,
    pub parts: &'a [Part],
    /// Every shown notification icon, and which of them sit in the dock.
    pub tray: &'a [Shown],
    pub inline: &'a [usize],
    pub flyout_open: bool,
}

/// The notification-area flyout's grid.
pub struct FlyoutFrame<'a> {
    pub dpi: u32,
    pub palette: &'a Palette,
    pub tray: &'a [Shown],
    pub hidden: &'a [usize],
    pub grid: super::tray_page::Grid,
    pub hover: Option<usize>,
}

fn create_formats(dw: &IDWriteFactory, text: PCWSTR, display: PCWSTR, icons: PCWSTR, scale: f32) -> Result<Formats> {
    unsafe {
        let format = |family: PCWSTR, weight, size| -> Result<IDWriteTextFormat> {
            let format = dw.CreateTextFormat(
                family,
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size * scale,
                w!("en-us"),
            )?;
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            Ok(format)
        };
        let tip = dw.CreateTextFormat(
            text,
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            12.0,
            w!("en-us"),
        )?;
        tip.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
        tip.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
        tip.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
        let row = format(text, DWRITE_FONT_WEIGHT_NORMAL, 11.5)?;
        row.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
        let row = leanshell_ui_d2d::ellipsized(dw, row)?;
        Ok(Formats {
            letter: format(display, DWRITE_FONT_WEIGHT_SEMI_BOLD, 15.0)?,
            time: format(text, DWRITE_FONT_WEIGHT_SEMI_BOLD, 14.0)?,
            small: format(text, DWRITE_FONT_WEIGHT_NORMAL, 12.5)?,
            search: format(icons, DWRITE_FONT_WEIGHT_NORMAL, 21.0)?,
            glyph: format(icons, DWRITE_FONT_WEIGHT_NORMAL, 17.0)?,
            chevron: format(icons, DWRITE_FONT_WEIGHT_NORMAL, 12.0)?,
            tip,
            row,
        })
    }
}

impl Frame<'_> {
    /// Never overwrite the fallback with another monitor's scaled icon.
    fn icon<'a>(
        &'a self,
        item: &'a Item,
        size: i32,
        scratch: &mut String,
    ) -> Option<(&'a String, &'a Arc<IconPixels>)> {
        let id = &item.app.id;
        self.artwork
            .get(id, size)
            .map(|pixels| (id, pixels))
            .or_else(|| self.icons.get_key_value(id))
            .or_else(|| leanshell_core::icons::executable_icon(self.icons, scratch, item.app.path.as_deref()?))
    }

    fn count(&self) -> usize {
        self.items.len().saturating_sub(self.scroll).min(self.capacity)
    }

    /// Rounds a DIP coordinate to the nearest physical pixel, for crisp edges.
    fn snap(&self, dip: f32) -> f32 {
        let scale = self.dpi as f32 / 96.0;
        (dip * scale).round() / scale
    }

    fn snap_rect(&self, left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
        rect(self.snap(left), self.snap(top), self.snap(right), self.snap(bottom))
    }

    /// One physical pixel, in DIPs.
    fn hairline(&self) -> f32 {
        96.0 / self.dpi as f32
    }
}

impl Renderer {
    pub fn new() -> Result<Self> {
        let shared = Shared::get()?;
        let formats = shared.formats(1.0)?;
        Ok(Self {
            shared,
            formats,
            format_scale: 1.0,
            target: None,
            shared_target: None,
            label_units: Vec::new(),
        })
    }

    pub fn draw(&mut self, hwnd: HWND, frame: &Frame) -> Result<()> {
        self.update_formats(frame.layout_scale)?;
        self.paint(hwnd, frame.dpi, frame.palette, |target, formats, _| {
            background(target, frame.palette, frame.layout_scale);
            unsafe { draw(target, formats, frame) }.and_then(|()| draw_status(target, formats, frame))
        })
    }

    pub fn draw_on(&mut self, rt: &ID2D1HwndRenderTarget, frame: &Frame) -> Result<()> {
        self.update_formats(frame.layout_scale)?;
        let target = match self.shared_target.as_mut().filter(|t| t.rt == *rt) {
            Some(_) => self.shared_target.as_mut(),
            None => {
                self.shared_target = Some(Target {
                    rt: rt.clone(),
                    brush: unsafe { rt.CreateSolidColorBrush(&frame.palette.text, None)? },
                    bitmaps: HashMap::new(),
                    exe_key: String::new(),
                    status_label: String::new(),
                    tray: HashMap::new(),
                    size: D2D_SIZE_U::default(),
                });
                self.shared_target.as_mut()
            }
        };
        if let Some(target) = target {
            unsafe { draw(target, &self.formats, frame) }.and_then(|()| draw_status(target, &self.formats, frame))
        } else {
            Ok(())
        }
    }

    fn update_formats(&mut self, scale: f32) -> Result<()> {
        if self.format_scale != scale {
            self.formats = self.shared.formats(scale)?;
            self.format_scale = scale;
        }
        Ok(())
    }

    pub fn draw_flyout(&mut self, hwnd: HWND, frame: &FlyoutFrame) -> Result<()> {
        self.paint(hwnd, frame.dpi, frame.palette, |target, formats, _| {
            draw_flyout(target, formats, frame)
        })
    }

    pub fn draw_tip(&mut self, hwnd: HWND, dpi: u32, palette: &Palette, tip: &str) -> Result<()> {
        self.paint(hwnd, dpi, palette, |target, formats, units| {
            background(target, palette, 1.0);
            let size = unsafe { target.rt.GetSize() };
            unsafe { target.brush.SetColor(&palette.text) };
            popup_label(
                target,
                units,
                &formats.tip,
                tip,
                rect(TIP_PAD.0, TIP_PAD.1, size.width - TIP_PAD.0, size.height),
            );
            Ok(())
        })
    }

    /// A tooltip's window size in DIPs, wrapping past `max` DIPs of text.
    pub fn measure_tip(&mut self, tip: &str, max: f32) -> Result<(f32, f32)> {
        leanshell_render::text::encode_label(&mut self.label_units, tip);
        unsafe {
            let layout = self
                .shared
                .dw
                .CreateTextLayout(&self.label_units, &self.formats.tip, max, 1000.0)?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics)?;
            Ok((
                metrics.widthIncludingTrailingWhitespace.ceil() + 2.0 * TIP_PAD.0,
                metrics.height.ceil() + 2.0 * TIP_PAD.1,
            ))
        }
    }

    /// Draws an app's windows as a list, highlighting the row under the pointer.
    pub fn draw_windows(
        &mut self,
        hwnd: HWND,
        dpi: u32,
        palette: &Palette,
        rows: &[String],
        hover: Option<usize>,
    ) -> Result<()> {
        self.paint(hwnd, dpi, palette, |target, formats, units| {
            background(target, palette, 1.0);
            let size = unsafe { target.rt.GetSize() };
            for (index, row) in rows.iter().enumerate() {
                let top = logic::LIST_PAD.1 + index as f32 * logic::LIST_ROW;
                let line = rect(
                    logic::LIST_PAD.0,
                    top,
                    size.width - logic::LIST_PAD.0,
                    top + logic::LIST_ROW,
                );
                if hover == Some(index) {
                    unsafe {
                        target.brush.SetColor(&palette.row_selected);
                        target.rt.FillRoundedRectangle(&rounded(line, 4.0), &target.brush);
                    }
                }
                unsafe { target.brush.SetColor(&palette.text) };
                let inset = logic::window_page::text_inset(line.right - line.left);
                let bounds = rect(line.left + inset, line.top, line.right - inset, line.bottom);
                leanshell_render::text::encode_row(units, row);
                // SAFETY: DrawText reads the encoded row synchronously while units is borrowed.
                unsafe {
                    target.rt.DrawText(
                        units,
                        &formats.row,
                        &bounds,
                        &target.brush,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );
                }
            }
            Ok(())
        })
    }

    /// Text width in DIPs for a list that fits on a single page.
    pub fn measure_window_text(&mut self, rows: &[String]) -> Result<f32> {
        let mut width = 0.0f32;
        for row in rows {
            leanshell_render::text::encode_row(&mut self.label_units, row);
            unsafe {
                let layout = self.shared.dw.CreateTextLayout(
                    &self.label_units,
                    &self.formats.row,
                    logic::LIST_TEXT_MAX,
                    1000.0,
                )?;
                let mut metrics = DWRITE_TEXT_METRICS::default();
                layout.GetMetrics(&mut metrics)?;
                width = width.max(metrics.widthIncludingTrailingWhitespace);
            }
        }
        Ok(width)
    }

    /// Draws the desktop pill: a dot per desktop, the current one long, then its name.
    pub fn draw_desktops(
        &mut self,
        hwnd: HWND,
        dpi: u32,
        palette: &Palette,
        (current, count): (usize, usize),
        name: &str,
    ) -> Result<()> {
        self.paint(hwnd, dpi, palette, |target, formats, units| {
            background(target, palette, 1.0);
            let size = unsafe { target.rt.GetSize() };
            let middle = size.height / 2.0;
            let mut x = DESKTOP_PAD;
            for index in 0..count {
                let (width, color) = if index == current {
                    (DESKTOP_DOT_CURRENT, palette.text)
                } else {
                    (
                        DESKTOP_DOT,
                        D2D1_COLOR_F {
                            a: 0.35,
                            ..palette.text
                        },
                    )
                };
                unsafe {
                    target.brush.SetColor(&color);
                    target.rt.FillRoundedRectangle(
                        &rounded(
                            rect(x, middle - DESKTOP_DOT / 2.0, x + width, middle + DESKTOP_DOT / 2.0),
                            DESKTOP_DOT / 2.0,
                        ),
                        &target.brush,
                    );
                }
                x += width + DESKTOP_GAP;
            }
            unsafe { target.brush.SetColor(&palette.text) };
            let left = x - DESKTOP_GAP + DESKTOP_LABEL_GAP;
            popup_label(
                target,
                units,
                &formats.tip,
                name,
                rect(left, TIP_PAD.1, size.width, size.height),
            );
            Ok(())
        })
    }

    /// The desktop pill's window size in DIPs.
    pub fn measure_desktops(&mut self, count: usize, name: &str) -> Result<(f32, f32)> {
        let (label, height) = self.measure_tip(name, 1000.0)?;
        let dots = count as f32 * (DESKTOP_DOT + DESKTOP_GAP) - DESKTOP_GAP + DESKTOP_DOT_CURRENT - DESKTOP_DOT;
        let label = label - 2.0 * TIP_PAD.0;
        Ok((2.0 * DESKTOP_PAD + dots + DESKTOP_LABEL_GAP + label, height))
    }

    /// Draws the hardware Volume/Mute Direct2D OSD pill.
    pub fn draw_volume_osd(
        &mut self,
        hwnd: HWND,
        dpi: u32,
        palette: &Palette,
        percent: u32,
        muted: bool,
    ) -> Result<()> {
        self.paint(hwnd, dpi, palette, |target, formats, _| {
            background(target, palette, 1.0);
            let size = unsafe { target.rt.GetSize() };
            let pct = percent.min(100);
            let glyph_color = if muted { &palette.subtext } else { &palette.text };
            unsafe { target.brush.SetColor(glyph_color) };
            text(
                &target.rt,
                &target.brush,
                &formats.glyph,
                volume_glyph(pct, muted),
                rect(8.0, 0.0, 34.0, size.height),
            );

            let bar_left = 40.0;
            let bar_right = size.width - 52.0;
            let bar_h = 4.0;
            let bar_top = (size.height - bar_h) / 2.0;
            let track_color = D2D1_COLOR_F {
                a: 0.22,
                ..palette.text
            };
            unsafe {
                target.brush.SetColor(&track_color);
                target.rt.FillRoundedRectangle(
                    &rounded(rect(bar_left, bar_top, bar_right, bar_top + bar_h), bar_h / 2.0),
                    &target.brush,
                );
            }
            let fill_w = (bar_right - bar_left) * (pct as f32 / 100.0);
            if fill_w > 0.5 {
                let fill_color = if muted { &palette.subtext } else { &palette.accent };
                unsafe {
                    target.brush.SetColor(fill_color);
                    target.rt.FillRoundedRectangle(
                        &rounded(rect(bar_left, bar_top, bar_left + fill_w, bar_top + bar_h), bar_h / 2.0),
                        &target.brush,
                    );
                }
            }

            let label = if muted {
                "Muted"
            } else {
                leanshell_render::text::compose(&mut target.status_label, format_args!("{pct}%"))
            };
            unsafe { target.brush.SetColor(&palette.text) };
            text(
                &target.rt,
                &target.brush,
                &formats.small,
                label,
                rect(size.width - 48.0, 0.0, size.width - 8.0, size.height),
            );
            Ok(())
        })
    }

    /// Volume OSD pill size in DIPs.
    pub fn measure_volume_osd(&self) -> (f32, f32) {
        (196.0, 36.0)
    }

    /// Sizes the target to the window, then draws with `f` between BeginDraw and EndDraw.
    fn paint(
        &mut self,
        hwnd: HWND,
        dpi: u32,
        palette: &Palette,
        f: impl FnOnce(&mut Target, &Formats, &mut Vec<u16>) -> Result<()>,
    ) -> Result<()> {
        unsafe {
            let mut client = RECT::default();
            GetClientRect(hwnd, &mut client)?;
            let size = D2D_SIZE_U {
                width: client.right.max(1) as u32,
                height: client.bottom.max(1) as u32,
            };
            let target = match self.target.as_mut() {
                Some(target) => target,
                None => {
                    let rt = self.shared.factory.CreateHwndRenderTarget(
                        &D2D1_RENDER_TARGET_PROPERTIES {
                            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                            pixelFormat: D2D1_PIXEL_FORMAT {
                                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                            },
                            ..Default::default()
                        },
                        &D2D1_HWND_RENDER_TARGET_PROPERTIES {
                            hwnd,
                            pixelSize: size,
                            presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
                        },
                    )?;
                    rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                    self.target.insert(Target {
                        brush: rt.CreateSolidColorBrush(&palette.text, None)?,
                        rt,
                        bitmaps: HashMap::new(),
                        exe_key: String::new(),
                        status_label: String::new(),
                        tray: HashMap::new(),
                        size,
                    })
                }
            };
            if target.size.width != size.width || target.size.height != size.height {
                target.rt.Resize(&size)?;
                target.size = size;
            }
            target.rt.SetDpi(dpi as f32, dpi as f32);
            target.rt.BeginDraw();
            let drawn = f(target, &self.formats, &mut self.label_units);
            let ended = target.rt.EndDraw(None, None);
            let result = drawn.and(ended);
            if result.as_ref().is_err_and(|e| e.code() == D2DERR_RECREATE_TARGET) {
                self.target = None;
                return Ok(());
            }
            result
        }
    }
}

/// A tooltip's text inset, in DIPs.
const TIP_PAD: (f32, f32) = (8.0, 5.0);
/// The desktop pill's dots and spacing, in DIPs.
const DESKTOP_PAD: f32 = 10.0;
const DESKTOP_DOT: f32 = 6.0;
const DESKTOP_DOT_CURRENT: f32 = 16.0;
const DESKTOP_GAP: f32 = 5.0;
const DESKTOP_LABEL_GAP: f32 = 9.0;

fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}
fn rounded(rect: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect,
        radiusX: radius,
        radiusY: radius,
    }
}

/// The rounded highlight behind a hovered or active slot or part.
fn tile(target: &Target, frame: &Frame, left: f32, right: f32, color: &D2D1_COLOR_F) {
    let r = if frame.layout.vertical {
        frame.snap_rect(
            TILE_TOP * frame.layout_scale,
            left,
            TILE_BOTTOM * frame.layout_scale,
            right,
        )
    } else {
        frame.snap_rect(
            left,
            TILE_TOP * frame.layout_scale,
            right,
            TILE_BOTTOM * frame.layout_scale,
        )
    };
    unsafe {
        target.brush.SetColor(color);
        target
            .rt
            .FillRoundedRectangle(&rounded(r, TILE_RADIUS * frame.layout_scale), &target.brush);
    }
}

/// DWM rounds the corners and draws the backdrop; this only tints it.
fn background(target: &Target, palette: &Palette, layout_scale: f32) {
    crate::theme::paint_background(&target.rt, &target.brush, palette, 8.0 * layout_scale);
}

/// Draws a notification icon centered on (`x`, `y`). Its pixels are made
/// for this DPI, so they map one to one onto the screen.
fn tray_icon(target: &mut Target, dpi: u32, shown: &Shown, x: f32, y: f32) -> Result<()> {
    let Some(pixels) = &shown.pixels else { return Ok(()) };
    let key = shown.icon.key();
    let scale = dpi as f32 / 96.0;
    let stale = target.tray.get(&key).is_none_or(|(old, _)| !Arc::ptr_eq(old, pixels));
    unsafe {
        if stale {
            let bitmap = target.rt.CreateBitmap(
                D2D_SIZE_U {
                    width: pixels.width,
                    height: pixels.height,
                },
                Some(pixels.bgra.as_ptr().cast()),
                pixels.width * 4,
                &D2D1_BITMAP_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                },
            )?;
            target.tray.insert(key, (pixels.clone(), bitmap));
        }
        let (width, height) = (pixels.width as f32 / scale, pixels.height as f32 / scale);
        let left = ((x - width / 2.0) * scale).round() / scale;
        let top = ((y - height / 2.0) * scale).round() / scale;
        target.rt.DrawBitmap(
            &target.tray[&key].1,
            Some(&rect(left, top, left + width, top + height)),
            1.0,
            D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            None,
        );
    }
    Ok(())
}

fn draw_flyout(target: &mut Target, formats: &Formats, frame: &FlyoutFrame) -> Result<()> {
    background(target, frame.palette, 1.0);
    let shown = frame.hidden.iter().filter_map(|&index| frame.tray.get(index));
    target
        .tray
        .retain(|key, _| shown.clone().any(|shown| shown.icon.key() == *key));
    let scale = frame.dpi as f32 / 96.0;
    let snap = |dip: f32| (dip * scale).round() / scale;
    let cell = logic::FLYOUT_CELL;
    for (index, shown) in shown.enumerate() {
        let (left, top) = frame.grid.cell(index);
        if frame.hover == Some(index) {
            unsafe {
                target.brush.SetColor(&frame.palette.row_selected);
                target.rt.FillRoundedRectangle(
                    &rounded(
                        rect(
                            snap(left + 2.0),
                            snap(top + 2.0),
                            snap(left + cell - 2.0),
                            snap(top + cell - 2.0),
                        ),
                        TILE_RADIUS,
                    ),
                    &target.brush,
                );
            }
        }
        tray_icon(target, frame.dpi, shown, left + cell / 2.0, top + cell / 2.0)?;
    }
    if let Some((width, top, page)) = frame.grid.footer() {
        let pages = frame.grid.pages();
        let label = if width < 136.0 {
            "›"
        } else {
            let action = if page == pages { "First" } else { "Next" };
            leanshell_render::text::compose(
                &mut target.status_label,
                format_args!("{page} / {pages}   ·   {action} ›"),
            )
        };
        // SAFETY: this brush belongs to the current popup target.
        unsafe {
            target.brush.SetColor(&frame.palette.text);
        }
        text(
            &target.rt,
            &target.brush,
            &formats.small,
            label,
            rect(
                logic::FLYOUT_PAD,
                top,
                width - logic::FLYOUT_PAD,
                frame.grid.size().1 - logic::FLYOUT_PAD,
            ),
        );
    }
    Ok(())
}

/// A one-pixel vertical or horizontal rule at `pos`, between the apps and the status.
fn separator(target: &Target, frame: &Frame, pos: f32) {
    let p = frame.snap(pos);
    let rect = if frame.layout.vertical {
        frame.snap_rect(
            17.0 * frame.layout_scale,
            p,
            39.0 * frame.layout_scale,
            p + frame.hairline(),
        )
    } else {
        frame.snap_rect(
            p,
            17.0 * frame.layout_scale,
            p + frame.hairline(),
            39.0 * frame.layout_scale,
        )
    };
    unsafe {
        target.brush.SetColor(&frame.palette.divider);
        target.rt.FillRectangle(&rect, &target.brush);
    }
}

unsafe fn draw(target: &mut Target, formats: &Formats, frame: &Frame) -> Result<()> {
    unsafe {
        let Frame {
            palette: p,
            items,
            hover,
            app_icon_size,
            scroll,
            ..
        } = frame;
        let running = frame.count();
        if frame.layout.divider() {
            separator(
                target,
                frame,
                frame.layout.left(frame.layout.pinned + 1, frame.layout_scale)
                    - logic::separator_width(frame.layout_scale) / 2.0,
            );
        }
        let foreground = GetForegroundWindow().0 as isize;
        let size = logic::icon_pixels(frame.dpi, *app_icon_size);
        for index in frame.layout.first_slot()..=running {
            let pos = frame.layout.left(index, frame.layout_scale);
            let slot = logic::slot(frame.layout_scale);
            let item = index.checked_sub(1).and_then(|i| items.get(i + scroll));
            let active = item.is_some_and(|item| item.windows.iter().any(|window| window.id.hwnd == foreground));
            if active {
                tile(
                    target,
                    frame,
                    pos + 2.0 * frame.layout_scale,
                    pos + slot - 2.0 * frame.layout_scale,
                    &p.tile,
                );
            }
            if *hover == Some(index) {
                tile(
                    target,
                    frame,
                    pos + 2.0 * frame.layout_scale,
                    pos + slot - 2.0 * frame.layout_scale,
                    &p.row_selected,
                );
            }
            let progress = frame.hover_levels.get(index).copied().unwrap_or(0.0);
            let lift = 2.0 * crate::ease::smoothstep(progress);
            let icon_size = *app_icon_size;
            let icon_rect = if frame.layout.vertical {
                let icon_left = ICON_CENTER_Y * frame.layout_scale - icon_size / 2.0 - lift * frame.layout_scale;
                frame.snap_rect(
                    icon_left,
                    pos + (slot - icon_size) / 2.0,
                    icon_left + icon_size,
                    pos + (slot + icon_size) / 2.0,
                )
            } else {
                let icon_top = ICON_CENTER_Y * frame.layout_scale - icon_size / 2.0 - lift * frame.layout_scale;
                frame.snap_rect(
                    pos + (slot - icon_size) / 2.0,
                    icon_top,
                    pos + (slot + icon_size) / 2.0,
                    icon_top + icon_size,
                )
            };
            let Some(item) = item else {
                // A quiet search affordance leaves the accent to the running indicator.
                target.brush.SetColor(&p.subtext);
                text(&target.rt, &target.brush, &formats.search, "\u{E721}", icon_rect);
                continue;
            };
            if let Some((key, pixels)) = frame.icon(item, size, &mut target.exe_key) {
                let stale = target
                    .bitmaps
                    .get(key)
                    .is_none_or(|old| !Arc::ptr_eq(&old.source, pixels));
                if stale {
                    let bitmap = target.rt.CreateBitmap(
                        D2D_SIZE_U {
                            width: pixels.width,
                            height: pixels.height,
                        },
                        Some(pixels.bgra.as_ptr().cast()),
                        pixels.width * 4,
                        &D2D1_BITMAP_PROPERTIES {
                            pixelFormat: D2D1_PIXEL_FORMAT {
                                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                            },
                            dpiX: 96.0,
                            dpiY: 96.0,
                        },
                    )?;
                    target.bitmaps.insert(
                        key.clone(),
                        CachedIcon {
                            source: pixels.clone(),
                            bitmap,
                            visible: true,
                        },
                    );
                }
                let Some(cached) = target.bitmaps.get_mut(key) else {
                    continue;
                };
                cached.visible = true;
                target.rt.DrawBitmap(
                    &cached.bitmap,
                    Some(&icon_rect),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            } else {
                target.brush.SetColor(&p.tile);
                target.rt.FillRoundedRectangle(&rounded(icon_rect, 6.0), &target.brush);
                target.brush.SetColor(&p.text);
                let mut buf = [0u8; 16];
                let mut len = 0;
                for c in item.app.name.chars().next().unwrap_or('?').to_uppercase() {
                    if len + c.len_utf8() <= buf.len() {
                        len += c.encode_utf8(&mut buf[len..]).len();
                    }
                }
                let initial = std::str::from_utf8(&buf[..len]).unwrap_or("?");
                text(&target.rt, &target.brush, &formats.letter, initial, icon_rect);
            }
            if !item.windows.is_empty() {
                // A dot for running apps, a longer accent dash for the foreground one, and
                // a second dot when the app has more than one window.
                const GAP: f32 = 2.0;
                let marks: &[f32] = match (active, item.windows.len() > 1) {
                    (false, false) => &[3.0],
                    (false, true) => &[3.0, 3.0],
                    (true, false) => &[12.0],
                    (true, true) => &[12.0, 3.0],
                };
                let total = marks.iter().sum::<f32>() + GAP * (marks.len() - 1) as f32;
                let mut mark_pos = pos + slot / 2.0 - total / 2.0 * frame.layout_scale;
                target.brush.SetColor(if active { &p.accent } else { &p.subtext });
                for &mark_len in marks {
                    let mark_rect = if frame.layout.vertical {
                        frame.snap_rect(
                            INDICATOR_TOP * frame.layout_scale,
                            mark_pos,
                            (INDICATOR_TOP + 3.0) * frame.layout_scale,
                            mark_pos + mark_len * frame.layout_scale,
                        )
                    } else {
                        frame.snap_rect(
                            mark_pos,
                            INDICATOR_TOP * frame.layout_scale,
                            mark_pos + mark_len * frame.layout_scale,
                            (INDICATOR_TOP + 3.0) * frame.layout_scale,
                        )
                    };
                    target
                        .rt
                        .FillRoundedRectangle(&rounded(mark_rect, 1.5 * frame.layout_scale), &target.brush);
                    mark_pos += (mark_len + GAP) * frame.layout_scale;
                }
            }
        }
        // The worker owns reusable CPU artwork. Do not retain GPU resources
        // for every app a user has scrolled past during the session.
        target.bitmaps.retain(|_, cached| std::mem::take(&mut cached.visible));
        Ok(())
    }
}

fn popup_label(target: &Target, units: &mut Vec<u16>, format: &IDWriteTextFormat, value: &str, area: D2D_RECT_F) {
    leanshell_render::text::encode_label(units, value);
    // SAFETY: DrawText reads the encoded label during this call.
    unsafe {
        target.rt.DrawText(
            units,
            format,
            &area,
            &target.brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}

fn text(
    rt: &ID2D1HwndRenderTarget,
    brush: &ID2D1SolidColorBrush,
    format: &IDWriteTextFormat,
    value: &str,
    area: D2D_RECT_F,
) {
    let mut stack = [0u16; 64];
    let mut len = 0;
    let mut overflow = false;
    for unit in value.encode_utf16() {
        if len < stack.len() {
            stack[len] = unit;
            len += 1;
        } else {
            overflow = true;
            break;
        }
    }
    if !overflow {
        // SAFETY: `stack[..len]` contains the UTF-16 encoding of `value`.
        unsafe {
            rt.DrawText(
                &stack[..len],
                format,
                &area,
                brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    } else {
        let wide: Vec<u16> = value.encode_utf16().collect();
        // SAFETY: `wide` contains the UTF-16 encoding of `value`.
        unsafe {
            rt.DrawText(
                &wide,
                format,
                &area,
                brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}

/// Segoe Fluent Icons speaker: muted, silent, or one to three waves.
fn volume_glyph(percent: u32, muted: bool) -> &'static str {
    match (muted, percent) {
        (true, _) => "\u{E74F}",
        (_, 0) => "\u{E992}",
        (_, 1..=33) => "\u{E993}",
        (_, 34..=66) => "\u{E994}",
        _ => "\u{E995}",
    }
}

/// Segoe Fluent Icons battery in tenths, from Battery0 (U+EBA0) or BatteryCharging0 (U+EBAB).
fn battery_glyph(percent: u32, charging: bool) -> &'static str {
    const DISCHARGING: [&str; 11] = [
        "\u{EBA0}", "\u{EBA1}", "\u{EBA2}", "\u{EBA3}", "\u{EBA4}", "\u{EBA5}", "\u{EBA6}", "\u{EBA7}", "\u{EBA8}",
        "\u{EBA9}", "\u{EBAA}",
    ];
    const CHARGING: [&str; 11] = [
        "\u{EBAB}", "\u{EBAC}", "\u{EBAD}", "\u{EBAE}", "\u{EBAF}", "\u{EBB0}", "\u{EBB1}", "\u{EBB2}", "\u{EBB3}",
        "\u{EBB4}", "\u{EBB5}",
    ];
    let step = ((percent.min(100) + 5) / 10) as usize;
    if charging { CHARGING[step] } else { DISCHARGING[step] }
}

/// A separator, then the volume, battery and clock, each with a second line.
fn draw_status(target: &mut Target, formats: &Formats, frame: &Frame) -> Result<()> {
    let Frame {
        palette: p,
        status,
        hover_part,
        parts,
        ..
    } = frame;
    target
        .tray
        .retain(|key, _| frame.tray.iter().any(|shown| shown.icon.key() == *key));
    let sep_x = if let Some(panel) = frame.layout.panel {
        panel.parts_start - logic::pad(frame.layout_scale) - logic::separator_width(frame.layout_scale) / 2.0
    } else {
        frame.layout.width(frame.layout_scale) - logic::pad(frame.layout_scale)
            + logic::separator_width(frame.layout_scale) / 2.0
    };
    separator(target, frame, sep_x);
    for &part in parts.iter() {
        let Some(left) = frame.layout.part_left(part, parts, frame.layout_scale) else {
            continue;
        };
        let right = left + part.width_scaled(frame.layout_scale);
        if *hover_part == Some(part) || part == Part::Chevron && frame.flyout_open {
            tile(
                target,
                frame,
                left + 2.0 * frame.layout_scale,
                right - 2.0 * frame.layout_scale,
                &p.row_selected,
            );
        }
        match part {
            Part::Chevron => {
                unsafe { target.brush.SetColor(&p.text) };
                // Up opens the flyout and down closes it, as on the taskbar.
                let glyph = if frame.flyout_open { "\u{E70D}" } else { "\u{E70E}" };
                let area = if frame.layout.vertical {
                    rect(
                        TILE_TOP * frame.layout_scale,
                        left,
                        TILE_BOTTOM * frame.layout_scale,
                        right,
                    )
                } else {
                    rect(
                        left,
                        TILE_TOP * frame.layout_scale,
                        right,
                        TILE_BOTTOM * frame.layout_scale,
                    )
                };
                text(&target.rt, &target.brush, &formats.chevron, glyph, area);
                continue;
            }
            Part::Tray(index) => {
                if let Some(shown) = frame.inline.get(index).and_then(|&i| frame.tray.get(i)) {
                    let (cx, cy) = if frame.layout.vertical {
                        (
                            (TILE_TOP + TILE_BOTTOM) / 2.0 * frame.layout_scale,
                            left + part.width_scaled(frame.layout_scale) / 2.0,
                        )
                    } else {
                        (
                            left + part.width_scaled(frame.layout_scale) / 2.0,
                            (TILE_TOP + TILE_BOTTOM) / 2.0 * frame.layout_scale,
                        )
                    };
                    tray_icon(target, frame.dpi, shown, cx, cy)?;
                }
                continue;
            }
            _ => {}
        }
        let (rt, brush) = (&target.rt, &target.brush);
        let (upper, lower) = if frame.layout.vertical {
            (
                rect(
                    TILE_TOP * frame.layout_scale,
                    left,
                    TILE_BOTTOM * frame.layout_scale,
                    (left + right) / 2.0,
                ),
                rect(
                    TILE_TOP * frame.layout_scale,
                    (left + right) / 2.0,
                    TILE_BOTTOM * frame.layout_scale,
                    right,
                ),
            )
        } else {
            (
                rect(left, UPPER.0 * frame.layout_scale, right, UPPER.1 * frame.layout_scale),
                rect(left, LOWER.0 * frame.layout_scale, right, LOWER.1 * frame.layout_scale),
            )
        };
        unsafe {
            match part {
                Part::Volume => {
                    let Some(volume) = status.volume else { continue };
                    brush.SetColor(&p.text);
                    text(
                        rt,
                        brush,
                        &formats.glyph,
                        volume_glyph(volume.percent, volume.muted),
                        upper,
                    );
                    brush.SetColor(&p.subtext);
                    text(
                        rt,
                        brush,
                        &formats.small,
                        leanshell_render::text::compose(&mut target.status_label, format_args!("{}%", volume.percent)),
                        lower,
                    );
                }
                Part::Battery => {
                    let Some(level) = status.battery else { continue };
                    let low = level.percent <= 20 && !level.charging;
                    brush.SetColor(if low { &RED } else { &p.text });
                    text(
                        rt,
                        brush,
                        &formats.glyph,
                        battery_glyph(level.percent, level.charging),
                        upper,
                    );
                    brush.SetColor(&p.subtext);
                    text(
                        rt,
                        brush,
                        &formats.small,
                        leanshell_render::text::compose(&mut target.status_label, format_args!("{}%", level.percent)),
                        lower,
                    );
                }
                Part::Clock => {
                    brush.SetColor(&p.text);
                    text(rt, brush, &formats.time, &status.time, upper);
                    use leanshell_core::dock::focus::Readout;
                    use leanshell_render::text::compose;
                    let label = match frame.focus {
                        Readout::Idle => status.date.as_str(),
                        Readout::Done => "Done",
                        Readout::Running(n) if frame.layout.vertical => {
                            compose(&mut target.status_label, format_args!("{n}m"))
                        }
                        Readout::Running(n) => compose(&mut target.status_label, format_args!("Focus {n}m")),
                        Readout::Paused(_) if frame.layout.vertical => "Paused",
                        Readout::Paused(n) => compose(&mut target.status_label, format_args!("Hold {n}m")),
                    };
                    brush.SetColor(if frame.focus == Readout::Idle {
                        &p.subtext
                    } else {
                        &p.matched
                    });
                    text(rt, brush, &formats.small, label, lower);
                }
                Part::Chevron | Part::Tray(_) => {}
            }
        }
    }
    Ok(())
}

const RED: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.91,
    g: 0.30,
    b: 0.27,
    a: 1.0,
};

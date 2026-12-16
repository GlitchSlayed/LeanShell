//! The dock's side of the notification area: which icons show where, and
//! their pixels.

use std::collections::HashMap;
use std::sync::Arc;

use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DrawIconEx, GetIconInfo, HICON, ICONINFO};

use super::logic;
use crate::tray_host::{Icon, Key};
use leanshell_core::{IconPixels, icons::pixels};
use windows::core::Owned;

/// An icon the dock shows, with its pixels at the dock's DPI.
pub struct Shown {
    pub icon: Icon,
    pub pixels: Option<Arc<IconPixels>>,
}

/// What a tooltip belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tip {
    Chevron,
    /// An icon in the dock, by its inline position.
    Inline(usize),
    /// An icon in the flyout, by its position there.
    Flyout(usize),
}

/// Explorer's own icons without a callback, such as its volume icon, belong
/// to the system indicators the dock already shows.
fn wanted(icon: &Icon) -> bool {
    icon.visible() && !(icon.callback == 0 && icon.exes.iter().any(|exe| exe.ends_with(r"\explorer.exe")))
}

/// Picks the shown icons, the promoted ones for the dock, and the rest for
/// the flyout, reusing pixels for icons that didn't change.
pub fn update(old: Vec<Shown>, icons: Vec<Icon>, size: i32, limit: usize) -> (Vec<Shown>, Vec<usize>, Vec<usize>) {
    let mut cache: HashMap<Key, (u64, Arc<IconPixels>)> = old
        .into_iter()
        .filter_map(|shown| Some((shown.icon.key(), (shown.icon.revision, shown.pixels?))))
        .collect();
    let shown: Vec<Shown> = icons
        .into_iter()
        .filter(wanted)
        .map(|icon| {
            let cached = cache
                .remove(&icon.key())
                .filter(|(revision, pixels)| *revision == icon.revision && pixels.width == size as u32);
            let pixels = cached.map(|(_, pixels)| pixels).or_else(|| {
                let image = icon.image.as_ref()?;
                icon_pixels(image.0, size).map(Arc::new)
            });
            Shown { icon, pixels }
        })
        .collect();
    let (mut inline, mut hidden) = (Vec::new(), Vec::new());
    arrange(&shown, limit, &mut inline, &mut hidden);
    (shown, inline, hidden)
}

fn promoted(shown: &Shown) -> bool {
    shown.icon.promoted == Some(true) && shown.pixels.is_some()
}

pub fn inline_count(shown: &[Shown], limit: usize) -> usize {
    shown.iter().filter(|item| promoted(item)).take(limit).count()
}

/// Reflow existing pixels when the available span changes. Neither the
/// notification host nor the user's promotion choices need to change.
pub fn arrange(shown: &[Shown], limit: usize, inline: &mut Vec<usize>, hidden: &mut Vec<usize>) {
    split_indices(shown.iter().map(promoted), limit, inline, hidden);
}

fn split_indices(
    eligible: impl IntoIterator<Item = bool>,
    limit: usize,
    inline: &mut Vec<usize>,
    hidden: &mut Vec<usize>,
) {
    inline.clear();
    hidden.clear();
    for (i, promoted) in eligible.into_iter().enumerate() {
        if promoted && inline.len() < limit {
            inline.push(i);
        } else {
            hidden.push(i);
        }
    }
}

/// The largest size an icon is drawn at before resampling. Tray icons are
/// rarely over 64 px, and an app's oversized icon must not cost the dock
/// hundreds of megabytes.
const MAX_NATIVE: i32 = 256;

/// The physical pixel size of a tray icon at `dpi`.
pub fn icon_size(dpi: u32) -> i32 {
    (logic::TRAY_ICON * dpi as f32 / 96.0).round() as i32
}

/// Renders an icon onto black and onto white: their difference is its
/// coverage, so alpha icons and old masked icons both come out right.
/// The result is premultiplied BGRA.
///
/// The icon is drawn at the size its app gave it and only then resampled,
/// because `DrawIconEx` scales with nearest-neighbor and makes tray icons
/// look pixelated.
pub fn icon_pixels(icon: HICON, size: i32) -> Option<IconPixels> {
    pixels::byte_len(size, size)?;
    let native = native_size(icon)
        .filter(|&native| native > 0)
        .map_or(size, |native| native.min(MAX_NATIVE.max(size)));
    let black = draw_on(icon, native, 0x00)?;
    let white = draw_on(icon, native, 0xFF)?;
    pixels::resample(pixels::from_coverage(native, black, &white)?, size)
}

/// The pixel size of the icon's own bitmap, before any drawing scales it.
fn native_size(icon: HICON) -> Option<i32> {
    // SAFETY: the tray retains the icon through this call. GetIconInfo
    // transfers ownership of each non-null bitmap; neither is selected.
    unsafe {
        let mut info = ICONINFO::default();
        if GetIconInfo(icon, &mut info).is_err() {
            return None;
        }
        // A monochrome icon has only a mask, twice as tall as the icon.
        let color = Owned::new(info.hbmColor);
        let mask = Owned::new(info.hbmMask);
        let monochrome = color.is_invalid();
        let bitmap = if monochrome { *mask } else { *color };
        let mut bm = BITMAP::default();
        let measured = GetObjectW(
            bitmap.into(),
            size_of::<BITMAP>() as i32,
            Some((&mut bm as *mut BITMAP).cast()),
        ) == size_of::<BITMAP>() as i32;
        let height = if monochrome { bm.bmHeight / 2 } else { bm.bmHeight };
        (measured && bm.bmWidth > 0 && height > 0).then(|| bm.bmWidth.max(height))
    }
}

struct MemoryDc(HDC);
impl Drop for MemoryDc {
    fn drop(&mut self) {
        // SAFETY: the compatible DC is ours, after any selected bitmap is restored.
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

struct Selection(HDC, HGDIOBJ);
impl Drop for Selection {
    fn drop(&mut self) {
        // SAFETY: restore the original bitmap before either owner is dropped.
        unsafe {
            SelectObject(self.0, self.1);
        }
    }
}

/// The icon drawn at `size` pixels over a gray `level` background, as BGRA rows.
fn draw_on(icon: HICON, size: i32, level: u8) -> Option<Vec<u8>> {
    let len = pixels::byte_len(size, size)?;
    // SAFETY: the caller keeps the HICON alive. Our top-down DIB stores
    // exactly len bytes. Rust borrows end before drawing and resume only
    // after GDI flushes; selection drops before the bitmap and memory DC.
    unsafe {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size, // Top-down rows.
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let dc = MemoryDc(dc);
        let mut bits = std::ptr::null_mut();
        let bitmap = Owned::new(CreateDIBSection(Some(dc.0), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?);
        if bits.is_null() {
            return None;
        }
        let previous = SelectObject(dc.0, (*bitmap).into());
        if previous.is_invalid() {
            return None;
        }
        let _selection = Selection(dc.0, previous);
        std::slice::from_raw_parts_mut(bits.cast::<u8>(), len).fill(level);
        let drawn = DrawIconEx(dc.0, 0, 0, icon, size, size, 0, None, DI_NORMAL).is_ok();
        if !GdiFlush().as_bool() || !drawn {
            return None;
        }
        Some(std::slice::from_raw_parts(bits.cast::<u8>(), len).to_vec())
    }
}

/// Loads shell artwork for the exact physical size used by the dock.
pub fn app_pixels(path: &str, size: i32) -> Option<IconPixels> {
    use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName};
    use windows::core::PCWSTR;
    let length = pixels::byte_len(size, size)?;
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    // SAFETY: the worker owns the COM apartment and the null-terminated
    // path lives through the call. load_icon checks dimensions and row count.
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let source = crate::indexer::load_icon(&item, size.max(64))?;
        if source.width == size as u32 && source.height == size as u32 {
            return Some(source);
        }
        let mut bgra = vec![0; length];
        for y in 0..size as usize {
            for x in 0..size as usize {
                let sx = ((x as f32 + 0.5) * source.width as f32 / size as f32 - 0.5).max(0.0);
                let sy = ((y as f32 + 0.5) * source.height as f32 / size as f32 - 0.5).max(0.0);
                let (ix, iy) = (sx as u32, sy as u32);
                for c in 0..4 {
                    let at = |x: u32, y: u32| {
                        source.bgra
                            [((y.min(source.height - 1) * source.width + x.min(source.width - 1)) * 4) as usize + c]
                            as f32
                    };
                    let top = at(ix, iy) * (1.0 - sx.fract()) + at(ix + 1, iy) * sx.fract();
                    let bottom = at(ix, iy + 1) * (1.0 - sx.fract()) + at(ix + 1, iy + 1) * sx.fract();
                    bgra[(y * size as usize + x) * 4 + c] =
                        (top * (1.0 - sy.fract()) + bottom * sy.fract()).round() as u8;
                }
            }
        }
        Some(IconPixels {
            width: size as u32,
            height: size as u32,
            bgra,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_tray_preserves_flyout_order_and_recovers_promoted_icons() {
        let (mut inline, mut hidden) = (vec![], vec![]);
        let eligible = [false, true, false, true, false];
        for (limit, row, flyout) in [
            (5, vec![1, 3], vec![0, 2, 4]),
            (1, vec![1], vec![0, 2, 3, 4]),
            (0, vec![], vec![0, 1, 2, 3, 4]),
            (5, vec![1, 3], vec![0, 2, 4]),
        ] {
            split_indices(eligible, limit, &mut inline, &mut hidden);
            assert_eq!(inline, row);
            assert_eq!(hidden, flyout);
        }
        split_indices([], 5, &mut inline, &mut hidden);
        assert!(inline.is_empty() && hidden.is_empty());
    }
}

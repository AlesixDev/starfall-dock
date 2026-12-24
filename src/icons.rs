//! Icon extraction and cache.
//!
//! Every icon is obtained via GDI (`HBITMAP`/`HICON` → `GetDIBits`): no image
//! file is ever decoded, so no decoding crate is needed. Icons are cached once
//! at a fixed source size (`SOURCE_PX`) and rescaled when rendering; the shell
//! is never queried again on DPI changes.

use std::collections::HashMap;

use tiny_skia::Pixmap;
use windows::Win32::Foundation::{HWND, LPARAM, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, GetDIBits, GetObjectW,
    HBITMAP, ReleaseDC,
};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
use windows::Win32::UI::Shell::{
    IShellItem, IShellItemImageFactory, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON,
    SHGFI_USEFILEATTRIBUTES, SHGSI_ICON, SHGSI_LARGEICON, SHGetFileInfoW, SHGetStockIconInfo,
    SHSTOCKICONID, SHSTOCKICONINFO, SIID_APPLICATION, SIID_DESKTOPPC, SIID_RECYCLER,
    SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GCLP_HICON, GetClassLongPtrW, GetIconInfo, HICON, ICON_BIG, ICONINFO, SMTO_ABORTIFHUNG,
    SendMessageTimeoutW, WM_GETICON,
};
use windows::core::{Interface, PCWSTR};

use crate::taskbar::PinSource;
use crate::util::{GdiObjGuard, IconGuard, wide};

/// Source size every icon is cached at. Fixed on purpose: asking the shell for
/// a different size on every `WM_DPICHANGED` would be slow and cause flicker.
pub const SOURCE_PX: i32 = 128;

pub struct CachedIcon {
    /// Original at `SOURCE_PX`, the only copy that comes from the shell. Used
    /// only for the few magnified icons, which need an arbitrary scale.
    pub source: Pixmap,
    /// Prescaled to the current base size. Icons at rest are copied from here
    /// 1:1, unfiltered, which is the cheap path.
    pub base: Option<Pixmap>,
}

#[derive(Default)]
pub struct IconCache {
    map: HashMap<String, CachedIcon>,
    /// Size `base` is prescaled to. Changes with the DPI or the `icon_size`
    /// setting, never per frame.
    base_px: u32,
}

impl IconCache {
    pub fn get(&self, key: &str) -> Option<&CachedIcon> {
        self.map.get(key)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.map.contains_key(key)
    }

    pub fn insert(&mut self, key: String, source: Pixmap) {
        let base = downscale(&source, self.base_px);
        self.map.insert(key, CachedIcon { source, base });
    }

    /// Drops the entries that no longer match any dock item.
    pub fn retain_keys(&mut self, keys: &[String]) {
        self.map.retain(|k, _| keys.iter().any(|want| want == k));
    }
}

/// Regenerates the prescaled icons if the base size changed. Without this,
/// every frame would have to minify 128px → ~48px with bilinear filtering for
/// *all* the icons, not just the magnified ones.
pub fn ensure_base(state: &mut crate::AppState, base_px: u32) {
    let base_px = base_px.max(1);
    if state.icon_cache.base_px == base_px {
        return;
    }
    state.icon_cache.base_px = base_px;
    for icon in state.icon_cache.map.values_mut() {
        icon.base = downscale(&icon.source, base_px);
    }
    state.dirty = true;
}

fn downscale(source: &Pixmap, base_px: u32) -> Option<Pixmap> {
    if base_px == 0 {
        return None;
    }
    let mut out = Pixmap::new(base_px, base_px)?;
    let k = base_px as f32 / source.width() as f32;
    out.draw_pixmap(
        0,
        0,
        source.as_ref(),
        &tiny_skia::PixmapPaint {
            quality: tiny_skia::FilterQuality::Bilinear,
            ..Default::default()
        },
        tiny_skia::Transform::from_scale(k, k),
        None,
    );
    Some(out)
}

/// Loads the icons missing for the current items and drops the leftovers.
/// Idempotent: calling it after each `reload()` costs nothing if nothing
/// changed.
pub fn preload(state: &mut crate::AppState) {
    let keys: Vec<String> = state.items.iter().map(|i| i.icon_key.clone()).collect();
    state.icon_cache.retain_keys(&keys);

    for idx in 0..state.items.len() {
        let key = state.items[idx].icon_key.clone();
        if state.icon_cache.contains(&key) {
            continue;
        }
        if let Some(pixmap) = extract(&state.items[idx].source) {
            state.icon_cache.insert(key, pixmap);
        }
    }
}

fn extract(source: &PinSource) -> Option<Pixmap> {
    match source {
        PinSource::Trash => stock_icon(SIID_RECYCLER),
        PinSource::ShowDesktop => stock_icon(SIID_DESKTOPPC),
        PinSource::App { hwnd, .. } => source
            .shell_item()
            .and_then(|item| from_shell_item(&item))
            .or_else(|| window_icon(HWND(*hwnd as *mut _)))
            .or_else(|| stock_icon(SIID_APPLICATION)),
        PinSource::Pidl { .. } | PinSource::Lnk { .. } => source
            .shell_item()
            .and_then(|item| from_shell_item(&item))
            .or_else(|| source.fs_path().and_then(file_icon)),
    }
}

/// Icon declared by the window. The handle belongs to the other app: it is not
/// destroyed.
fn window_icon(hwnd: HWND) -> Option<Pixmap> {
    unsafe {
        let mut icon = 0usize;
        SendMessageTimeoutW(
            hwnd,
            WM_GETICON,
            WPARAM(ICON_BIG as usize),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            100,
            Some(&mut icon),
        );
        if icon == 0 {
            icon = GetClassLongPtrW(hwnd, GCLP_HICON);
        }
        (icon != 0).then(|| hicon_to_pixmap(HICON(icon as *mut _)))?
    }
}

/// Main path: `IShellItemImageFactory::GetImage` at 128px, which returns a
/// 32bpp `HBITMAP` with real alpha.
fn from_shell_item(item: &IShellItem) -> Option<Pixmap> {
    unsafe {
        let factory: IShellItemImageFactory = item.cast().ok()?;
        let hbm = factory
            .GetImage(
                SIZE {
                    cx: SOURCE_PX,
                    cy: SOURCE_PX,
                },
                SIIGBF_RESIZETOFIT | SIIGBF_ICONONLY,
            )
            .ok()?;
        let _guard = GdiObjGuard(hbm.into());
        hbitmap_to_pixmap(hbm)
    }
}

/// Fallback: `SHGetFileInfoW` → `HICON`. Lower resolution, but it answers for
/// paths `IShellItemImageFactory` rejects.
fn file_icon(path: &std::path::Path) -> Option<Pixmap> {
    unsafe {
        let wpath = wide(&path.to_string_lossy());
        let mut info = SHFILEINFOW::default();
        let ok = SHGetFileInfoW(
            PCWSTR(wpath.as_ptr()),
            FILE_ATTRIBUTE_NORMAL,
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES,
        );
        if ok == 0 || info.hIcon.is_invalid() {
            return None;
        }
        let guard = IconGuard(info.hIcon);
        hicon_to_pixmap(guard.0)
    }
}

fn stock_icon(id: SHSTOCKICONID) -> Option<Pixmap> {
    unsafe {
        let mut info = SHSTOCKICONINFO {
            cbSize: size_of::<SHSTOCKICONINFO>() as u32,
            ..Default::default()
        };
        SHGetStockIconInfo(id, SHGSI_ICON | SHGSI_LARGEICON, &mut info).ok()?;
        if info.hIcon.is_invalid() {
            return None;
        }
        let guard = IconGuard(info.hIcon);
        hicon_to_pixmap(guard.0)
    }
}

// ---------------------------------------------------------------------------
// GDI → premultiplied RGBA
// ---------------------------------------------------------------------------

/// `GetDIBits` on an `HBITMAP`, always asking for 32bpp top-down. Returns BGRA
/// with *straight* (not premultiplied) alpha, as GDI delivers it.
fn dib_bits(hbm: HBITMAP, width: i32, height: i32) -> Option<Vec<u8>> {
    unsafe {
        let hdc = GetDC(None);
        if hdc.is_invalid() {
            return None;
        }

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Negative = top-down, so row 0 is the top one, matching the
                // row order of `Pixmap`.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut buf = vec![0u8; (width as usize) * (height as usize) * 4];
        let lines = GetDIBits(
            hdc,
            hbm,
            0,
            height as u32,
            Some(buf.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, hdc);

        if lines == 0 { None } else { Some(buf) }
    }
}

fn bitmap_size(hbm: HBITMAP) -> Option<(i32, i32)> {
    unsafe {
        let mut bm = BITMAP::default();
        let got = GetObjectW(
            hbm.into(),
            size_of::<BITMAP>() as i32,
            Some((&raw mut bm).cast()),
        );
        if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
            return None;
        }
        Some((bm.bmWidth, bm.bmHeight))
    }
}

/// Converts BGRA with straight alpha to a `Pixmap` (premultiplied RGBA, which
/// is what tiny-skia expects).
fn bgra_to_pixmap(bgra: &[u8], width: i32, height: i32) -> Option<Pixmap> {
    let mut pixmap = Pixmap::new(width as u32, height as u32)?;
    let dst = pixmap.data_mut();
    for (src, dst) in bgra
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0)
    {
        let (b, g, r, a) = (src[0] as u32, src[1] as u32, src[2] as u32, src[3] as u32);
        dst[0] = ((r * a + 127) / 255) as u8;
        dst[1] = ((g * a + 127) / 255) as u8;
        dst[2] = ((b * a + 127) / 255) as u8;
        dst[3] = a as u8;
    }
    Some(pixmap)
}

fn hbitmap_to_pixmap(hbm: HBITMAP) -> Option<Pixmap> {
    let (w, h) = bitmap_size(hbm)?;
    let mut bgra = dib_bits(hbm, w, h)?;
    // Some providers return 32bpp with a zeroed alpha channel: without this
    // rescue the icon would be completely invisible.
    if bgra.as_chunks::<4>().0.iter().all(|px| px[3] == 0) {
        for px in bgra.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }
    bgra_to_pixmap(&bgra, w, h)
}

/// `HICON` → `Pixmap`. If the color bitmap has no real alpha, it is synthesized
/// from the AND mask, where white = transparent.
pub fn hicon_to_pixmap(hicon: HICON) -> Option<Pixmap> {
    unsafe {
        let mut info = ICONINFO::default();
        GetIconInfo(hicon, &mut info).ok()?;
        let _color_guard = (!info.hbmColor.is_invalid()).then(|| GdiObjGuard(info.hbmColor.into()));
        let _mask_guard = (!info.hbmMask.is_invalid()).then(|| GdiObjGuard(info.hbmMask.into()));

        if info.hbmColor.is_invalid() {
            // Monochrome icon: the mask is twice as tall (AND on top, XOR
            // below). Not worth reconstructing.
            return None;
        }

        let (w, h) = bitmap_size(info.hbmColor)?;
        let mut bgra = dib_bits(info.hbmColor, w, h)?;

        if bgra.as_chunks::<4>().0.iter().all(|px| px[3] == 0) {
            match dib_bits(info.hbmMask, w, h) {
                Some(mask) => {
                    for (px, m) in bgra
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(mask.as_chunks::<4>().0)
                    {
                        // In the AND mask, white (bit 1) marks the pixel as
                        // transparent.
                        px[3] = if m[0] | m[1] | m[2] != 0 { 0 } else { 255 };
                    }
                }
                None => {
                    for px in bgra.as_chunks_mut::<4>().0 {
                        px[3] = 255;
                    }
                }
            }
        }

        bgra_to_pixmap(&bgra, w, h)
    }
}

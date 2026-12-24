//! Text on a translucent `Pixmap`, in Geist and with DirectWrite.
//!
//! tiny-skia does not rasterize fonts, and GDI distorts small letters to fit
//! them to the pixel grid. DirectWrite respects their shape and also finds a
//! replacement on its own for what Geist lacks (Japanese, emoji…), which does
//! show up in window titles.
//!
//! Direct2D draws white on black in a separate bitmap, and that brightness is
//! used as coverage to composite the color onto the `Pixmap`.

use tiny_skia::Pixmap;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory,
    ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_METRICS,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory5, IDWriteFontCollection,
    IDWriteFontSetBuilder1, IDWriteTextFormat, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, HBITMAP, HDC, HGDIOBJ, SelectObject,
};
use windows::core::{Interface, PCWSTR, Result, w};
use windows_numerics::Vector2;

/// License in `assets/Geist-OFL.txt`.
static GEIST: &[u8] = include_bytes!("../assets/Geist-Medium.ttf");

const TEXT_PX: f32 = 12.5;
const ICON_PX: f32 = 14.0;
/// Margin at the sides of the mask: some letters overflow their box.
const BLEED: i32 = 2;

#[derive(Clone, Copy)]
pub enum Font {
    Text,
    /// "Segoe Fluent Icons" glyphs.
    Icon,
}

/// What is expensive to create and does not depend on size or DPI.
#[derive(Clone)]
struct Shared {
    dwrite: IDWriteFactory5,
    d2d: ID2D1Factory,
    /// `None` if Geist could not be loaded: Segoe UI is used.
    geist: Option<IDWriteFontCollection>,
}

thread_local! {
    static SHARED: Option<Shared> = Shared::new().ok();
}

impl Shared {
    fn new() -> Result<Shared> {
        unsafe {
            let dwrite: IDWriteFactory5 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let d2d = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let geist = load_geist(&dwrite).ok();
            Ok(Shared { dwrite, d2d, geist })
        }
    }
}

/// Private collection with the embedded font: no need to install it.
fn load_geist(dwrite: &IDWriteFactory5) -> Result<IDWriteFontCollection> {
    unsafe {
        let loader = dwrite.CreateInMemoryFontFileLoader()?;
        dwrite.RegisterFontFileLoader(&loader)?;
        let file = loader.CreateInMemoryFontFileReference(
            dwrite,
            GEIST.as_ptr().cast(),
            GEIST.len() as u32,
            None,
        )?;
        let builder: IDWriteFontSetBuilder1 = dwrite.CreateFontSetBuilder()?;
        builder.AddFontFile(&file)?;
        let set = builder.CreateFontSet()?;
        dwrite.CreateFontCollectionFromFontSet(&set)?.cast()
    }
}

pub struct TextRenderer {
    dwrite: IDWriteFactory5,
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    text: IDWriteTextFormat,
    icon: IDWriteTextFormat,
    mask: Mask,
}

impl TextRenderer {
    /// `width`×`height` is the most a text can take up.
    pub fn new(width: i32, height: i32, scale: f32) -> Option<TextRenderer> {
        let shared = SHARED.with(Clone::clone)?;
        let mask = Mask::new(width + BLEED * 2, height)?;
        Self::build(shared, mask, scale).ok()
    }

    fn build(shared: Shared, mask: Mask, scale: f32) -> Result<TextRenderer> {
        let format = |face: PCWSTR,
                      fonts: Option<&IDWriteFontCollection>,
                      weight: DWRITE_FONT_WEIGHT,
                      px: f32|
         -> Result<IDWriteTextFormat> {
            unsafe {
                let format = shared.dwrite.CreateTextFormat(
                    face,
                    fonts,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    px * scale,
                    w!(""),
                )?;
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                Ok(format)
            }
        };
        let face = if shared.geist.is_some() {
            w!("Geist")
        } else {
            w!("Segoe UI")
        };
        let text = format(
            face,
            shared.geist.as_ref(),
            DWRITE_FONT_WEIGHT_MEDIUM,
            TEXT_PX,
        )?;
        let icon = format(
            w!("Segoe Fluent Icons"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            ICON_PX,
        )?;
        unsafe {
            let target = shared
                .d2d
                .CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                    // It's just a couple of words: not worth waking the GPU.
                    r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_IGNORE,
                    },
                    // Everything is already measured in physical pixels.
                    dpiX: 96.0,
                    dpiY: 96.0,
                    ..Default::default()
                })?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let white = D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 1.0,
            };
            let brush = target.CreateSolidColorBrush(&white, None)?;
            Ok(TextRenderer {
                dwrite: shared.dwrite,
                target,
                brush,
                text,
                icon,
                mask,
            })
        }
    }

    /// The laid-out text, with its width and height in pixels.
    fn layout(&self, font: Font, text: &str) -> Option<(IDWriteTextLayout, i32, i32)> {
        let format = match font {
            Font::Text => &self.text,
            Font::Icon => &self.icon,
        };
        let units: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let layout = self
                .dwrite
                .CreateTextLayout(
                    &units,
                    format,
                    self.mask.width as f32,
                    self.mask.height as f32,
                )
                .ok()?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics).ok()?;
            let w = metrics.widthIncludingTrailingWhitespace.ceil() as i32;
            let h = metrics.height.ceil() as i32;
            Some((
                layout,
                w.min(self.mask.width - BLEED * 2),
                h.min(self.mask.height),
            ))
        }
    }

    pub fn measure(&self, font: Font, text: &str) -> (i32, i32) {
        self.layout(font, text).map_or((0, 0), |(_, w, h)| (w, h))
    }

    /// Draws at `x`, vertically centered on `center_y`.
    pub fn draw(
        &self,
        pixmap: &mut Pixmap,
        font: Font,
        text: &str,
        x: i32,
        center_y: i32,
        rgb: [u8; 3],
    ) {
        let Some((layout, w, h)) = self.layout(font, text) else {
            return;
        };
        let w = w + BLEED * 2;
        let area = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        let drawn = unsafe {
            self.target.BindDC(self.mask.hdc, &area).and_then(|_| {
                self.target.BeginDraw();
                self.target.Clear(Some(&D2D1_COLOR_F {
                    a: 1.0,
                    ..Default::default()
                }));
                self.target.DrawTextLayout(
                    Vector2 {
                        x: BLEED as f32,
                        y: 0.0,
                    },
                    &layout,
                    &self.brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
                self.target.EndDraw(None, None)
            })
        };
        if drawn.is_err() {
            return;
        }

        let mask = self.mask.pixels();
        let stride = self.mask.width as usize * 4;
        let (pw, ph) = (pixmap.width() as i32, pixmap.height() as i32);
        let (left, top) = (x - BLEED, center_y - h / 2);
        let data = pixmap.data_mut();
        for row in 0..h {
            let y = top + row;
            if !(0..ph).contains(&y) {
                continue;
            }
            for col in 0..w {
                let px = left + col;
                let cover = mask[row as usize * stride + col as usize * 4 + 1] as u32;
                if cover == 0 || !(0..pw).contains(&px) {
                    continue;
                }
                let at = (y as usize * pw as usize + px as usize) * 4;
                let keep = 255 - cover;
                let dst = &mut data[at..at + 4];
                for (d, c) in dst.iter_mut().zip([rgb[0], rgb[1], rgb[2], 255]) {
                    *d = ((c as u32 * cover + *d as u32 * keep + 127) / 255) as u8;
                }
            }
        }
    }
}

/// Scratch bitmap where Direct2D leaves the text coverage.
struct Mask {
    hdc: HDC,
    hbm: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl Mask {
    fn new(width: i32, height: i32) -> Option<Mask> {
        let (width, height) = (width.max(1), height.max(1));
        unsafe {
            let hdc = CreateCompatibleDC(None);
            if hdc.is_invalid() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let Ok(hbm) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(hdc);
                return None;
            };
            Some(Mask {
                hdc,
                hbm,
                old_bitmap: SelectObject(hdc, hbm.into()),
                bits: bits.cast(),
                width,
                height,
            })
        }
    }

    fn pixels(&self) -> &[u8] {
        // SAFETY: the section is `width * height * 4` bytes long and lives as
        // long as `self`; `GdiFlush` guarantees there are no pending writes.
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts(self.bits, self.width as usize * self.height as usize * 4)
        }
    }
}

impl Drop for Mask {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old_bitmap);
            let _ = DeleteObject(self.hbm.into());
            let _ = DeleteDC(self.hdc);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_font_is_used() {
        let shared = Shared::new().unwrap();
        let geist = shared.geist.expect("Geist no cargó");
        let (mut index, mut exists) = (0, Default::default());
        unsafe { geist.FindFamilyName(w!("Geist"), &mut index, &mut exists) }.unwrap();
        assert!(exists.as_bool());
    }

    #[test]
    fn draws_opaque_text_on_transparent_background() {
        let text = TextRenderer::new(200, 32, 1.0).unwrap();
        let mut pixmap = Pixmap::new(200, 32).unwrap();
        text.draw(&mut pixmap, Font::Text, "Hola 日本", 4, 16, [255; 3]);
        assert!(pixmap.pixels().iter().any(|p| p.alpha() > 200));
        assert_eq!(pixmap.pixel(199, 0).unwrap().alpha(), 0);
        assert!(text.measure(Font::Text, "Hola mundo").0 > text.measure(Font::Text, "Hola").0);
    }
}

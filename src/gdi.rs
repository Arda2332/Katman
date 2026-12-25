//! Küçük, güvenli GDI sarmalayıcıları (RAII).
//!
//! GDI kaynakları (DC, bitmap, font, fırça) elle serbest bırakılmazsa sızar.
//! Buradaki her tür, `Drop` içinde kendi kaynağını temizler; böylece `?` ile
//! erken dönüşlerde bile sızıntı olmaz.
//!
//! Not: Yerel değişkenler ters bildirim sırasıyla düşürülür. Bu yüzden
//! `SelectGuard`, seçtiği nesneden ve DC'den **sonra** tanımlanmalıdır.

use std::ptr::null_mut;

use anyhow::{bail, Context, Result};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, FF_SWISS, FW_BOLD, FW_NORMAL, FW_SEMIBOLD,
    HBITMAP, HDC, HGDIOBJ, OUT_DEFAULT_PRECIS,
};

/// `RGB(r, g, b)` makrosunun karşılığı.
pub const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

/// Tüm ekranın aygıt bağlamı (`GetDC(NULL)`).
pub struct ScreenDc(HDC);

impl ScreenDc {
    pub fn acquire() -> Result<Self> {
        let dc = unsafe { GetDC(HWND::default()) };
        if dc.is_invalid() {
            bail!("Ekran aygıt bağlamı (DC) alınamadı");
        }
        Ok(Self(dc))
    }

    pub fn raw(&self) -> HDC {
        self.0
    }
}

impl Drop for ScreenDc {
    fn drop(&mut self) {
        unsafe {
            ReleaseDC(HWND::default(), self.0);
        }
    }
}

/// Bellek içi (off-screen) aygıt bağlamı.
pub struct MemoryDc(HDC);

impl MemoryDc {
    pub fn compatible_with(dc: HDC) -> Result<Self> {
        let mem = unsafe { CreateCompatibleDC(dc) };
        if mem.is_invalid() {
            bail!("Bellek DC'si oluşturulamadı");
        }
        Ok(Self(mem))
    }

    pub fn raw(&self) -> HDC {
        self.0
    }
}

impl Drop for MemoryDc {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

/// Yukarıdan aşağıya (top-down), 32 bit BGRA piksel tamponlu DIB section.
pub struct DibSection {
    handle: HBITMAP,
    bits: *mut u8,
    len: usize,
}

impl DibSection {
    pub fn new(dc: HDC, width: i32, height: i32) -> Result<Self> {
        if width <= 0 || height <= 0 {
            bail!("Geçersiz bitmap boyutu: {width}x{height}");
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Negatif yükseklik => satırlar yukarıdan aşağıya sıralı.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits = null_mut();
        let handle =
            unsafe { CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0) }
                .context("CreateDIBSection başarısız")?;
        if bits.is_null() {
            unsafe {
                let _ = DeleteObject(handle);
            }
            bail!("DIB piksel tamponu ayrılamadı");
        }

        Ok(Self {
            handle,
            bits: bits.cast(),
            len: width as usize * height as usize * 4,
        })
    }

    pub fn as_gdi_object(&self) -> HGDIOBJ {
        HGDIOBJ(self.handle.0)
    }

    /// BGRA piksel verisi. Çağırmadan önce `GdiFlush()` yapılmalıdır.
    pub fn pixels(&self) -> &[u8] {
        // SAFETY: `bits`, `handle` yaşadığı sürece geçerli ve `len` bayt uzunluğundadır.
        unsafe { std::slice::from_raw_parts(self.bits, self.len) }
    }

    pub fn pixels_mut(&mut self) -> &mut [u8] {
        // SAFETY: bkz. `pixels`; `&mut self` tekil erişimi garanti eder.
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.len) }
    }
}

impl Drop for DibSection {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.handle);
        }
    }
}

/// Sahipli GDI nesnesi (font, fırça…). Düşürülünce silinir.
pub struct GdiObject(HGDIOBJ);

impl GdiObject {
    /// Segoe UI, yarı kalın, Windows ClearType alt-piksel keskinlikli font.
    /// `px_height`: fiziksel piksel cinsinden karakter (em) yüksekliği.
    pub fn ui_font(px_height: i32) -> Result<Self> {
        Self::ui_font_weighted(px_height, FW_SEMIBOLD.0 as i32)
    }

    /// Segoe UI, normal ağırlıklı ClearType font.
    pub fn ui_font_regular(px_height: i32) -> Result<Self> {
        Self::ui_font_weighted(px_height, FW_NORMAL.0 as i32)
    }

    /// Segoe UI, kalın (bold) ClearType font.
    pub fn ui_font_bold(px_height: i32) -> Result<Self> {
        Self::ui_font_weighted(px_height, FW_BOLD.0 as i32)
    }

    fn ui_font_weighted(px_height: i32, weight: i32) -> Result<Self> {
        let font = unsafe {
            CreateFontW(
                -px_height.max(1),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET.0 as u32,
                OUT_DEFAULT_PRECIS.0 as u32,
                CLIP_DEFAULT_PRECIS.0 as u32,
                CLEARTYPE_QUALITY.0 as u32,
                (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                w!("Segoe UI"),
            )
        };
        if font.is_invalid() {
            bail!("Font oluşturulamadı");
        }
        Ok(Self(HGDIOBJ(font.0)))
    }

    pub fn raw(&self) -> HGDIOBJ {
        self.0
    }
}

impl Drop for GdiObject {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.0);
        }
    }
}

/// Bir nesneyi DC'ye seçer; düşürülünce önceki nesneyi geri seçer.
pub struct SelectGuard {
    dc: HDC,
    previous: HGDIOBJ,
}

impl SelectGuard {
    pub fn new(dc: HDC, object: HGDIOBJ) -> Self {
        let previous = unsafe { SelectObject(dc, object) };
        Self { dc, previous }
    }
}

impl Drop for SelectGuard {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
        }
    }
}

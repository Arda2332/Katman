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
use windows::core::{w, GUID};
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, FF_MODERN, FF_SWISS, FIXED_PITCH, FW_BOLD,
    FW_NORMAL, FW_SEMIBOLD, HBITMAP, HDC, HGDIOBJ, OUT_DEFAULT_PRECIS,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, GUID_WICPixelFormat32bppRGBA,
    IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapInterpolationModeHighQualityCubic,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};

/// `.exe` içine gömülü ana Katman logosu (`assets/icon.png`).
pub const EMBEDDED_ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

/// Gömülü `assets/icon.png` görselini WIC yüksek kaliteli kübik ölçekleme ile
/// `target_size × target_size` 32-bit RGBA piksel tamponuna çözer.
pub fn decode_embedded_icon_rgba(target_size: u32) -> Result<Vec<u8>> {
    decode_embedded_png_wic(EMBEDDED_ICON_PNG, target_size, &GUID_WICPixelFormat32bppRGBA)
}

/// Gömülü `assets/icon.png` görselini WIC yüksek kaliteli kübik ölçekleme ile
/// `target_size × target_size` 32-bit BGRA piksel tamponuna çözer.
pub fn decode_embedded_icon_bgra(target_size: u32) -> Result<Vec<u8>> {
    decode_embedded_png_wic(EMBEDDED_ICON_PNG, target_size, &GUID_WICPixelFormat32bppBGRA)
}

fn decode_embedded_png_wic(
    png_bytes: &[u8],
    target_size: u32,
    pixel_format: &GUID,
) -> Result<Vec<u8>> {
    let size = target_size.max(1);
    unsafe {
        // Ana iş parçacığında RoInitialize zaten çalışmışsa RPC_E_CHANGED_MODE dönebilir; sorun değil.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .context("WIC ImagingFactory oluşturulamadı")?;
        let stream = factory.CreateStream().context("WIC akışı oluşturulamadı")?;
        stream
            .InitializeFromMemory(png_bytes)
            .context("Gömülü PNG bellek akışına yüklenemedi")?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .context("Gömülü PNG çözücü oluşturulamadı")?;
        let frame = decoder.GetFrame(0).context("PNG karesi okunamadı")?;

        let scaler = factory
            .CreateBitmapScaler()
            .context("WIC ölçekleyici oluşturulamadı")?;
        scaler
            .Initialize(
                &frame,
                size,
                size,
                WICBitmapInterpolationModeHighQualityCubic,
            )
            .context("WIC yüksek kaliteli kübik ölçekleme başlatılamadı")?;

        let converter = factory
            .CreateFormatConverter()
            .context("WIC format dönüştürücü oluşturulamadı")?;
        converter
            .Initialize(
                &scaler,
                pixel_format,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .context("WIC piksel formatı dönüştürülemedi")?;

        let stride = size * 4;
        let mut pixels = vec![0u8; (stride * size) as usize];
        converter
            .CopyPixels(std::ptr::null(), stride, &mut pixels)
            .context("WIC piksel kopyalama başarısız")?;
        Ok(pixels)
    }
}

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

    /// Consolas, normal ağırlıklı sabit genişlikli (monospace) ClearType font.
    pub fn mono_font(px_height: i32) -> Result<Self> {
        Self::mono_font_weighted(px_height, FW_NORMAL.0 as i32)
    }

    /// Consolas, kalın (bold) sabit genişlikli (monospace) ClearType font.
    pub fn mono_font_bold(px_height: i32) -> Result<Self> {
        Self::mono_font_weighted(px_height, FW_BOLD.0 as i32)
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

    fn mono_font_weighted(px_height: i32, weight: i32) -> Result<Self> {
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
                (FIXED_PITCH.0 | FF_MODERN.0) as u32,
                w!("Consolas"),
            )
        };
        if font.is_invalid() {
            bail!("Monospace font oluşturulamadı");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icon_decodes_at_multiple_sizes() {
        let rgba = decode_embedded_icon_rgba(32).expect("32x32 RGBA ikon çözülmeli");
        assert_eq!(rgba.len(), 32 * 32 * 4);
        assert!(rgba.iter().any(|&b| b != 0));

        let bgra = decode_embedded_icon_bgra(24).expect("24x24 BGRA logo çözülmeli");
        assert_eq!(bgra.len(), 24 * 24 * 4);
        assert!(bgra.iter().any(|&b| b != 0));
    }
}

//! OCR: Windows'un yerleşik `Windows.Media.Ocr` motoru.
//!
//! Ek model indirmez, GPU kullanmaz; Windows dil paketiyle gelen OCR
//! bileşenini kullanır. Her satır için metni ve karenin sol üst köşesine
//! göre `(x, y, width, height)` koordinatlarını döndürür.

use anyhow::{bail, Context, Result};
use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::{OcrEngine, OcrLine};
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

use crate::capture::{Frame, ScreenRect};

/// Mevcut iş parçacığında WinRT'yi yalnızca bir kez başlatır.
///
/// `RoUninitialize()` süreç içinde erken çağrılırsa `Windows.Media.Ocr`'nin
/// iç fabrika/apartman durumu bozulup sonraki çağrılarda `STATUS_ACCESS_VIOLATION`
/// (`0xc0000005`) üretebilir; bu yüzden apartman süreç boyunca canlı tutulur.
pub fn ensure_winrt_initialized() {
    thread_local! {
        static INIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    INIT.with(|done| {
        if !done.get() {
            // Ana UI iş parçacığı zaten STA olabilir (RPC_E_CHANGED_MODE) — sorun değil.
            let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
            done.set(true);
        }
    });
}

/// OCR ile bulunan tek bir metin satırı.
#[derive(Debug, Clone)]
pub struct TextBlock {
    pub text: String,
    /// Kareye göre göreli konum.
    pub rect: ScreenRect,
}

/// Belirli bir dil için yapılandırılmış OCR motoru.
pub struct OcrReader {
    engine: OcrEngine,
    max_dimension: i32,
}

impl OcrReader {
    /// `language_tag`: BCP-47 etiketi, ör. `"en-US"`.
    pub fn new(language_tag: &str) -> Result<Self> {
        ensure_winrt_initialized();
        let language = Language::CreateLanguage(&HSTRING::from(language_tag))
            .with_context(|| format!("Geçersiz dil etiketi: {language_tag}"))?;

        if !OcrEngine::IsLanguageSupported(&language)? {
            bail!(
                "'{language_tag}' için Windows OCR dil paketi yüklü değil.\n\n\
                 Yüklü OCR dilleri: {}\n\n\
                 Kurmak için PowerShell'i yönetici olarak açıp şunu çalıştırın:\n\
                 Add-WindowsCapability -Online -Name \"Language.OCR~~~{language_tag}~0.0.1.0\"",
                available_languages().unwrap_or_else(|_| "(alınamadı)".into())
            );
        }

        let engine = OcrEngine::TryCreateFromLanguage(&language)
            .context("Windows OCR motoru oluşturulamadı")?;
        let max_dimension = OcrEngine::MaxImageDimension()? as i32;

        Ok(Self {
            engine,
            max_dimension,
        })
    }

    /// Karedeki tüm metin satırlarını okur.
    ///
    /// Küçük arayüz fontlarının (9–12 px) `Windows.Media.Ocr` tarafından daha
    /// yüksek oranda yakalanması için kare `MaxImageDimension` sınırı içinde
    /// kalacak şekilde 1.5× büyütülür ve dönen koordinatlar orijinal ekrana geri
    /// ölçeklenir.
    pub fn recognize(&self, frame: &Frame) -> Result<Vec<TextBlock>> {
        let (orig_w, orig_h) = (frame.area.width, frame.area.height);
        let tile = self.max_dimension.max(256);

        // 1080p (1920x1080) -> 2880x1620: tek parça (< 4096) ve küçük yazılar netleşir.
        let can_upscale = orig_w > 0
            && orig_h > 0
            && orig_w <= 2560
            && orig_h <= 1440
            && (orig_w * 3 / 2) <= tile
            && (orig_h * 3 / 2) <= tile;

        let (pixels, w, h, inv_scale) = if can_upscale {
            let sw = orig_w * 3 / 2;
            let sh = orig_h * 3 / 2;
            let scaled = upscale_bgra_bilinear(&frame.pixels, orig_w as usize, orig_h as usize, sw as usize, sh as usize);
            (std::borrow::Cow::Owned(scaled), sw, sh, 2.0f32 / 3.0f32)
        } else {
            (std::borrow::Cow::Borrowed(frame.pixels.as_slice()), orig_w, orig_h, 1.0f32)
        };

        let mut blocks = Vec::new();
        let mut ty = 0;
        while ty < h {
            let th = tile.min(h - ty);
            let mut tx = 0;
            while tx < w {
                let tw = tile.min(w - tx);
                self.recognize_tile(
                    &pixels,
                    w,
                    h,
                    ScreenRect { x: tx, y: ty, width: tw, height: th },
                    &mut blocks,
                )?;
                tx += tw;
            }
            ty += th;
        }

        if (inv_scale - 1.0).abs() > f32::EPSILON {
            for b in &mut blocks {
                b.rect.x = ((b.rect.x as f32) * inv_scale).floor() as i32;
                b.rect.y = ((b.rect.y as f32) * inv_scale).floor() as i32;
                b.rect.width = ((b.rect.width as f32) * inv_scale).ceil().max(1.0) as i32;
                b.rect.height = ((b.rect.height as f32) * inv_scale).ceil().max(1.0) as i32;
            }
        }
        Ok(blocks)
    }

    fn recognize_tile(
        &self,
        pixels: &[u8],
        full_w: i32,
        full_h: i32,
        tile: ScreenRect,
        out: &mut Vec<TextBlock>,
    ) -> Result<()> {
        let writer = DataWriter::new()?;
        if tile.width == full_w && tile.height == full_h {
            // Tek parça: kopyalamadan doğrudan yaz.
            writer.WriteBytes(pixels)?;
        } else {
            let stride = full_w as usize * 4;
            let row_bytes = tile.width as usize * 4;
            for row in tile.y..tile.y + tile.height {
                let start = row as usize * stride + tile.x as usize * 4;
                writer.WriteBytes(&pixels[start..start + row_bytes])?;
            }
        }
        let buffer = writer.DetachBuffer()?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &buffer,
            BitmapPixelFormat::Bgra8,
            tile.width,
            tile.height,
        )?;

        // OCR asenkron çalışır; işçi iş parçacığındayız, bloklayarak bekleyebiliriz.
        let result = self
            .engine
            .RecognizeAsync(&bitmap)?
            .get()
            .context("OCR tanıma işlemi başarısız")?;

        for line in result.Lines()? {
            if let Some(mut block) = line_to_block(&line)? {
                block.rect.x += tile.x;
                block.rect.y += tile.y;
                out.push(block);
            }
        }
        Ok(())
    }
}

/// Bir OCR satırını, kelime kutularının birleşimiyle `TextBlock`'a dönüştürür.
fn line_to_block(line: &OcrLine) -> Result<Option<TextBlock>> {
    let text = line.Text()?.to_string_lossy();
    // Harf içermeyen satırlar (sayılar, simgeler) çevrilmez.
    if !text.chars().any(|c| c.is_alphabetic()) {
        return Ok(None);
    }

    let (mut left, mut top) = (f32::MAX, f32::MAX);
    let (mut right, mut bottom) = (f32::MIN, f32::MIN);
    for word in line.Words()? {
        let r = word.BoundingRect()?;
        left = left.min(r.X);
        top = top.min(r.Y);
        right = right.max(r.X + r.Width);
        bottom = bottom.max(r.Y + r.Height);
    }
    if left >= right || top >= bottom {
        return Ok(None);
    }

    Ok(Some(TextBlock {
        text,
        rect: ScreenRect {
            x: left.floor() as i32,
            y: top.floor() as i32,
            width: (right - left).ceil() as i32,
            height: (bottom - top).ceil() as i32,
        },
    }))
}

/// Belirli bir dil etiketi (ör. `"en-US"`) için Windows OCR paketinin
/// yüklü olup olmadığını kontrol eder.
pub fn is_language_installed(language_tag: &str) -> Result<bool> {
    ensure_winrt_initialized();
    let language = Language::CreateLanguage(&HSTRING::from(language_tag))
        .with_context(|| format!("Geçersiz dil etiketi: {language_tag}"))?;
    Ok(OcrEngine::IsLanguageSupported(&language)?)
}

/// Hızlı sabit noktalı (fixed-point) 2B doğrusal (bilinear) BGRA ölçekleme.
/// Ek kütüphane gerektirmez; CPU'da birkaç milisaniyede tamamlanır.
fn upscale_bgra_bilinear(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut dst = vec![255u8; dw * dh * 4];
    let x_ratio = ((sw - 1) << 16) / dw.max(1);
    let y_ratio = ((sh - 1) << 16) / dh.max(1);

    for dy in 0..dh {
        let sy_fp = dy * y_ratio;
        let sy0 = sy_fp >> 16;
        let sy1 = (sy0 + 1).min(sh - 1);
        let wy1 = (sy_fp & 0xFFFF) >> 8; // 0..255
        let wy0 = 256 - wy1;
        let row0 = sy0 * sw * 4;
        let row1 = sy1 * sw * 4;
        let dst_row = dy * dw * 4;

        for dx in 0..dw {
            let sx_fp = dx * x_ratio;
            let sx0 = sx_fp >> 16;
            let sx1 = (sx0 + 1).min(sw - 1);
            let wx1 = (sx_fp & 0xFFFF) >> 8;
            let wx0 = 256 - wx1;

            let i00 = row0 + sx0 * 4;
            let i01 = row0 + sx1 * 4;
            let i10 = row1 + sx0 * 4;
            let i11 = row1 + sx1 * 4;
            let o = dst_row + dx * 4;

            for c in 0..3 {
                let top = src[i00 + c] as usize * wx0 + src[i01 + c] as usize * wx1;
                let bot = src[i10 + c] as usize * wx0 + src[i11 + c] as usize * wx1;
                dst[o + c] = ((top * wy0 + bot * wy1) >> 16) as u8;
            }
            dst[o + 3] = 255;
        }
    }
    dst
}

/// Sistemde yüklü OCR dillerini virgülle ayrılmış olarak döndürür.
pub fn available_languages() -> Result<String> {
    ensure_winrt_initialized();
    let tags: Vec<String> = OcrEngine::AvailableRecognizerLanguages()?
        .into_iter()
        .filter_map(|lang| lang.LanguageTag().ok().map(|t| t.to_string_lossy()))
        .collect();
    Ok(if tags.is_empty() {
        "(hiçbiri)".into()
    } else {
        tags.join(", ")
    })
}

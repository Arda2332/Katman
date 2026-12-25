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

use crate::capture::{Frame, ScreenRect};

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
    /// OCR motorunun bir görüntü boyutu sınırı (`MaxImageDimension`) vardır.
    /// Kare bu sınırı aşarsa parçalara (tile) bölünerek işlenir.
    pub fn recognize(&self, frame: &Frame) -> Result<Vec<TextBlock>> {
        let (w, h) = (frame.area.width, frame.area.height);
        let tile = self.max_dimension.max(256);
        let mut blocks = Vec::new();

        let mut ty = 0;
        while ty < h {
            let th = tile.min(h - ty);
            let mut tx = 0;
            while tx < w {
                let tw = tile.min(w - tx);
                self.recognize_tile(frame, ScreenRect { x: tx, y: ty, width: tw, height: th }, &mut blocks)?;
                tx += tw;
            }
            ty += th;
        }
        Ok(blocks)
    }

    fn recognize_tile(&self, frame: &Frame, tile: ScreenRect, out: &mut Vec<TextBlock>) -> Result<()> {
        let writer = DataWriter::new()?;
        if tile.width == frame.area.width && tile.height == frame.area.height {
            // Tek parça: kopyalamadan doğrudan yaz.
            writer.WriteBytes(&frame.pixels)?;
        } else {
            let stride = frame.area.width as usize * 4;
            let row_bytes = tile.width as usize * 4;
            for row in tile.y..tile.y + tile.height {
                let start = row as usize * stride + tile.x as usize * 4;
                writer.WriteBytes(&frame.pixels[start..start + row_bytes])?;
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
    let language = Language::CreateLanguage(&HSTRING::from(language_tag))
        .with_context(|| format!("Geçersiz dil etiketi: {language_tag}"))?;
    Ok(OcrEngine::IsLanguageSupported(&language)?)
}

/// Sistemde yüklü OCR dillerini virgülle ayrılmış olarak döndürür.
pub fn available_languages() -> Result<String> {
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

//! Ekran yakalama: aktif monitörün görüntüsünü GDI ile **doğrudan RAM'e** alır.
//!
//! Diske hiçbir şey yazılmaz. GDI seçildi çünkü:
//! - Ek bağımlılık gerektirmez ve GPU'ya iş yüklemez (DXGI duplication'ın aksine
//!   sürekli bir oturum tutmaz),
//! - Tek seferlik "fotoğraf" için yeterince hızlıdır (1080p ≈ birkaç ms).

use anyhow::{bail, Context, Result};
use windows::Win32::Graphics::Gdi::{
    BitBlt, GdiFlush, GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
    SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

use crate::gdi::{DibSection, MemoryDc, ScreenDc, SelectGuard};

/// Piksel cinsinden dikdörtgen. Bağlama göre ekran koordinatı veya
/// yakalanan karenin sol üst köşesine göre göreli koordinattır.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Yakalanmış tek bir ekran karesi.
pub struct Frame {
    /// Karenin ekrandaki konumu (sanal masaüstü koordinatları).
    pub area: ScreenRect,
    /// Yukarıdan aşağıya BGRA pikseller; satır adımı = `area.width * 4`.
    /// Alfa kanalı 255'e (opak) ayarlanmıştır.
    pub pixels: Vec<u8>,
}

impl Frame {
    /// Ekran içeriğinin değişip değişmediğini ~1 ms'de anlamak için hızlı
    /// ızgara örneklemeli (strided) 64-bit FNV-1a parmak izi hesaplar.
    pub fn fingerprint(&self) -> u64 {
        let w = self.area.width.max(0) as usize;
        let h = self.area.height.max(0) as usize;
        if w == 0 || h == 0 || self.pixels.len() < w * h * 4 {
            return 0;
        }

        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let prime: u64 = 0x0100_0000_01b3;

        hash ^= w as u64;
        hash = hash.wrapping_mul(prime);
        hash ^= h as u64;
        hash = hash.wrapping_mul(prime);

        // 1920x1080 için ~16.200 piksel örnekler (< 0.5 ms); en küçük arayüz değişimini yakalar.
        let step_y = (h / 135).max(1);
        let step_x = (w / 120).max(1);

        let mut y = 0;
        while y < h {
            let row = y * w * 4;
            let mut x = 0;
            while x < w {
                let i = row + x * 4;
                // B, G, R kanallarını tek 32-bit sözcükte paketle.
                let bgr = (self.pixels[i] as u64)
                    | ((self.pixels[i + 1] as u64) << 8)
                    | ((self.pixels[i + 2] as u64) << 16);
                hash ^= bgr;
                hash = hash.wrapping_mul(prime);
                x += step_x;
            }
            y += step_y;
        }
        hash
    }
}

/// Ön plandaki pencerenin bulunduğu monitörün ekran dikdörtgenini döndürür.
pub fn active_monitor_rect() -> Result<ScreenRect> {
    unsafe {
        let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            bail!("Monitör bilgisi alınamadı");
        }
        let r = info.rcMonitor;
        Ok(ScreenRect {
            x: r.left,
            y: r.top,
            width: r.right - r.left,
            height: r.bottom - r.top,
        })
    }
}

/// Verilen ekran bölgesini RAM'e kopyalar.
pub fn capture(area: ScreenRect) -> Result<Frame> {
    if area.width <= 0 || area.height <= 0 {
        bail!("Geçersiz yakalama alanı: {area:?}");
    }

    let screen = ScreenDc::acquire()?;
    let memory = MemoryDc::compatible_with(screen.raw())?;
    let dib = DibSection::new(screen.raw(), area.width, area.height)?;
    {
        let _selected = SelectGuard::new(memory.raw(), dib.as_gdi_object());
        unsafe {
            BitBlt(
                memory.raw(),
                0,
                0,
                area.width,
                area.height,
                screen.raw(),
                area.x,
                area.y,
                // CAPTUREBLT kullanılmıyor: bazı sistemlerde imleç titremesine yol açar.
                SRCCOPY,
            )
            .context("Ekran görüntüsü kopyalanamadı (BitBlt)")?;
            let _ = GdiFlush();
        }
    }

    let mut pixels = dib.pixels().to_vec();
    // GDI alfa kanalını 0 bırakır; OCR'ın görüntüyü "saydam" sanmaması için opak yap.
    for px in pixels.chunks_exact_mut(4) {
        px[3] = 255;
    }

    Ok(Frame { area, pixels })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_fingerprint_detects_pixel_change() {
        let area = ScreenRect { x: 0, y: 0, width: 64, height: 64 };
        let mut f1 = Frame { area, pixels: vec![40u8; 64 * 64 * 4] };
        let f2 = Frame { area, pixels: vec![40u8; 64 * 64 * 4] };
        assert_eq!(f1.fingerprint(), f2.fingerprint());

        // Bir pikseli değiştir (0,0 örnekleme ızgarasındadır).
        f1.pixels[0] = 200;
        assert_ne!(f1.fingerprint(), f2.fingerprint());
    }
}

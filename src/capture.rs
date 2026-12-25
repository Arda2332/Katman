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

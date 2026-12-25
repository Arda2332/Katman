//! Overlay: çerçevesiz, her zaman üstte, şeffaf ve tıklamaları arkaya geçiren pencere.
//!
//! Pencere stilleri:
//! - `WS_EX_LAYERED`     : piksel başına alfa ile yarı saydam çizim (`UpdateLayeredWindow`)
//! - `WS_EX_TRANSPARENT` : fare olaylarını alttaki pencereye geçirir (click-through)
//! - `WS_EX_TOPMOST`     : her zaman üstte
//! - `WS_EX_NOACTIVATE`  : odağı asla çalmaz → klavye alttaki programda kalır
//! - `WS_EX_TOOLWINDOW`  : görev çubuğunda / Alt+Tab'da görünmez
//!
//! Ayrıca `WDA_EXCLUDEFROMCAPTURE` ile pencere ekran yakalamalarından hariç
//! tutulur; böylece overlay açıkken yeniden çeviri yapılabilir.

use anyhow::{bail, Context, Result};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, COLORREF, ERROR_CLASS_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, POINT,
    RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    DrawTextW, FillRect, GdiFlush, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER,
    BLENDFUNCTION, DT_CALCRECT, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    HDC, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SetWindowDisplayAffinity,
    SetWindowPos, ShowWindow, UpdateLayeredWindow, HMENU, HTTRANSPARENT, HWND_TOPMOST,
    MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::capture::ScreenRect;
use crate::gdi::{rgb, DibSection, GdiObject, MemoryDc, ScreenDc, SelectGuard};

/// İşçi iş parçacığı işini bitirdiğinde ana döngüyü uyandırmak için gönderilen mesaj.
pub const WM_KATMAN_JOB_DONE: u32 = WM_APP + 1;

const CLASS_NAME: PCWSTR = w!("KatmanOverlayWindow");

/// Kutu arka planı (gri ton; alfa hesabı tek kanal üzerinden yapılır).
const BOX_GRAY: u8 = 24;
/// Kutu arka planının opaklığı (0–255). Metin her zaman tam opaktır.
const BOX_ALPHA: u32 = 215;
const MIN_FONT_PX: i32 = 11;
const MAX_FONT_PX: i32 = 64;

/// Overlay üzerinde çizilecek tek bir çeviri kutusu.
#[derive(Debug, Clone)]
pub struct OverlayBlock {
    /// Overlay alanına (monitöre) göre göreli konum — orijinal metnin yeri.
    pub rect: ScreenRect,
    pub text: String,
}

pub struct Overlay {
    hwnd: HWND,
    visible: bool,
    excluded_from_capture: bool,
}

impl Overlay {
    pub fn new() -> Result<Self> {
        let hinstance: HINSTANCE = unsafe { GetModuleHandleW(PCWSTR::null()) }
            .context("Modül tanıtıcısı alınamadı")?
            .into();
        register_class(hinstance)?;

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS_NAME,
                w!("Katman"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                HWND::default(),
                HMENU::default(),
                hinstance,
                None,
            )
        }
        .context("Overlay penceresi oluşturulamadı")?;

        // Windows 10 2004+ gerektirir; desteklenmiyorsa yakalamadan önce gizleriz.
        let excluded_from_capture =
            unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) }.is_ok();

        Ok(Self {
            hwnd,
            visible: false,
            excluded_from_capture,
        })
    }

    /// İşçi iş parçacığına güvenle aktarılabilen pencere tanıtıcısı.
    pub fn notify_handle(&self) -> isize {
        self.hwnd.0 as isize
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn excluded_from_capture(&self) -> bool {
        self.excluded_from_capture
    }

    /// Çevirileri `area` (ekran koordinatları) üzerine çizer ve pencereyi gösterir.
    pub fn show(&mut self, area: ScreenRect, blocks: &[OverlayBlock]) -> Result<()> {
        self.update_surface(area, blocks)?;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )?;
        }
        self.visible = true;
        Ok(())
    }

    /// Pencereyi gizler ve katman yüzeyini 1×1'e küçülterek belleği bırakır.
    pub fn hide(&mut self) -> Result<()> {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.visible = false;
        self.update_surface(ScreenRect { x: 0, y: 0, width: 1, height: 1 }, &[])
    }

    /// Bellekte BGRA bir tuval oluşturur, kutuları çizer ve pencereye aktarır.
    fn update_surface(&self, area: ScreenRect, blocks: &[OverlayBlock]) -> Result<()> {
        let screen = ScreenDc::acquire()?;
        let memory = MemoryDc::compatible_with(screen.raw())?;
        let mut dib = DibSection::new(screen.raw(), area.width, area.height)?;
        dib.pixels_mut().fill(0); // tamamen saydam başla

        let _selected = SelectGuard::new(memory.raw(), dib.as_gdi_object());

        if !blocks.is_empty() {
            let brush = GdiObject::solid_brush(rgb(BOX_GRAY, BOX_GRAY, BOX_GRAY))?;
            unsafe {
                SetBkMode(memory.raw(), TRANSPARENT);
                SetTextColor(memory.raw(), rgb(255, 255, 255));
            }
            for block in blocks {
                draw_block(memory.raw(), &brush, area, block)?;
            }
            unsafe {
                let _ = GdiFlush();
            }
            premultiply_alpha(dib.pixels_mut());
        }

        let dst = POINT { x: area.x, y: area.y };
        let size = SIZE { cx: area.width, cy: area.height };
        let src = POINT::default();
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                screen.raw(),
                Some(&dst),
                Some(&size),
                memory.raw(),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
        .context("Overlay yüzeyi güncellenemedi (UpdateLayeredWindow)")
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn register_class(hinstance: HINSTANCE) -> Result<()> {
    let class = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: hinstance,
        lpszClassName: CLASS_NAME,
        ..Default::default()
    };
    let atom = unsafe { RegisterClassW(&class) };
    if atom == 0 && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS {
        bail!("Overlay pencere sınıfı kaydedilemedi");
    }
    Ok(())
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        // Ek güvence: isabet testi her zaman "arkadaki pencereye geç" der.
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Tek bir çeviri kutusunu çizer. Metin orijinal genişliğe sığmazsa font
/// küçültülür; yine de sığmazsa kutu sağa doğru genişletilir.
fn draw_block(dc: HDC, brush: &GdiObject, area: ScreenRect, block: &OverlayBlock) -> Result<()> {
    let r = block.rect;
    let mut text: Vec<u16> = block.text.encode_utf16().collect();
    if text.is_empty() || r.width <= 0 || r.height <= 0 {
        return Ok(());
    }

    let pad = (r.height / 6).clamp(2, 8);
    let initial_px = ((r.height as f32) * 0.95).round() as i32;
    let mut font_px = initial_px.clamp(MIN_FONT_PX, MAX_FONT_PX);
    let mut font = GdiObject::ui_font(font_px)?;
    let (mut text_w, mut text_h) = measure(dc, &font, &mut text);

    // Orantılı tek adımda küçült (en fazla %30).
    if text_w > r.width {
        let min_px = (font_px * 7 / 10).max(MIN_FONT_PX);
        let fitted = (font_px as i64 * r.width as i64 / text_w.max(1) as i64) as i32;
        let new_px = fitted.clamp(min_px, font_px);
        if new_px < font_px {
            font_px = new_px;
            font = GdiObject::ui_font(font_px)?;
            (text_w, text_h) = measure(dc, &font, &mut text);
        }
    }

    let box_w = (r.width.max(text_w) + pad * 2).min(area.width);
    let box_h = (r.height.max(text_h) + pad).min(area.height);
    let left = (r.x - pad).clamp(0, area.width - box_w);
    let top = (r.y - (box_h - r.height) / 2).clamp(0, area.height - box_h);
    let box_rect = RECT { left, top, right: left + box_w, bottom: top + box_h };

    unsafe {
        FillRect(dc, &box_rect, brush.as_brush());
    }

    let _font = SelectGuard::new(dc, font.raw());
    let mut text_rect = RECT {
        left: left + pad,
        top,
        right: left + box_w - pad,
        bottom: top + box_h,
    };
    unsafe {
        DrawTextW(
            dc,
            &mut text,
            &mut text_rect,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
    }
    Ok(())
}

/// Metnin verilen fontla piksel boyutunu ölçer.
fn measure(dc: HDC, font: &GdiObject, text: &mut [u16]) -> (i32, i32) {
    let _font = SelectGuard::new(dc, font.raw());
    let mut rc = RECT::default();
    unsafe {
        DrawTextW(dc, text, &mut rc, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
    }
    (rc.right - rc.left, rc.bottom - rc.top)
}

/// GDI alfa kanalını yok sayar; çizimden sonra pikselleri önceden çarpılmış
/// (premultiplied) BGRA'ya dönüştürürüz.
///
/// - Hiç dokunulmamış pikseller (0,0,0) tamamen saydam kalır.
/// - Kutu arka planı `BOX_ALPHA` opaklığında olur.
/// - Beyaz metin pikselleri, kenar yumuşatma oranına göre tam opaklığa yaklaşır.
fn premultiply_alpha(pixels: &mut [u8]) {
    let bg = BOX_GRAY as u32;
    for px in pixels.chunks_exact_mut(4) {
        let (b, g, r) = (px[0] as u32, px[1] as u32, px[2] as u32);
        if b | g | r == 0 {
            continue;
        }
        let value = b.max(g).max(r);
        let coverage = value.saturating_sub(bg) * 255 / (255 - bg);
        let alpha = BOX_ALPHA + (255 - BOX_ALPHA) * coverage / 255;
        px[0] = (b * alpha / 255) as u8;
        px[1] = (g * alpha / 255) as u8;
        px[2] = (r * alpha / 255) as u8;
        px[3] = alpha as u8;
    }
}

//! Overlay: çerçevesiz, her zaman üstte, şeffaf ve tıklamaları arkaya geçiren pencere.
//!
//! Pencere stilleri:
//! - `WS_EX_LAYERED`     : piksel başına alfa ile çizim (`UpdateLayeredWindow`)
//! - `WS_EX_TRANSPARENT` : fare olaylarını alttaki pencereye geçirir (click-through)
//! - `WS_EX_TOPMOST`     : her zaman üstte
//! - `WS_EX_NOACTIVATE`  : odağı asla çalmaz → klavye alttaki programda kalır
//! - `WS_EX_TOOLWINDOW`  : görev çubuğunda / Alt+Tab'da görünmez
//!
//! Görsel tasarım ve keskinlik:
//! - Kutu arka planı `#14161A` (%97 opak, `alpha = 248`) + 1 px `#2E3440` kenarlık
//!   ve 5 px yumuşatılmış yuvarlatılmış köşeler: alttaki İngilizce metni tamamen kapatır.
//! - Yazılar `#F3F4F6` renginde, Windows ClearType alt-piksel keskinliğiyle
//!   (`CLEARTYPE_QUALITY`) doğrudan opak kutu üzerine çizilir; çift premultiply
//!   yapılmadığı için jilet gibi net görünür ve GPU kullanmaz.

use anyhow::{bail, Context, Result};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, COLORREF, ERROR_CLASS_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, POINT,
    RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    DrawTextW, GdiFlush, MonitorFromPoint, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER,
    BLENDFUNCTION, DT_CALCRECT, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    HDC, MONITOR_DEFAULTTOPRIMARY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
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

/// Gelişmiş NMT modeli indirilip hazır olduğunda ana döngüye gönderilen mesaj.
pub const WM_KATMAN_MODEL_READY: u32 = WM_APP + 2;

/// `WH_MOUSE_LL` kancasından gelen kaydırma bildirimi.
pub const WM_KATMAN_MOUSE_SCROLL: u32 = WM_APP + 3;

/// `WH_MOUSE_LL` kancasından gelen tıklama bildirimi.
pub const WM_KATMAN_MOUSE_CLICK: u32 = WM_APP + 4;

/// Kontrol panelinden (UI) ana döngüye gönderilen aksiyon bildirimi.
pub const WM_KATMAN_UI_ACTION: u32 = WM_APP + 5;

/// OCR kurulumu veya NMT indirme durumu değiştiğinde paneli yenileme mesajı.
pub const WM_KATMAN_STATUS_CHANGED: u32 = WM_APP + 6;

const CLASS_NAME: PCWSTR = w!("KatmanOverlayWindow");

/// Kutu arka plan rengi: modern mat koyu `#14161A`.
const BG_R: u8 = 0x14;
const BG_G: u8 = 0x16;
const BG_B: u8 = 0x1A;

/// İnce 1 px kenarlık rengi: `#2E3440`.
const BORDER_R: u8 = 0x2E;
const BORDER_G: u8 = 0x34;
const BORDER_B: u8 = 0x40;

/// Yüksek kontrastlı metin rengi: `#F3F4F6`.
const TEXT_R: u8 = 0xF3;
const TEXT_G: u8 = 0xF4;
const TEXT_B: u8 = 0xF6;

/// Kutu arka plan opaklığı (248 / 255 ≈ %97): alttaki orijinal yazıyı tamamen kapatır.
const BOX_ALPHA: u8 = 248;

/// 96 DPI (100% ölçek) için taban minimum font boyutu; yüksek DPI'da orantılı büyür.
const BASE_MIN_FONT_PX: u8 = 14;
const MAX_FONT_PX: i32 = 72;

/// Kullanıcı ayarlarından gelen dinamik overlay görünüm parametreleri.
#[derive(Debug, Clone, Copy)]
pub struct OverlayStyle {
    pub box_alpha: u8,
    pub min_font_px: u8,
}

impl Default for OverlayStyle {
    fn default() -> Self {
        Self {
            box_alpha: BOX_ALPHA,
            min_font_px: BASE_MIN_FONT_PX,
        }
    }
}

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

    /// Çevirileri `area` (fiziksel ekran koordinatları) üzerine çizer ve pencereyi gösterir.
    pub fn show(
        &mut self,
        area: ScreenRect,
        blocks: &[OverlayBlock],
        style: OverlayStyle,
    ) -> Result<()> {
        self.update_surface(area, blocks, style)?;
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

    /// Kaydırma sırasında eski/bayat kutuları anında gizler; yüzeyi küçültmez
    /// (kısa süre sonra yeniden çizileceği için hızlıdır).
    pub fn hide_visual_only(&mut self) {
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
        }
    }

    /// Pencereyi gizler ve katman yüzeyini 1×1'e küçülterek belleği bırakır.
    pub fn hide(&mut self) -> Result<()> {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.visible = false;
        self.update_surface(
            ScreenRect { x: 0, y: 0, width: 1, height: 1 },
            &[],
            OverlayStyle::default(),
        )
    }

    /// Bellekte fiziksel 1:1 BGRA tuval oluşturur, kutuları ve ClearType
    /// yazıları çizer ve `UpdateLayeredWindow` ile pencereye aktarır.
    fn update_surface(
        &self,
        area: ScreenRect,
        blocks: &[OverlayBlock],
        style: OverlayStyle,
    ) -> Result<()> {
        let screen = ScreenDc::acquire()?;
        let memory = MemoryDc::compatible_with(screen.raw())?;
        let mut dib = DibSection::new(screen.raw(), area.width, area.height)?;
        dib.pixels_mut().fill(0); // tamamen saydam başla

        let _selected = SelectGuard::new(memory.raw(), dib.as_gdi_object());

        if !blocks.is_empty() {
            let dpi_scale = monitor_dpi(area) as f32 / 96.0;
            let mut alpha_mask = vec![0u8; area.width as usize * area.height as usize];

            unsafe {
                SetBkMode(memory.raw(), TRANSPARENT);
                SetTextColor(memory.raw(), rgb(TEXT_R, TEXT_G, TEXT_B));
            }

            for block in blocks {
                draw_block(
                    memory.raw(),
                    &mut dib,
                    &mut alpha_mask,
                    area,
                    dpi_scale,
                    style,
                    block,
                )?;
            }

            unsafe {
                let _ = GdiFlush();
            }
            finalize_layered_alpha(dib.pixels_mut(), &alpha_mask, style.box_alpha);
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

/// Hedef monitörün gerçek fiziksel DPI değerini döndürür (96 = %100, 120 = %125, 144 = %150).
fn monitor_dpi(area: ScreenRect) -> u32 {
    unsafe {
        let center = POINT {
            x: area.x + area.width / 2,
            y: area.y + area.height / 2,
        };
        let monitor = MonitorFromPoint(center, MONITOR_DEFAULTTOPRIMARY);
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            && dpi_y >= 96
        {
            dpi_y
        } else {
            96
        }
    }
}

/// Tek bir çeviri kutusunu çizer:
/// 1) Yuvarlatılmış mat koyu arka plan + 1 px kenarlık (`dib` + `alpha_mask`),
/// 2) Otomatik genişleyen kutu içine ClearType keskinlikte `#F3F4F6` metin.
fn draw_block(
    dc: HDC,
    dib: &mut DibSection,
    alpha_mask: &mut [u8],
    area: ScreenRect,
    dpi_scale: f32,
    style: OverlayStyle,
    block: &OverlayBlock,
) -> Result<()> {
    let r = block.rect;
    let mut text: Vec<u16> = block.text.encode_utf16().collect();
    if text.is_empty() || r.width <= 0 || r.height <= 0 {
        return Ok(());
    }

    let min_font_px = (style.min_font_px as f32 * dpi_scale).round() as i32;
    let pad_x = (6.0 * dpi_scale).round().clamp(4.0, 12.0) as i32;
    let pad_y = (5.0 * dpi_scale).round().clamp(4.0, 10.0) as i32;
    let radius = (5.0 * dpi_scale).clamp(4.0, 8.0);

    let initial_px = ((r.height as f32) * 1.05).round() as i32;
    let mut font_px = initial_px.clamp(min_font_px, MAX_FONT_PX);
    let mut font = GdiObject::ui_font(font_px)?;
    let (mut text_w, mut text_h) = measure(dc, &font, &mut text);

    // Kutu, Türkçe metin uzunsa otomatik genişler; yalnızca tüm ekran genişliğini
    // aşacak kadar uzun satırlarda fontu orantılı küçültürüz.
    let max_text_w = (area.width - pad_x * 2 - 4).max(16);
    if text_w > max_text_w && font_px > min_font_px {
        let fitted = (font_px as i64 * max_text_w as i64 / text_w.max(1) as i64) as i32;
        let new_px = fitted.clamp(min_font_px, font_px);
        if new_px < font_px {
            font_px = new_px;
            font = GdiObject::ui_font(font_px)?;
            (text_w, text_h) = measure(dc, &font, &mut text);
        }
    }

    let box_w = (r.width.max(text_w) + pad_x * 2).min(area.width);
    let box_h = (r.height.max(text_h) + pad_y * 2).min(area.height);
    let left = (r.x - pad_x).clamp(0, area.width - box_w);
    let top = (r.y - (box_h - r.height) / 2).clamp(0, area.height - box_h);

    // Önceki GDI yazımlarının tampona düştüğünden emin olup yuvarlatılmış kutuyu çiz.
    unsafe {
        let _ = GdiFlush();
    }
    paint_rounded_box(
        dib.pixels_mut(),
        alpha_mask,
        area.width as usize,
        area.height as usize,
        left,
        top,
        box_w,
        box_h,
        radius,
        style.box_alpha,
    );

    let _font = SelectGuard::new(dc, font.raw());
    let mut text_rect = RECT {
        left: left + pad_x,
        top,
        right: left + box_w - pad_x,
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

/// Yumuşatılmış (antialiased) yuvarlatılmış dikdörtgen arka plan + 1 px kenarlık çizer.
#[allow(clippy::too_many_arguments)]
fn paint_rounded_box(
    pixels: &mut [u8],
    alpha_mask: &mut [u8],
    canvas_w: usize,
    canvas_h: usize,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    radius: f32,
    box_alpha: u8,
) {
    let x0 = left.max(0) as usize;
    let y0 = top.max(0) as usize;
    let x1 = (left + width).min(canvas_w as i32) as usize;
    let y1 = (top + height).min(canvas_h as i32) as usize;
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let half_w = (x1 - x0) as f32 * 0.5;
    let half_h = (y1 - y0) as f32 * 0.5;
    let cx = x0 as f32 + half_w;
    let cy = y0 as f32 + half_h;
    let r = radius.min(half_w).min(half_h);
    let inner_w = half_w - r;
    let inner_h = half_h - r;

    for y in y0..y1 {
        let py = (y as f32 + 0.5 - cy).abs() - inner_h;
        let row_offset = y * canvas_w;
        for x in x0..x1 {
            let px = (x as f32 + 0.5 - cx).abs() - inner_w;
            // İşaretli uzaklık (SDF): <= 0 kutu içi, 0..-1 arası 1 px kenarlık.
            let qx = px.max(0.0);
            let qy = py.max(0.0);
            let sdf = (qx * qx + qy * qy).sqrt() + px.max(py).min(0.0) - r;

            if sdf >= 0.5 {
                continue;
            }
            let cov = (0.5 - sdf).clamp(0.0, 1.0);
            let box_a = (cov * box_alpha as f32).round() as u8;
            if box_a == 0 {
                continue;
            }

            let idx = row_offset + x;
            let p = idx * 4;
            let is_border = sdf > -1.2;
            if is_border {
                pixels[p] = BORDER_B;
                pixels[p + 1] = BORDER_G;
                pixels[p + 2] = BORDER_R;
            } else {
                pixels[p] = BG_B;
                pixels[p + 1] = BG_G;
                pixels[p + 2] = BG_R;
            }
            pixels[p + 3] = 0;
            alpha_mask[idx] = alpha_mask[idx].max(box_a);
        }
    }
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

/// GDI ClearType ile `#14161A` üzerine çizilen pikselleri `UpdateLayeredWindow`
/// için doğru premultiplied BGRA biçimine dönüştürür.
///
/// - Kutu dışındaki pikseller (`mask == 0`) tamamen saydam kalır.
/// - Kutu içindeki metin pikselleri (`#14161A` ve `#2E3440` dışındaki tüm
///   ClearType alt-pikselleri) **tam opak (`alpha = 255`)** bırakılır; böylece
///   yazı kenarları karartılmaz veya bulanıklaşmaz.
/// - Saf arka plan ve kenarlık pikselleri `alpha_mask` değerine göre premultiply edilir.
fn finalize_layered_alpha(pixels: &mut [u8], alpha_mask: &[u8], box_alpha: u8) {
    for (px, &mask_a) in pixels.chunks_exact_mut(4).zip(alpha_mask.iter()) {
        if mask_a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            px[3] = 0;
            continue;
        }

        let is_bg_or_border = (px[0] == BG_B && px[1] == BG_G && px[2] == BG_R)
            || (px[0] == BORDER_B && px[1] == BORDER_G && px[2] == BORDER_R);

        if mask_a == box_alpha && !is_bg_or_border {
            // ClearType ile çizilmiş metin pikseli: tam opak, RGB değerine dokunma!
            px[3] = 255;
        } else {
            let a = mask_a as u32;
            px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
            px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
            px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
            px[3] = mask_a;
        }
    }
}

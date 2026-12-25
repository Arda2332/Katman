//! Liquid Glass (Sıvı Cam / Apple visionOS tarzı) Yönetim ve Ayarlar Paneli.
//!
//! - Sıfır WebView2 / Electron / harici GUI motoru; saf Rust + Win32
//!   `UpdateLayeredWindow` + gerçek arka plan Gaussian bulanıklaştırma +
//!   4 katmanlı SDF Liquid Glass materyali + ClearType `Segoe UI`.
//! - Monokrom Sıvı Cam estetiği: cırtlak mavi / neon çerçeve / düz koyu kutu yok.
//!   Hiyerarşi yalnızca camın ışık kırılması, opaklığı ve saf beyaz tipografiyle kurulur.
//! - Tek şeffaf pencere içinde 10 px boşluklu **4 bağımsız yüzen cam parça**:
//!   1. Sol üst başlık & sürükleme kapsülü (tam pill, beyaz logo, sade durum noktası)
//!   2. Üst sağ dairesel `-` simge durumuna küçültme cam düğmesi
//!   3. Üst sağ dairesel `×` tepsiye gizleme cam düğmesi (uygulamayı kapatmaz)
//!   4. Alt ana gövde: dinamik sekmeli sıvı cam kart
//! - Kapalıyken veya boşta beklerken animasyon döngüsü yoktur (~%0 CPU / %0 GPU).

use std::ffi::c_void;
use std::sync::mpsc::Sender;

use anyhow::{bail, Context, Result};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, COLORREF, ERROR_CLASS_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, POINT,
    RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    DrawTextW, GdiFlush, MonitorFromPoint, ScreenToClient, SetBkMode, SetTextColor, AC_SRC_ALPHA,
    AC_SRC_OVER, BLENDFUNCTION, DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE,
    DT_VCENTER, DT_WORDBREAK, HDC, MONITOR_DEFAULTTOPRIMARY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_CONTROL, VK_ESCAPE, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowRect, LoadCursorW, PostMessageW, RegisterClassW, SetCursor, SetForegroundWindow,
    SetWindowDisplayAffinity, SetWindowLongPtrW, ShowWindow, UpdateLayeredWindow, GWLP_USERDATA,
    HMENU, HTCAPTION, HTCLIENT, HTTRANSPARENT, IDC_ARROW, IDC_HAND, SM_CXSCREEN, SM_CYSCREEN,
    SW_HIDE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE,
    WM_CAPTURECHANGED, WM_CLOSE, WM_EXITSIZEMOVE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_NCHITTEST, WM_SETCURSOR, WM_SYSKEYDOWN, WNDCLASSW, WS_EX_LAYERED,
    WS_MINIMIZEBOX, WS_POPUP,
};

use crate::capture::{self, ScreenRect};
use crate::config::{
    vk_to_hotkey_string, Config, MAX_FONT_PX_LIMIT, MAX_OVERLAY_ALPHA, MIN_FONT_PX_LIMIT,
    MIN_OVERLAY_ALPHA,
};
use crate::gdi::{rgb, DibSection, GdiObject, MemoryDc, ScreenDc, SelectGuard};
use crate::overlay::WM_KATMAN_UI_ACTION;

const PANEL_CLASS: PCWSTR = w!("KatmanLiquidGlassPanel");
const WM_MOUSELEAVE: u32 = 0x02A3;
const GITHUB_URL: &str = "https://github.com/ardad/Katman";

// Mantıksal (96 DPI) ölçüler: 4 adacık + yumuşak dış gölge payı
const SHADOW_PAD: i32 = 18;
const CONTENT_W: i32 = 620;
const CONTENT_H: i32 = 486;
const LOGICAL_W: i32 = CONTENT_W + SHADOW_PAD * 2;
const LOGICAL_H: i32 = CONTENT_H + SHADOW_PAD * 2;

const GAP: i32 = 10;
const TOP_H: i32 = 46;
const ORB_D: i32 = 46; // Üst sağ tam yuvarlak cam düğmeler
const TITLE_W: i32 = CONTENT_W - ORB_D * 2 - GAP * 2; // 508

// Monokrom Liquid Glass tipografi & minimal durum noktaları
const TEXT_PURE: (u8, u8, u8) = (255, 255, 255);
const TEXT_SOFT: (u8, u8, u8) = (214, 218, 226); // ~%82 kırık beyaz
const TEXT_DIM: (u8, u8, u8) = (168, 174, 186);  // ~%64 ikincil beyaz
const DOT_READY: (u8, u8, u8) = (110, 231, 152); // Zarif, yumuşak yeşil nokta
const DOT_WARN: (u8, u8, u8) = (251, 191, 78);   // Zarif, yumuşak amber nokta

/// Dinamik sekme listesi — yeni sekme eklemek için buraya eklemek yeterlidir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Status,
    HowItWorks,
    Settings,
    About,
}

impl Tab {
    const ALL: &'static [Tab] = &[Tab::Status, Tab::HowItWorks, Tab::Settings, Tab::About];

    fn label(self) -> &'static str {
        match self {
            Tab::Status => "Durum & Kurulum",
            Tab::HowItWorks => "Nasıl Çalışır",
            Tab::Settings => "Ayarlar",
            Tab::About => "Hakkında",
        }
    }
}

/// Panelden ana `App` döngüsüne iletilen kullanıcı eylemleri.
#[derive(Debug, Clone)]
pub enum UiAction {
    InstallOcr,
    DownloadModel,
    TranslateNow,
    SetHotkey(String),
    SetAutoRefresh(bool),
    SetOverlayAlpha(u8),
    SetMinFontPx(u8),
}

/// Panelde gösterilen canlı sistem durumu.
#[derive(Debug, Clone)]
pub struct PanelSnapshot {
    pub ocr_ready: bool,
    pub ocr_installing: bool,
    pub model_ready: bool,
    pub model_downloading: bool,
    pub config: Config,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WidgetId {
    Minimize,
    HideToTray,
    Tab(Tab),
    InstallOcr,
    DownloadModel,
    TranslateNow,
    HotkeyButton,
    AutoRefreshToggle,
    AlphaSlider,
    FontSlider,
    OpenGithub,
}

#[derive(Debug, Clone, Copy)]
struct LogicalRect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl LogicalRect {
    /// İçerik koordinatından (0..CONTENT_W) gölge paylı pencere koordinatına çevirir.
    const fn content(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            x: x + SHADOW_PAD,
            y: y + SHADOW_PAD,
            w,
            h,
        }
    }

    const fn raw(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    fn contains(self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
}

#[derive(Debug, Clone, Copy)]
struct HitRegion {
    id: WidgetId,
    rect: LogicalRect,
}

/// Cam yüzey materyali parametreleri (4 katmanlı Liquid Glass).
#[derive(Clone, Copy)]
struct GlassStyle {
    radius: f32,
    /// Arka plan koyu nötr denge opaklığı (0.0..1.0)
    smoke_alpha: f32,
    /// Üst/alt gümüşi sütlü cam parlaklığı (0.0..1.0)
    milk_top: f32,
    milk_bot: f32,
    /// Hafif renk tonu (örn. `×` hover'da çok ince sıcak gül tonu)
    tint_rgb: (f32, f32, f32),
    tint_alpha: f32,
    /// Specular kenar kırılma yoğunluğu (0.0..1.0)
    specular_strength: f32,
    /// İç derinlik (inner glow / bevel) genişliği (px) ve yoğunluğu
    inner_glow_px: f32,
    inner_glow_alpha: f32,
    /// Dış gölge çizilsin mi (yalnızca 4 ana yüzen parça için)
    drop_shadow: bool,
}

impl GlassStyle {
    fn island(radius: f32) -> Self {
        Self {
            radius,
            smoke_alpha: 0.48,
            milk_top: 0.21,
            milk_bot: 0.09,
            tint_rgb: (255.0, 255.0, 255.0),
            tint_alpha: 0.0,
            specular_strength: 1.0,
            inner_glow_px: 3.5,
            inner_glow_alpha: 0.16,
            drop_shadow: true,
        }
    }

    fn inner_card(radius: f32) -> Self {
        Self {
            radius,
            smoke_alpha: 0.18,
            milk_top: 0.10,
            milk_bot: 0.05,
            tint_rgb: (255.0, 255.0, 255.0),
            tint_alpha: 0.0,
            specular_strength: 0.55,
            inner_glow_px: 2.5,
            inner_glow_alpha: 0.09,
            drop_shadow: false,
        }
    }

    fn pill_button(radius: f32, hovered: bool, emphasized: bool) -> Self {
        let boost: f32 = if hovered { 0.12 } else { 0.0 } + if emphasized { 0.08 } else { 0.0 };
        Self {
            radius,
            smoke_alpha: if emphasized { 0.12 } else { 0.16 },
            milk_top: (0.20_f32 + boost).min(0.45),
            milk_bot: (0.10_f32 + boost * 0.6).min(0.32),
            tint_rgb: (255.0, 255.0, 255.0),
            tint_alpha: 0.0,
            specular_strength: if hovered || emphasized { 1.15 } else { 0.85 },
            inner_glow_px: 3.0,
            inner_glow_alpha: if hovered { 0.24 } else { 0.15 },
            drop_shadow: false,
        }
    }
}

/// Pencere mesaj yordamının eriştiği durum (yalnızca ana UI iş parçacığında yaşar).
struct PanelState {
    hwnd: HWND,
    notify_hwnd: isize,
    action_tx: Sender<UiAction>,
    dpi_scale: f32,
    excluded_from_capture: bool,
    /// Pencerenin arkasındaki gerçek masaüstünün Gaussian bulanıklaştırılmış BGRA kopyası.
    backdrop_blurred: Vec<u8>,
    backdrop_size: (usize, usize),
    active_tab: Tab,
    snapshot: PanelSnapshot,
    hovered: Option<WidgetId>,
    dragging_slider: Option<WidgetId>,
    capturing_hotkey: bool,
    tracking_mouse: bool,
    hit_regions: Vec<HitRegion>,
    visible: bool,
}

impl PanelState {
    fn send_action(&self, action: UiAction) {
        let _ = self.action_tx.send(action);
        if self.notify_hwnd != 0 {
            unsafe {
                let _ = PostMessageW(
                    HWND(self.notify_hwnd as *mut c_void),
                    WM_KATMAN_UI_ACTION,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    fn px(&self, logical: i32) -> i32 {
        (logical as f32 * self.dpi_scale).round() as i32
    }

    fn to_logical(&self, phys_x: i32, phys_y: i32) -> (i32, i32) {
        (
            (phys_x as f32 / self.dpi_scale).round() as i32,
            (phys_y as f32 / self.dpi_scale).round() as i32,
        )
    }

    fn hit_test_widget(&self, lx: i32, ly: i32) -> Option<WidgetId> {
        self.hit_regions
            .iter()
            .rev()
            .find(|r| r.rect.contains(lx, ly))
            .map(|r| r.id)
    }

    fn in_drag_capsule(&self, lx: i32, ly: i32) -> bool {
        LogicalRect::content(0, 0, TITLE_W, TOP_H).contains(lx, ly)
    }

    fn in_any_island(&self, lx: i32, ly: i32) -> bool {
        LogicalRect::content(0, 0, TITLE_W, TOP_H).contains(lx, ly)
            || LogicalRect::content(TITLE_W + GAP, 0, ORB_D, ORB_D).contains(lx, ly)
            || LogicalRect::content(TITLE_W + GAP + ORB_D + GAP, 0, ORB_D, ORB_D).contains(lx, ly)
            || LogicalRect::content(0, TOP_H + GAP, CONTENT_W, CONTENT_H - TOP_H - GAP).contains(lx, ly)
    }

    /// Pencere arkasındaki gerçek ekran görüntüsünü yakalayıp hızlı Gaussian
    /// bulanıklaştırmadan geçirir (yalnızca açılışta ve sürükleme bitiminde çağrılır).
    fn refresh_backdrop_blur(&mut self) {
        if !self.excluded_from_capture {
            self.backdrop_blurred.clear();
            self.backdrop_size = (0, 0);
            return;
        }
        let mut rc = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut rc) }.is_err() {
            return;
        }
        let w = (rc.right - rc.left).max(0);
        let h = (rc.bottom - rc.top).max(0);
        if w <= 0 || h <= 0 {
            return;
        }
        let area = ScreenRect {
            x: rc.left,
            y: rc.top,
            width: w,
            height: h,
        };
        if let Ok(frame) = capture::capture(area) {
            let blurred = fast_gaussian_blur_bgra(&frame.pixels, w as usize, h as usize);
            self.backdrop_blurred = blurred;
            self.backdrop_size = (w as usize, h as usize);
        }
    }

    fn release_backdrop(&mut self) {
        self.backdrop_blurred.clear();
        self.backdrop_blurred.shrink_to_fit();
        self.backdrop_size = (0, 0);
    }

    fn update_slider_at(&mut self, slider: WidgetId, lx: i32) -> bool {
        let Some(region) = self.hit_regions.iter().find(|r| r.id == slider) else {
            return false;
        };
        let ratio = ((lx - region.rect.x) as f32 / region.rect.w.max(1) as f32).clamp(0.0, 1.0);
        match slider {
            WidgetId::AlphaSlider => {
                let val = (MIN_OVERLAY_ALPHA as f32
                    + ratio * (MAX_OVERLAY_ALPHA - MIN_OVERLAY_ALPHA) as f32)
                    .round() as u8;
                if val != self.snapshot.config.overlay_alpha {
                    self.snapshot.config.overlay_alpha = val;
                    self.send_action(UiAction::SetOverlayAlpha(val));
                    return true;
                }
            }
            WidgetId::FontSlider => {
                let val = (MIN_FONT_PX_LIMIT as f32
                    + ratio * (MAX_FONT_PX_LIMIT - MIN_FONT_PX_LIMIT) as f32)
                    .round() as u8;
                if val != self.snapshot.config.min_font_px {
                    self.snapshot.config.min_font_px = val;
                    self.send_action(UiAction::SetMinFontPx(val));
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    fn render(&mut self) -> Result<()> {
        let w = self.px(LOGICAL_W);
        let h = self.px(LOGICAL_H);
        let wu = w as usize;
        let hu = h as usize;
        let s = self.dpi_scale;

        let screen = ScreenDc::acquire()?;
        let memory = MemoryDc::compatible_with(screen.raw())?;
        let mut dib = DibSection::new(screen.raw(), w, h)?;
        dib.pixels_mut().fill(0); // 4 adacık arasındaki boşluklar %100 saydam

        let _selected = SelectGuard::new(memory.raw(), dib.as_gdi_object());
        let mut alpha_buf = vec![0u8; wu * hu];
        let backdrop = if self.backdrop_size == (wu, hu) {
            Some(self.backdrop_blurred.as_slice())
        } else {
            None
        };

        self.hit_regions.clear();

        // 1) 4 Bağımsız Yüzen Sıvı Cam Parçası
        let r_title = LogicalRect::content(0, 0, TITLE_W, TOP_H);
        let r_min = LogicalRect::content(TITLE_W + GAP, 0, ORB_D, ORB_D);
        let r_close = LogicalRect::content(TITLE_W + GAP + ORB_D + GAP, 0, ORB_D, ORB_D);
        let r_main = LogicalRect::content(0, TOP_H + GAP, CONTENT_W, CONTENT_H - TOP_H - GAP);

        self.hit_regions.push(HitRegion { id: WidgetId::Minimize, rect: r_min });
        self.hit_regions.push(HitRegion { id: WidgetId::HideToTray, rect: r_close });

        // Sol üst tam pill sürükleme kapsülü
        paint_liquid_glass(
            dib.pixels_mut(),
            &mut alpha_buf,
            backdrop,
            wu,
            hu,
            self.scale_rect(r_title),
            GlassStyle::island((TOP_H as f32 * 0.5) * s),
            s,
        );

        // Üst sağ tam yuvarlak `-` cam düğmesi
        let mut min_style = GlassStyle::island((ORB_D as f32 * 0.5) * s);
        if self.hovered == Some(WidgetId::Minimize) {
            min_style.milk_top += 0.14;
            min_style.milk_bot += 0.08;
            min_style.specular_strength = 1.25;
        }
        paint_liquid_glass(
            dib.pixels_mut(),
            &mut alpha_buf,
            backdrop,
            wu,
            hu,
            self.scale_rect(r_min),
            min_style,
            s,
        );

        // Üst sağ tam yuvarlak `×` tepsiye gizleme cam düğmesi
        let mut close_style = GlassStyle::island((ORB_D as f32 * 0.5) * s);
        if self.hovered == Some(WidgetId::HideToTray) {
            close_style.tint_rgb = (244.0, 92.0, 118.0);
            close_style.tint_alpha = 0.22;
            close_style.milk_top += 0.08;
            close_style.specular_strength = 1.2;
        }
        paint_liquid_glass(
            dib.pixels_mut(),
            &mut alpha_buf,
            backdrop,
            wu,
            hu,
            self.scale_rect(r_close),
            close_style,
            s,
        );

        // Alt ana sekmeli cam kart
        paint_liquid_glass(
            dib.pixels_mut(),
            &mut alpha_buf,
            backdrop,
            wu,
            hu,
            self.scale_rect(r_main),
            GlassStyle::island(20.0 * s),
            s,
        );

        // Sol üst kapsül içindeki minimal saf beyaz vektörel Katman logosu
        paint_katman_emblem(
            dib.pixels_mut(),
            &mut alpha_buf,
            wu,
            hu,
            self.px(r_title.x + 18),
            self.px(r_title.y + 13),
            self.px(20),
        );

        // Minimal durum noktası (çerçevesiz, yalnızca zarif nokta)
        let all_ready = self.snapshot.ocr_ready && self.snapshot.model_ready;
        let dot_color = if all_ready { DOT_READY } else { DOT_WARN };
        paint_circle_blend(
            dib.pixels_mut(),
            &mut alpha_buf,
            wu,
            hu,
            (r_title.x + TITLE_W - 102) as f32 * s,
            (r_title.y as f32 + TOP_H as f32 * 0.5) * s,
            3.8 * s,
            dot_color,
            1.0,
        );

        // Üst sağ `-` ve `×` ince zarif saf beyaz çizgi ikonları
        paint_minus_icon(
            dib.pixels_mut(),
            &mut alpha_buf,
            wu,
            hu,
            (r_min.x as f32 + ORB_D as f32 * 0.5) * s,
            (r_min.y as f32 + ORB_D as f32 * 0.5) * s,
            6.5 * s,
            1.4 * s,
        );
        paint_close_icon(
            dib.pixels_mut(),
            &mut alpha_buf,
            wu,
            hu,
            (r_close.x as f32 + ORB_D as f32 * 0.5) * s,
            (r_close.y as f32 + ORB_D as f32 * 0.5) * s,
            5.2 * s,
            1.4 * s,
        );

        // 2) Dinamik sekme çubuğu (çerçevesiz hafif cam kanal + aktif cam kapsül)
        let tab_bar = LogicalRect::content(18, TOP_H + GAP + 14, CONTENT_W - 36, 36);
        paint_liquid_glass(
            dib.pixels_mut(),
            &mut alpha_buf,
            backdrop,
            wu,
            hu,
            self.scale_rect(tab_bar),
            GlassStyle {
                radius: 18.0 * s,
                smoke_alpha: 0.16,
                milk_top: 0.05,
                milk_bot: 0.03,
                tint_rgb: (255.0, 255.0, 255.0),
                tint_alpha: 0.0,
                specular_strength: 0.35,
                inner_glow_px: 1.5,
                inner_glow_alpha: 0.05,
                drop_shadow: false,
            },
            s,
        );

        let tab_count = Tab::ALL.len() as i32;
        let inner_pad = 3;
        let tab_w = (tab_bar.w - inner_pad * 2) / tab_count;
        let mut tab_rects = Vec::with_capacity(Tab::ALL.len());
        for (idx, &tab) in Tab::ALL.iter().enumerate() {
            let rx = tab_bar.x + inner_pad + idx as i32 * tab_w;
            let rw = if idx == Tab::ALL.len() - 1 {
                (tab_bar.x + tab_bar.w - inner_pad) - rx
            } else {
                tab_w
            };
            let tr = LogicalRect::raw(rx, tab_bar.y + inner_pad, rw, tab_bar.h - inner_pad * 2);
            self.hit_regions.push(HitRegion { id: WidgetId::Tab(tab), rect: tr });
            tab_rects.push((tab, tr));

            if tab == self.active_tab {
                paint_liquid_glass(
                    dib.pixels_mut(),
                    &mut alpha_buf,
                    backdrop,
                    wu,
                    hu,
                    self.scale_rect(tr),
                    GlassStyle {
                        radius: (tr.h as f32 * 0.5) * s,
                        smoke_alpha: 0.08,
                        milk_top: 0.28,
                        milk_bot: 0.16,
                        tint_rgb: (255.0, 255.0, 255.0),
                        tint_alpha: 0.0,
                        specular_strength: 0.95,
                        inner_glow_px: 2.5,
                        inner_glow_alpha: 0.18,
                        drop_shadow: false,
                    },
                    s,
                );
            } else if self.hovered == Some(WidgetId::Tab(tab)) {
                paint_liquid_glass(
                    dib.pixels_mut(),
                    &mut alpha_buf,
                    backdrop,
                    wu,
                    hu,
                    self.scale_rect(tr),
                    GlassStyle {
                        radius: (tr.h as f32 * 0.5) * s,
                        smoke_alpha: 0.04,
                        milk_top: 0.11,
                        milk_bot: 0.07,
                        tint_rgb: (255.0, 255.0, 255.0),
                        tint_alpha: 0.0,
                        specular_strength: 0.35,
                        inner_glow_px: 1.5,
                        inner_glow_alpha: 0.06,
                        drop_shadow: false,
                    },
                    s,
                );
            }
        }

        // 3) Aktif sekmenin cam kart/buton/slider şekilleri (alttaki ana cam üzerine harmanlanır)
        let content_top = (tab_bar.y - SHADOW_PAD) + tab_bar.h + 16;
        match self.active_tab {
            Tab::Status => self.paint_status_shapes(&mut dib, &mut alpha_buf, wu, hu, content_top),
            Tab::HowItWorks => self.paint_how_shapes(&mut dib, &mut alpha_buf, wu, hu, content_top),
            Tab::Settings => self.paint_settings_shapes(&mut dib, &mut alpha_buf, wu, hu, content_top),
            Tab::About => self.paint_about_shapes(&mut dib, &mut alpha_buf, wu, hu, content_top),
        }

        // 4) GDI ClearType saf beyaz / kırık beyaz tipografi katmanı
        unsafe {
            SetBkMode(memory.raw(), TRANSPARENT);
        }
        let f_title = GdiObject::ui_font_bold(self.px(16))?;
        let f_semi = GdiObject::ui_font(self.px(14))?;
        let f_body = GdiObject::ui_font_regular(self.px(13))?;
        let f_small = GdiObject::ui_font_regular(self.px(12))?;

        // Sol üst kapsül yazıları
        self.draw_text(
            memory.raw(),
            &f_title,
            LogicalRect::content(48, 0, 96, TOP_H),
            "Katman",
            TEXT_PURE,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            memory.raw(),
            &f_small,
            LogicalRect::content(112, 1, 64, TOP_H),
            concat!("v", env!("CARGO_PKG_VERSION")),
            TEXT_DIM,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        let status_label = if all_ready { "Hazır" } else { "Eksik Bileşen" };
        self.draw_text(
            memory.raw(),
            &f_small,
            LogicalRect::content(TITLE_W - 92, 0, 82, TOP_H),
            status_label,
            TEXT_PURE,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );

        // Sekme başlıkları
        for (tab, tr) in tab_rects {
            let color = if tab == self.active_tab {
                TEXT_PURE
            } else if self.hovered == Some(WidgetId::Tab(tab)) {
                TEXT_SOFT
            } else {
                TEXT_DIM
            };
            self.draw_text(
                memory.raw(),
                &f_semi,
                tr,
                tab.label(),
                color,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }

        // Aktif sekme yazıları
        match self.active_tab {
            Tab::Status => self.draw_status_text(memory.raw(), &f_semi, &f_body, &f_small, content_top),
            Tab::HowItWorks => self.draw_how_text(memory.raw(), &f_semi, &f_body, &f_small, content_top),
            Tab::Settings => self.draw_settings_text(memory.raw(), &f_semi, &f_body, &f_small, content_top),
            Tab::About => self.draw_about_text(memory.raw(), &f_title, &f_semi, &f_body, &f_small, content_top),
        }

        unsafe {
            let _ = GdiFlush();
        }
        finalize_premultiplied_glass(dib.pixels_mut(), &alpha_buf);

        let size = SIZE { cx: w, cy: h };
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
                None,
                Some(&size),
                memory.raw(),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
        .context("Liquid Glass panel yüzeyi güncellenemedi")
    }

    fn paint_status_shapes(
        &mut self,
        dib: &mut DibSection,
        alpha: &mut [u8],
        w: usize,
        h: usize,
        top: i32,
    ) {
        let s = self.dpi_scale;
        let card1 = LogicalRect::content(20, top, CONTENT_W - 40, 102);
        let card2 = LogicalRect::content(20, top + 116, CONTENT_W - 40, 102);
        let btn_translate = LogicalRect::content(20, top + 242, 214, 42);

        for card in [card1, card2] {
            paint_liquid_glass(dib.pixels_mut(), alpha, None, w, h, self.scale_rect(card), GlassStyle::inner_card(14.0 * s), s);
        }

        // Minimal çerçevesiz durum noktaları (● Yüklü / ● Eksik)
        let dot1 = if self.snapshot.ocr_ready { DOT_READY } else { DOT_WARN };
        paint_circle_blend(
            dib.pixels_mut(),
            alpha,
            w,
            h,
            (card1.x + 22) as f32 * s,
            (card1.y + 26) as f32 * s,
            3.8 * s,
            dot1,
            1.0,
        );
        let dot2 = if self.snapshot.model_ready { DOT_READY } else { DOT_WARN };
        paint_circle_blend(
            dib.pixels_mut(),
            alpha,
            w,
            h,
            (card2.x + 22) as f32 * s,
            (card2.y + 26) as f32 * s,
            3.8 * s,
            dot2,
            1.0,
        );

        // Eksik bileşenler için cam kapsül butonlar
        if !self.snapshot.ocr_ready {
            let btn = LogicalRect::raw(card1.x + card1.w - 134, card1.y + 33, 118, 36);
            self.hit_regions.push(HitRegion { id: WidgetId::InstallOcr, rect: btn });
            let hover = self.hovered == Some(WidgetId::InstallOcr);
            paint_liquid_glass(
                dib.pixels_mut(),
                alpha,
                None,
                w,
                h,
                self.scale_rect(btn),
                GlassStyle::pill_button(18.0 * s, hover, false),
                s,
            );
        }
        if !self.snapshot.model_ready {
            let btn = LogicalRect::raw(card2.x + card2.w - 144, card2.y + 33, 128, 36);
            self.hit_regions.push(HitRegion { id: WidgetId::DownloadModel, rect: btn });
            let hover = self.hovered == Some(WidgetId::DownloadModel);
            paint_liquid_glass(
                dib.pixels_mut(),
                alpha,
                None,
                w,
                h,
                self.scale_rect(btn),
                GlassStyle::pill_button(18.0 * s, hover, false),
                s,
            );
        }

        // Birincil eylem: parlak ve kalın specular kenarlı cam kapsül buton (mavi değil!)
        self.hit_regions.push(HitRegion { id: WidgetId::TranslateNow, rect: btn_translate });
        let hover = self.hovered == Some(WidgetId::TranslateNow);
        paint_liquid_glass(
            dib.pixels_mut(),
            alpha,
            None,
            w,
            h,
            self.scale_rect(btn_translate),
            GlassStyle::pill_button(21.0 * s, hover, true),
            s,
        );
    }

    fn draw_status_text(&self, dc: HDC, f_semi: &GdiObject, f_body: &GdiObject, f_small: &GdiObject, top: i32) {
        let card1 = LogicalRect::content(20, top, CONTENT_W - 40, 102);
        let card2 = LogicalRect::content(20, top + 116, CONTENT_W - 40, 102);

        // Kart 1: OCR
        let ocr_state = if self.snapshot.ocr_ready { "Yüklü" } else if self.snapshot.ocr_installing { "Kuruluyor" } else { "Eksik" };
        self.draw_text(dc, f_small, LogicalRect::raw(card1.x + 32, card1.y + 16, 72, 20), ocr_state, TEXT_PURE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        self.draw_text(dc, f_semi, LogicalRect::raw(card1.x + 108, card1.y + 15, 310, 22), "Windows OCR Paketi (en-US)", TEXT_PURE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        self.draw_text(dc, f_body, LogicalRect::raw(card1.x + 18, card1.y + 46, 410, 44), "Ekran metinlerini ek model indirmeden ve GPU kullanmadan yerel olarak okur.", TEXT_SOFT, DT_LEFT | DT_WORDBREAK);
        if !self.snapshot.ocr_ready {
            let btn = LogicalRect::raw(card1.x + card1.w - 134, card1.y + 33, 118, 36);
            let txt = if self.snapshot.ocr_installing { "Kuruluyor..." } else { "Kur (UAC)" };
            self.draw_text(dc, f_semi, btn, txt, TEXT_PURE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }

        // Kart 2: ONNX NMT
        let nmt_state = if self.snapshot.model_ready { "Yüklü" } else if self.snapshot.model_downloading { "İniyor" } else { "Eksik" };
        self.draw_text(dc, f_small, LogicalRect::raw(card2.x + 32, card2.y + 16, 72, 20), nmt_state, TEXT_PURE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        self.draw_text(dc, f_semi, LogicalRect::raw(card2.x + 108, card2.y + 15, 320, 22), "Yerel Çeviri Modeli (OPUS-MT INT8)", TEXT_PURE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        self.draw_text(dc, f_body, LogicalRect::raw(card2.x + 18, card2.y + 46, 405, 44), "Uzun cümleler için %100 çevrimdışı CPU NMT motoru (~340 MB). Yoksa hızlı sözlük çalışır.", TEXT_SOFT, DT_LEFT | DT_WORDBREAK);
        if !self.snapshot.model_ready {
            let btn = LogicalRect::raw(card2.x + card2.w - 144, card2.y + 33, 128, 36);
            let txt = if self.snapshot.model_downloading { "İndiriliyor..." } else { "İndir (~340 MB)" };
            self.draw_text(dc, f_semi, btn, txt, TEXT_PURE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }

        // Alt hızlı aksiyon
        let btn_translate = LogicalRect::content(20, top + 242, 214, 42);
        self.draw_text(dc, f_semi, btn_translate, "Şimdi Ekranı Çevir", TEXT_PURE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        let hint = format!("Kısayol: {}  •  Kapat: Esc", self.snapshot.config.hotkey);
        self.draw_text(dc, f_body, LogicalRect::content(250, top + 242, 346, 42), &hint, TEXT_SOFT, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    }

    fn paint_how_shapes(
        &mut self,
        dib: &mut DibSection,
        alpha: &mut [u8],
        w: usize,
        h: usize,
        top: i32,
    ) {
        let s = self.dpi_scale;
        let cw = (CONTENT_W - 40 - 14) / 2;
        let ch = 128;
        for idx in 0..4 {
            let col = idx % 2;
            let row = idx / 2;
            let card = LogicalRect::content(20 + col * (cw + 14), top + row * (ch + 14), cw, ch);
            paint_liquid_glass(dib.pixels_mut(), alpha, None, w, h, self.scale_rect(card), GlassStyle::inner_card(14.0 * s), s);
            let pill = LogicalRect::raw(card.x + 14, card.y + 14, 30, 22);
            paint_liquid_glass(dib.pixels_mut(), alpha, None, w, h, self.scale_rect(pill), GlassStyle::pill_button(11.0 * s, false, false), s);
        }
    }

    fn draw_how_text(&self, dc: HDC, f_semi: &GdiObject, f_body: &GdiObject, f_small: &GdiObject, top: i32) {
        let cw = (CONTENT_W - 40 - 14) / 2;
        let ch = 128;
        let step1_desc = format!(
            "{} tuşlarına basın. Aktif monitör doğrudan RAM'e alınır ve yerel olarak çevrilir.",
            self.snapshot.config.hotkey
        );
        let steps = [
            ("01", "Kısayola Bas", step1_desc.as_str()),
            ("02", "Kesintisiz Kullan", "Click-through katmanı açıkken alttaki programa tıklamaya, kaydırmaya ve yazmaya devam edin."),
            ("03", "Akıllı Yenileme", "Sayfayı kaydırınca 500 ms, tıklayınca 800 ms sonra değişen içerik otomatik yenilenir."),
            ("04", "Esc ile Temizle", "Esc tuşu katmanı kapatır, fare kancasını kaldırır ve belleği anında serbest bırakır."),
        ];
        for (idx, (num, title, desc)) in steps.iter().enumerate() {
            let col = (idx % 2) as i32;
            let row = (idx / 2) as i32;
            let card = LogicalRect::content(20 + col * (cw + 14), top + row * (ch + 14), cw, ch);
            self.draw_text(dc, f_small, LogicalRect::raw(card.x + 14, card.y + 14, 30, 22), num, TEXT_PURE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            self.draw_text(dc, f_semi, LogicalRect::raw(card.x + 52, card.y + 13, cw - 66, 24), title, TEXT_PURE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            self.draw_text(dc, f_body, LogicalRect::raw(card.x + 14, card.y + 46, cw - 28, 72), desc, TEXT_SOFT, DT_LEFT | DT_WORDBREAK);
        }
    }

    fn paint_settings_shapes(
        &mut self,
        dib: &mut DibSection,
        alpha: &mut [u8],
        w: usize,
        h: usize,
        top: i32,
    ) {
        let s = self.dpi_scale;
        let row_h = 62;
        let row_gap = 10;

        for i in 0..4 {
            let row = LogicalRect::content(20, top + i * (row_h + row_gap), CONTENT_W - 40, row_h);
            paint_liquid_glass(dib.pixels_mut(), alpha, None, w, h, self.scale_rect(row), GlassStyle::inner_card(14.0 * s), s);
        }

        // Satır 0: Kısayol cam kapsülü
        let hk_btn = LogicalRect::content(CONTENT_W - 216, top + 14, 180, 34);
        self.hit_regions.push(HitRegion { id: WidgetId::HotkeyButton, rect: hk_btn });
        let hk_hover = self.hovered == Some(WidgetId::HotkeyButton);
        paint_liquid_glass(
            dib.pixels_mut(),
            alpha,
            None,
            w,
            h,
            self.scale_rect(hk_btn),
            GlassStyle::pill_button(17.0 * s, hk_hover, self.capturing_hotkey),
            s,
        );

        // Satır 1: Monokrom Sıvı Cam Toggle anahtarı
        let y1 = top + (row_h + row_gap);
        let toggle = LogicalRect::content(CONTENT_W - 88, y1 + 18, 52, 26);
        self.hit_regions.push(HitRegion { id: WidgetId::AutoRefreshToggle, rect: toggle });
        let on = self.snapshot.config.auto_refresh;
        paint_liquid_glass(
            dib.pixels_mut(),
            alpha,
            None,
            w,
            h,
            self.scale_rect(toggle),
            GlassStyle {
                radius: 13.0 * s,
                smoke_alpha: if on { 0.05 } else { 0.20 },
                milk_top: if on { 0.42 } else { 0.12 },
                milk_bot: if on { 0.30 } else { 0.07 },
                tint_rgb: (255.0, 255.0, 255.0),
                tint_alpha: 0.0,
                specular_strength: if on { 1.0 } else { 0.55 },
                inner_glow_px: 2.0,
                inner_glow_alpha: 0.14,
                drop_shadow: false,
            },
            s,
        );
        let knob_cx = if on { toggle.x + toggle.w - 13 } else { toggle.x + 13 };
        paint_circle_blend(
            dib.pixels_mut(),
            alpha,
            w,
            h,
            knob_cx as f32 * s,
            (toggle.y + 13) as f32 * s,
            9.5 * s,
            TEXT_PURE,
            0.96,
        );

        // Satır 2: Opaklık Sıvı Cam Slider'ı
        let y2 = top + 2 * (row_h + row_gap);
        let alpha_ratio = (self.snapshot.config.overlay_alpha - MIN_OVERLAY_ALPHA) as f32
            / (MAX_OVERLAY_ALPHA - MIN_OVERLAY_ALPHA) as f32;
        self.paint_glass_slider(
            dib,
            alpha,
            w,
            h,
            LogicalRect::content(CONTENT_W - 246, y2 + 20, 162, 22),
            WidgetId::AlphaSlider,
            alpha_ratio,
        );

        // Satır 3: Minimum Yazı Boyutu Sıvı Cam Slider'ı
        let y3 = top + 3 * (row_h + row_gap);
        let font_ratio = (self.snapshot.config.min_font_px - MIN_FONT_PX_LIMIT) as f32
            / (MAX_FONT_PX_LIMIT - MIN_FONT_PX_LIMIT) as f32;
        self.paint_glass_slider(
            dib,
            alpha,
            w,
            h,
            LogicalRect::content(CONTENT_W - 246, y3 + 20, 162, 22),
            WidgetId::FontSlider,
            font_ratio,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_glass_slider(
        &mut self,
        dib: &mut DibSection,
        alpha: &mut [u8],
        w: usize,
        h: usize,
        rect: LogicalRect,
        id: WidgetId,
        ratio: f32,
    ) {
        let s = self.dpi_scale;
        self.hit_regions.push(HitRegion { id, rect });

        // İnce yarı saydam cam ray
        let track = LogicalRect::raw(rect.x, rect.y + 8, rect.w, 6);
        paint_liquid_glass(
            dib.pixels_mut(),
            alpha,
            None,
            w,
            h,
            self.scale_rect(track),
            GlassStyle {
                radius: 3.0 * s,
                smoke_alpha: 0.16,
                milk_top: 0.10,
                milk_bot: 0.06,
                tint_rgb: (255.0, 255.0, 255.0),
                tint_alpha: 0.0,
                specular_strength: 0.35,
                inner_glow_px: 1.0,
                inner_glow_alpha: 0.05,
                drop_shadow: false,
            },
            s,
        );

        // Parlak beyaz cam dolgu
        let fill_w = ((rect.w as f32) * ratio).round().max(6.0) as i32;
        let fill = LogicalRect::raw(rect.x, rect.y + 8, fill_w.min(rect.w), 6);
        paint_liquid_glass(
            dib.pixels_mut(),
            alpha,
            None,
            w,
            h,
            self.scale_rect(fill),
            GlassStyle {
                radius: 3.0 * s,
                smoke_alpha: 0.0,
                milk_top: 0.68,
                milk_bot: 0.50,
                tint_rgb: (255.0, 255.0, 255.0),
                tint_alpha: 0.0,
                specular_strength: 0.6,
                inner_glow_px: 1.0,
                inner_glow_alpha: 0.2,
                drop_shadow: false,
            },
            s,
        );

        // Şeffaf Sıvı Cam kapsül tutamaç (thumb)
        let thumb_w = 24;
        let thumb_h = 15;
        let thumb_x = (rect.x as f32 + (rect.w as f32) * ratio - thumb_w as f32 * 0.5).round() as i32;
        let thumb_y = rect.y + (rect.h - thumb_h) / 2;
        let thumb = LogicalRect::raw(thumb_x, thumb_y, thumb_w, thumb_h);
        paint_liquid_glass(
            dib.pixels_mut(),
            alpha,
            None,
            w,
            h,
            self.scale_rect(thumb),
            GlassStyle {
                radius: (thumb_h as f32 * 0.5) * s,
                smoke_alpha: 0.04,
                milk_top: 0.42,
                milk_bot: 0.22,
                tint_rgb: (255.0, 255.0, 255.0),
                tint_alpha: 0.0,
                specular_strength: 1.35,
                inner_glow_px: 2.5,
                inner_glow_alpha: 0.28,
                drop_shadow: false,
            },
            s,
        );
    }

    fn draw_settings_text(&self, dc: HDC, f_semi: &GdiObject, f_body: &GdiObject, f_small: &GdiObject, top: i32) {
        let row_h = 62;
        let row_gap = 10;

        // Satır 0: Kısayol
        self.draw_text(dc, f_semi, LogicalRect::content(36, top + 10, 300, 22), "Çeviri Kısayolu", TEXT_PURE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        self.draw_text(dc, f_small, LogicalRect::content(36, top + 34, 330, 18), "Değiştirmek için kapsüle tıklayıp yeni tuşlara basın", TEXT_SOFT, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        let hk_btn = LogicalRect::content(CONTENT_W - 216, top + 14, 180, 34);
        let hk_label = if self.capturing_hotkey { "Tuşlara basın..." } else { &self.snapshot.config.hotkey };
        self.draw_text(dc, f_semi, hk_btn, hk_label, TEXT_PURE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

        // Satır 1: Otomatik yenileme
        let y1 = top + (row_h + row_gap);
        self.draw_text(dc, f_semi, LogicalRect::content(36, y1 + 10, 340, 22), "Otomatik Yenileme", TEXT_PURE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        self.draw_text(dc, f_small, LogicalRect::content(36, y1 + 34, 420, 18), "Kaydırma (500 ms) ve tıklama (800 ms) sonrası otomatik günceller", TEXT_SOFT, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

        // Satır 2: Opaklık
        let y2 = top + 2 * (row_h + row_gap);
        let pct = (self.snapshot.config.overlay_alpha as u32 * 100 + 127) / 255;
        self.draw_text(dc, f_semi, LogicalRect::content(36, y2 + 10, 260, 22), "Çeviri Kutusu Opaklığı", TEXT_PURE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        self.draw_text(dc, f_small, LogicalRect::content(36, y2 + 34, 300, 18), "Arkadaki İngilizce yazıyı kapatma düzeyi", TEXT_SOFT, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        self.draw_text(dc, f_body, LogicalRect::content(CONTENT_W - 76, y2 + 18, 46, 24), &format!("%{pct}"), TEXT_PURE, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);

        // Satır 3: Minimum yazı boyutu
        let y3 = top + 3 * (row_h + row_gap);
        self.draw_text(dc, f_semi, LogicalRect::content(36, y3 + 10, 260, 22), "Minimum Yazı Boyutu", TEXT_PURE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        self.draw_text(dc, f_small, LogicalRect::content(36, y3 + 34, 300, 18), "Küçük metinler için en düşük okunabilir boyut (96 DPI)", TEXT_SOFT, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        self.draw_text(dc, f_body, LogicalRect::content(CONTENT_W - 76, y3 + 18, 46, 24), &format!("{} px", self.snapshot.config.min_font_px), TEXT_PURE, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
    }

    fn paint_about_shapes(
        &mut self,
        dib: &mut DibSection,
        alpha: &mut [u8],
        w: usize,
        h: usize,
        top: i32,
    ) {
        let s = self.dpi_scale;
        let card = LogicalRect::content(20, top, CONTENT_W - 40, 222);
        paint_liquid_glass(dib.pixels_mut(), alpha, None, w, h, self.scale_rect(card), GlassStyle::inner_card(14.0 * s), s);

        let gh_btn = LogicalRect::content(20, top + 240, 204, 40);
        self.hit_regions.push(HitRegion { id: WidgetId::OpenGithub, rect: gh_btn });
        let hover = self.hovered == Some(WidgetId::OpenGithub);
        paint_liquid_glass(
            dib.pixels_mut(),
            alpha,
            None,
            w,
            h,
            self.scale_rect(gh_btn),
            GlassStyle::pill_button(20.0 * s, hover, true),
            s,
        );
    }

    fn draw_about_text(&self, dc: HDC, f_title: &GdiObject, f_semi: &GdiObject, f_body: &GdiObject, f_small: &GdiObject, top: i32) {
        self.draw_text(dc, f_title, LogicalRect::content(38, top + 18, 300, 26), concat!("Katman v", env!("CARGO_PKG_VERSION")), TEXT_PURE, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        self.draw_text(dc, f_small, LogicalRect::content(38, top + 46, 380, 20), "MIT Lisanslı Açık Kaynak  •  Saf Rust + Win32 + CPU ONNX", TEXT_DIM, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        self.draw_text(
            dc,
            f_body,
            LogicalRect::content(38, top + 78, CONTENT_W - 76, 128),
            "Katman, Windows 11 için %100 yerel ve çevrimdışı çalışan, tıklamaları arkadaki uygulamaya geçiren anlık ekran çeviri katmanıdır.\n\n• API, bulut sunucu, telemetri veya GPU yükü yoktur.\n• Tüm ayarlar ve modeller uygulama klasöründe taşınabilir olarak saklanır.",
            TEXT_SOFT,
            DT_LEFT | DT_WORDBREAK,
        );
        let gh_btn = LogicalRect::content(20, top + 240, 204, 40);
        self.draw_text(dc, f_semi, gh_btn, "GitHub Deposunu Aç", TEXT_PURE, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }

    fn scale_rect(&self, r: LogicalRect) -> (i32, i32, i32, i32) {
        (self.px(r.x), self.px(r.y), self.px(r.w), self.px(r.h))
    }

    fn draw_text(
        &self,
        dc: HDC,
        font: &GdiObject,
        rect: LogicalRect,
        text: &str,
        color: (u8, u8, u8),
        flags: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
    ) {
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        if wide.is_empty() {
            return;
        }
        let (x, y, w, h) = self.scale_rect(rect);
        let mut rc = RECT { left: x, top: y, right: x + w, bottom: y + h };
        let _sel = SelectGuard::new(dc, font.raw());
        unsafe {
            SetTextColor(dc, rgb(color.0, color.1, color.2));
            DrawTextW(dc, &mut wide, &mut rc, flags | DT_NOPREFIX);
        }
    }
}

/// Ana döngü tarafından sahip olunan yüzen Liquid Glass kontrol paneli.
pub struct ControlPanel {
    state: Box<PanelState>,
}

impl ControlPanel {
    pub fn new(
        notify_hwnd: isize,
        action_tx: Sender<UiAction>,
        snapshot: PanelSnapshot,
    ) -> Result<Self> {
        let hinstance: HINSTANCE = unsafe { GetModuleHandleW(PCWSTR::null()) }
            .context("Panel modül tanıtıcısı alınamadı")?
            .into();
        register_panel_class(hinstance)?;

        let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        let dpi_scale = primary_dpi(screen_w / 2, screen_h / 2) as f32 / 96.0;
        let phys_w = (LOGICAL_W as f32 * dpi_scale).round() as i32;
        let phys_h = (LOGICAL_H as f32 * dpi_scale).round() as i32;
        let pos_x = ((screen_w - phys_w) / 2).max(0);
        let pos_y = ((screen_h - phys_h) / 2).max(0);

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED,
                PANEL_CLASS,
                w!("Katman"),
                WS_POPUP | WS_MINIMIZEBOX,
                pos_x,
                pos_y,
                phys_w,
                phys_h,
                HWND::default(),
                HMENU::default(),
                hinstance,
                None,
            )
        }
        .context("Katman kontrol paneli penceresi oluşturulamadı")?;

        // Gerçek arka plan bulanıklaştırması için kendi penceremizi yakalamadan hariç tut.
        let excluded_from_capture =
            unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) }.is_ok();

        let mut state = Box::new(PanelState {
            hwnd,
            notify_hwnd,
            action_tx,
            dpi_scale,
            excluded_from_capture,
            backdrop_blurred: Vec::new(),
            backdrop_size: (0, 0),
            active_tab: Tab::Status,
            snapshot,
            hovered: None,
            dragging_slider: None,
            capturing_hotkey: false,
            tracking_mouse: false,
            hit_regions: Vec::new(),
            visible: false,
        });

        let ptr: *mut PanelState = &mut *state;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        }

        Ok(Self { state })
    }

    /// Paneli belirtilen sekmede görünür yapar; açılırken arkasındaki arka planı
    /// bir kez yakalayıp bulanıklaştırarak gerçek buzlu cam efekti üretir.
    pub fn show(&mut self, tab: Option<Tab>, snapshot: PanelSnapshot) {
        if let Some(t) = tab {
            self.state.active_tab = t;
        }
        self.state.snapshot = snapshot;
        self.state.capturing_hotkey = false;
        self.state.refresh_backdrop_blur();
        let _ = self.state.render();
        unsafe {
            let _ = ShowWindow(self.state.hwnd, SW_RESTORE);
            let _ = ShowWindow(self.state.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.state.hwnd);
        }
        self.state.visible = true;
    }

    /// Paneli tepsiye gizler ve arka plan tamponunu serbest bırakır (~%0 CPU).
    pub fn hide(&mut self) {
        self.state.capturing_hotkey = false;
        self.state.dragging_slider = None;
        self.state.hovered = None;
        self.state.visible = false;
        self.state.release_backdrop();
        unsafe {
            let _ = ShowWindow(self.state.hwnd, SW_HIDE);
        }
    }

    /// Canlı durumu günceller; panel görünürse yeniden çizer.
    pub fn update_snapshot(&mut self, snapshot: PanelSnapshot) {
        self.state.snapshot = snapshot;
        if self.state.visible {
            let _ = self.state.render();
        }
    }
}

impl Drop for ControlPanel {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.state.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.state.hwnd);
        }
    }
}

fn register_panel_class(hinstance: HINSTANCE) -> Result<()> {
    let class = WNDCLASSW {
        lpfnWndProc: Some(panel_wndproc),
        hInstance: hinstance,
        lpszClassName: PANEL_CLASS,
        ..Default::default()
    };
    let atom = unsafe { RegisterClassW(&class) };
    if atom == 0 && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS {
        bail!("Panel pencere sınıfı kaydedilemedi");
    }
    Ok(())
}

fn primary_dpi(cx: i32, cy: i32) -> u32 {
    unsafe {
        let mon = MonitorFromPoint(POINT { x: cx, y: cy }, MONITOR_DEFAULTTOPRIMARY);
        let (mut dx, mut dy) = (96u32, 96u32);
        if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dy >= 96 {
            dy
        } else {
            96
        }
    }
}

unsafe extern "system" fn panel_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PanelState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &mut *ptr;

    match msg {
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let _ = ScreenToClient(hwnd, &mut pt);
            let (lx, ly) = state.to_logical(pt.x, pt.y);
            if state.in_drag_capsule(lx, ly) {
                return LRESULT(HTCAPTION as isize);
            }
            if state.in_any_island(lx, ly) {
                return LRESULT(HTCLIENT as isize);
            }
            // Adacıklar arasındaki boşluklar ve gölge alanı tıklamaları arkaya geçirir.
            LRESULT(HTTRANSPARENT as isize)
        }
        WM_EXITSIZEMOVE => {
            // Pencere yeni konumuna bırakılınca arka plan buzlu camını bir kez tazele.
            state.refresh_backdrop_blur();
            let _ = state.render();
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let cursor_id = if state.hovered.is_some() { IDC_HAND } else { IDC_ARROW };
            if let Ok(cur) = LoadCursorW(HINSTANCE::default(), cursor_id) {
                SetCursor(cur);
            }
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            if !state.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                state.tracking_mouse = true;
            }
            let (lx, ly) = state.to_logical(
                (lparam.0 & 0xFFFF) as i16 as i32,
                ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            );
            if let Some(slider) = state.dragging_slider {
                if state.update_slider_at(slider, lx) {
                    let _ = state.render();
                }
                return LRESULT(0);
            }
            let new_hover = state.hit_test_widget(lx, ly);
            if new_hover != state.hovered {
                state.hovered = new_hover;
                let _ = state.render();
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            state.tracking_mouse = false;
            if state.hovered.is_some() {
                state.hovered = None;
                let _ = state.render();
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (lx, ly) = state.to_logical(
                (lparam.0 & 0xFFFF) as i16 as i32,
                ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            );
            if let Some(widget) = state.hit_test_widget(lx, ly) {
                handle_click(state, widget, lx);
            } else if state.capturing_hotkey {
                state.capturing_hotkey = false;
                let _ = state.render();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            if state.dragging_slider.take().is_some() {
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if state.capturing_hotkey {
                let vk = wparam.0 as u32;
                if vk == VK_ESCAPE.0 as u32 {
                    state.capturing_hotkey = false;
                    let _ = state.render();
                    return LRESULT(0);
                }
                let ctrl = (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                let alt = (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
                let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                if let Some(spec) = vk_to_hotkey_string(vk, ctrl, alt, shift) {
                    state.capturing_hotkey = false;
                    state.snapshot.config.hotkey = spec.clone();
                    state.send_action(UiAction::SetHotkey(spec));
                    let _ = state.render();
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            state.visible = false;
            state.release_backdrop();
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn handle_click(state: &mut PanelState, widget: WidgetId, lx: i32) {
    match widget {
        WidgetId::Minimize => unsafe {
            let _ = ShowWindow(state.hwnd, SW_MINIMIZE);
        },
        WidgetId::HideToTray => {
            state.capturing_hotkey = false;
            state.visible = false;
            state.release_backdrop();
            unsafe {
                let _ = ShowWindow(state.hwnd, SW_HIDE);
            }
        }
        WidgetId::Tab(tab) => {
            if state.active_tab != tab {
                state.active_tab = tab;
                state.capturing_hotkey = false;
                let _ = state.render();
            }
        }
        WidgetId::InstallOcr => state.send_action(UiAction::InstallOcr),
        WidgetId::DownloadModel => state.send_action(UiAction::DownloadModel),
        WidgetId::TranslateNow => {
            state.visible = false;
            state.release_backdrop();
            unsafe {
                let _ = ShowWindow(state.hwnd, SW_HIDE);
            }
            state.send_action(UiAction::TranslateNow);
        }
        WidgetId::HotkeyButton => {
            state.capturing_hotkey = !state.capturing_hotkey;
            let _ = state.render();
        }
        WidgetId::AutoRefreshToggle => {
            let next = !state.snapshot.config.auto_refresh;
            state.snapshot.config.auto_refresh = next;
            state.send_action(UiAction::SetAutoRefresh(next));
            let _ = state.render();
        }
        WidgetId::AlphaSlider | WidgetId::FontSlider => {
            state.dragging_slider = Some(widget);
            unsafe {
                SetCapture(state.hwnd);
            }
            if state.update_slider_at(widget, lx) {
                let _ = state.render();
            }
        }
        WidgetId::OpenGithub => unsafe {
            let url = HSTRING::from(GITHUB_URL);
            ShellExecuteW(
                state.hwnd,
                w!("open"),
                PCWSTR(url.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        },
    }
}

// ---------------------------------------------------------------------------
// 4 Katmanlı Liquid Glass Materyal Motoru (SDF + Specular + Inner Glow + Shadow)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn paint_liquid_glass(
    pixels: &mut [u8],
    alpha_buf: &mut [u8],
    backdrop: Option<&[u8]>,
    cw: usize,
    ch: usize,
    rect: (i32, i32, i32, i32),
    style: GlassStyle,
    dpi_scale: f32,
) {
    let (left, top, width, height) = rect;
    if width <= 0 || height <= 0 {
        return;
    }

    let shadow_margin = if style.drop_shadow {
        (16.0 * dpi_scale).ceil() as i32
    } else {
        1
    };
    let shadow_dy = 4.0 * dpi_scale;
    let shadow_sigma = 6.5 * dpi_scale;

    let x0 = (left - shadow_margin).max(0) as usize;
    let y0 = (top - shadow_margin).max(0) as usize;
    let x1 = (left + width + shadow_margin).min(cw as i32) as usize;
    let y1 = (top + height + shadow_margin).min(ch as i32) as usize;
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let half_w = width as f32 * 0.5;
    let half_h = height as f32 * 0.5;
    let cx = left as f32 + half_w;
    let cy = top as f32 + half_h;
    let r = style.radius.min(half_w).min(half_h);
    let inner_w = half_w - r;
    let inner_h = half_h - r;
    let rim_width = 1.35 * dpi_scale;
    let inner_glow_px = style.inner_glow_px * dpi_scale;

    for y in y0..y1 {
        let fy = y as f32 + 0.5;
        let py = (fy - cy).abs() - inner_h;
        let t_y = ((fy - top as f32) / height as f32).clamp(0.0, 1.0);
        let ny = ((fy - cy) / half_h.max(1.0)).clamp(-1.0, 1.0);
        let row = y * cw;

        for x in x0..x1 {
            let fx = x as f32 + 0.5;
            let px = (fx - cx).abs() - inner_w;
            let qx = px.max(0.0);
            let qy = py.max(0.0);
            let sdf = (qx * qx + qy * qy).sqrt() + px.max(py).min(0.0) - r;

            let idx = row + x;
            let p = idx * 4;

            // Katman 4: Yumuşak Dış Gölge (yalnızca 4 ana adacık çevresinde)
            if sdf >= 0.5 {
                if style.drop_shadow {
                    let spy = (fy - (cy + shadow_dy)).abs() - inner_h;
                    let sqy = spy.max(0.0);
                    let shadow_sdf = (qx * qx + sqy * sqy).sqrt() + px.max(spy).min(0.0) - r;
                    if shadow_sdf >= 0.0 && shadow_sdf < shadow_margin as f32 {
                        let g = (-0.5 * (shadow_sdf / shadow_sigma).powi(2)).exp();
                        let sa = (0.28 * g * 255.0).round() as u8;
                        if sa > alpha_buf[idx] {
                            pixels[p] = 0;
                            pixels[p + 1] = 0;
                            pixels[p + 2] = 0;
                            alpha_buf[idx] = sa;
                        }
                    }
                }
                continue;
            }

            let cov = (0.5 - sdf).clamp(0.0, 1.0);
            let nx = ((fx - cx) / half_w.max(1.0)).clamp(-1.0, 1.0);

            // Katman 1: Gerçek bulanık arka plan + nötr koyu denge + gümüşi sütlü cam
            let (mut cr, mut cg, mut cb) = if style.drop_shadow {
                // Ana adacık: doğrudan bulanıklaştırılmış gerçek masaüstü üzerine kur
                if let Some(bg) = backdrop {
                    (bg[p + 2] as f32, bg[p + 1] as f32, bg[p] as f32)
                } else {
                    (46.0, 50.0, 58.0)
                }
            } else {
                // İç kart/buton/slider: alttaki ana cam pikselinin üzerine bindir
                (pixels[p + 2] as f32, pixels[p + 1] as f32, pixels[p] as f32)
            };

            // Hafif nötr koyu alt ton (okunabilirlik için; lacivert değil, nötr füme)
            let sa = style.smoke_alpha;
            cr = cr * (1.0 - sa) + 26.0 * sa;
            cg = cg * (1.0 - sa) + 29.0 * sa;
            cb = cb * (1.0 - sa) + 35.0 * sa;

            // Sütlü/gümüşi cam dolgusu (üstten alta yumuşak ışık geçişi)
            let milk = style.milk_top + (style.milk_bot - style.milk_top) * t_y;
            cr = cr * (1.0 - milk) + 255.0 * milk;
            cg = cg * (1.0 - milk) + 255.0 * milk;
            cb = cb * (1.0 - milk) + 255.0 * milk;

            // İsteğe bağlı çok hafif renk tonu (ör. `×` hover)
            if style.tint_alpha > 0.0 {
                let ta = style.tint_alpha;
                cr = cr * (1.0 - ta) + style.tint_rgb.0 * ta;
                cg = cg * (1.0 - ta) + style.tint_rgb.1 * ta;
                cb = cb * (1.0 - ta) + style.tint_rgb.2 * ta;
            }

            // Katman 3: İç Derinlik (Inner Glow / Bevel, kenardan merkeze 2-4 px)
            if inner_glow_px > 0.0 && sdf > -inner_glow_px {
                let edge_t = (1.0 - (-sdf / inner_glow_px)).clamp(0.0, 1.0);
                // Sol-üst iç kenarda daha parlak, sağ-altta daha yumuşak iç ışık
                let dir = (0.65 - 0.35 * ((nx + ny) * 0.5)).clamp(0.25, 1.0);
                let ig = edge_t * edge_t * style.inner_glow_alpha * dir;
                cr = cr * (1.0 - ig) + 255.0 * ig;
                cg = cg * (1.0 - ig) + 255.0 * ig;
                cb = cb * (1.0 - ig) + 255.0 * ig;
            }

            // Katman 2: Specular Kenar Parlaması (sol-üst ve sağ-alt köşelerde 0.75 beyaz, ortada 0.12)
            if sdf > -rim_width {
                let rim_cov = (1.0 - (-sdf / rim_width).max(0.0)).clamp(0.0, 1.0);
                let diag = (nx + ny) * 0.5; // -1 (sol-üst), 0 (orta), +1 (sağ-alt)
                let corner_spec = (0.12 + 0.65 * diag * diag) * style.specular_strength;
                let spec = (corner_spec * rim_cov).clamp(0.0, 0.88);
                cr = cr * (1.0 - spec) + 255.0 * spec;
                cg = cg * (1.0 - spec) + 255.0 * spec;
                cb = cb * (1.0 - spec) + 255.0 * spec;
            }

            let out_r = cr.clamp(0.0, 255.0) as u8;
            let out_g = cg.clamp(0.0, 255.0) as u8;
            let out_b = cb.clamp(0.0, 255.0) as u8;

            if style.drop_shadow {
                // Gerçek bulanık arka plan varsa tam opak cam kesiti (altındaki gerçek masaüstü zaten camın içinde!),
                // yoksa yarı saydam nötr cam (0.76) ile arka plan görünür.
                let base_a = if backdrop.is_some() { 250.0 } else { 200.0 };
                let final_a = (cov * base_a).round() as u8;
                pixels[p] = out_b;
                pixels[p + 1] = out_g;
                pixels[p + 2] = out_r;
                pixels[p + 3] = 0;
                alpha_buf[idx] = alpha_buf[idx].max(final_a);
            } else {
                // İç öğe: yumuşatılmış kenarla alttaki camın üzerine harmanla
                pixels[p] = blend_u8(pixels[p], out_b, cov);
                pixels[p + 1] = blend_u8(pixels[p + 1], out_g, cov);
                pixels[p + 2] = blend_u8(pixels[p + 2], out_r, cov);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_circle_blend(
    pixels: &mut [u8],
    alpha_buf: &mut [u8],
    cw: usize,
    ch: usize,
    cx: f32,
    cy: f32,
    radius: f32,
    color: (u8, u8, u8),
    opacity: f32,
) {
    let x0 = (cx - radius - 1.0).floor().max(0.0) as usize;
    let y0 = (cy - radius - 1.0).floor().max(0.0) as usize;
    let x1 = ((cx + radius + 1.0).ceil() as usize).min(cw);
    let y1 = ((cy + radius + 1.0).ceil() as usize).min(ch);

    for y in y0..y1 {
        let dy = y as f32 + 0.5 - cy;
        let row = y * cw;
        for x in x0..x1 {
            let dx = x as f32 + 0.5 - cx;
            let d = (dx * dx + dy * dy).sqrt() - radius;
            if d >= 0.5 {
                continue;
            }
            let cov = (0.5 - d).clamp(0.0, 1.0) * opacity;
            let idx = row + x;
            let p = idx * 4;
            pixels[p] = blend_u8(pixels[p], color.2, cov);
            pixels[p + 1] = blend_u8(pixels[p + 1], color.1, cov);
            pixels[p + 2] = blend_u8(pixels[p + 2], color.0, cov);
            alpha_buf[idx] = alpha_buf[idx].max((cov * 255.0).round() as u8);
        }
    }
}

/// Minimal saf beyaz 3 katmanlı vektörel Katman amblemi.
fn paint_katman_emblem(
    pixels: &mut [u8],
    alpha_buf: &mut [u8],
    cw: usize,
    ch: usize,
    x: i32,
    y: i32,
    size: i32,
) {
    let bar_h = ((size as f32) * 0.14).max(2.0);
    let bars = [
        (0.18, 0.08, 0.92, 0.95f32),
        (0.46, 0.20, 0.80, 0.78f32),
        (0.74, 0.32, 0.68, 0.62f32),
    ];
    for (fy, fx0, fx1, op) in bars {
        let y_mid = y as f32 + size as f32 * fy;
        let bx0 = x as f32 + size as f32 * fx0;
        let bx1 = x as f32 + size as f32 * fx1;
        paint_capsule_stroke(pixels, alpha_buf, cw, ch, bx0, y_mid, bx1, y_mid, bar_h * 0.5, op);
    }
}

/// İnce, zarif saf beyaz `−` çizgi ikonu.
#[allow(clippy::too_many_arguments)]
fn paint_minus_icon(
    pixels: &mut [u8],
    alpha_buf: &mut [u8],
    cw: usize,
    ch: usize,
    cx: f32,
    cy: f32,
    half_len: f32,
    half_thick: f32,
) {
    paint_capsule_stroke(
        pixels,
        alpha_buf,
        cw,
        ch,
        cx - half_len,
        cy,
        cx + half_len,
        cy,
        half_thick * 0.5,
        0.92,
    );
}

/// İnce, zarif saf beyaz `×` çizgi ikonu.
#[allow(clippy::too_many_arguments)]
fn paint_close_icon(
    pixels: &mut [u8],
    alpha_buf: &mut [u8],
    cw: usize,
    ch: usize,
    cx: f32,
    cy: f32,
    half_len: f32,
    half_thick: f32,
) {
    paint_capsule_stroke(
        pixels,
        alpha_buf,
        cw,
        ch,
        cx - half_len,
        cy - half_len,
        cx + half_len,
        cy + half_len,
        half_thick * 0.5,
        0.92,
    );
    paint_capsule_stroke(
        pixels,
        alpha_buf,
        cw,
        ch,
        cx + half_len,
        cy - half_len,
        cx - half_len,
        cy + half_len,
        half_thick * 0.5,
        0.92,
    );
}

/// Kenar yumuşatmalı saf beyaz vektörel çizgi parçası (SDF segment).
#[allow(clippy::too_many_arguments)]
fn paint_capsule_stroke(
    pixels: &mut [u8],
    alpha_buf: &mut [u8],
    cw: usize,
    ch: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
    opacity: f32,
) {
    let min_x = (x0.min(x1) - radius - 1.5).floor().max(0.0) as usize;
    let min_y = (y0.min(y1) - radius - 1.5).floor().max(0.0) as usize;
    let max_x = ((x0.max(x1) + radius + 1.5).ceil() as usize).min(cw);
    let max_y = ((y0.max(y1) + radius + 1.5).ceil() as usize).min(ch);

    let vx = x1 - x0;
    let vy = y1 - y0;
    let len_sq = (vx * vx + vy * vy).max(1e-5);

    for y in min_y..max_y {
        let py = y as f32 + 0.5;
        let row = y * cw;
        for x in min_x..max_x {
            let px = x as f32 + 0.5;
            let t = (((px - x0) * vx + (py - y0) * vy) / len_sq).clamp(0.0, 1.0);
            let dx = px - (x0 + vx * t);
            let dy = py - (y0 + vy * t);
            let d = (dx * dx + dy * dy).sqrt() - radius;
            if d >= 0.5 {
                continue;
            }
            let cov = (0.5 - d).clamp(0.0, 1.0) * opacity;
            let idx = row + x;
            let p = idx * 4;
            pixels[p] = blend_u8(pixels[p], 255, cov);
            pixels[p + 1] = blend_u8(pixels[p + 1], 255, cov);
            pixels[p + 2] = blend_u8(pixels[p + 2], 255, cov);
            alpha_buf[idx] = alpha_buf[idx].max((cov * 255.0).round() as u8);
        }
    }
}

/// 4× küçültme + 3 geçişli ayrılabilir kutu bulanıklaştırma (~Gaussian) +
/// doğrusal büyütme: 650×520 pencere arkasını < 2 ms'de ipeksi buzlu cama çevirir.
fn fast_gaussian_blur_bgra(src: &[u8], w: usize, h: usize) -> Vec<u8> {
    let dw = (w / 4).max(1);
    let dh = (h / 4).max(1);
    let mut small = vec![0u8; dw * dh * 4];

    for dy in 0..dh {
        let sy = (dy * 4 + 2).min(h - 1);
        for dx in 0..dw {
            let sx = (dx * 4 + 2).min(w - 1);
            let si = (sy * w + sx) * 4;
            let di = (dy * dw + dx) * 4;
            small[di..di + 3].copy_from_slice(&src[si..si + 3]);
            small[di + 3] = 255;
        }
    }

    let mut temp = vec![0u8; dw * dh * 4];
    let radius = 4usize; // 4× küçük ölçekte 3 geçiş => ~20 px gerçek Gaussian yumuşaklık
    for _ in 0..3 {
        box_blur_h(&small, &mut temp, dw, dh, radius);
        box_blur_v(&temp, &mut small, dw, dh, radius);
    }

    // Bilinear büyütme ile tam pencere boyutuna çıkar
    let mut out = vec![255u8; w * h * 4];
    let x_ratio = ((dw.saturating_sub(1)) << 16) / w.max(1);
    let y_ratio = ((dh.saturating_sub(1)) << 16) / h.max(1);

    for y in 0..h {
        let sy_fp = y * y_ratio;
        let sy0 = sy_fp >> 16;
        let sy1 = (sy0 + 1).min(dh - 1);
        let wy1 = (sy_fp & 0xFFFF) >> 8;
        let wy0 = 256 - wy1;
        let r0 = sy0 * dw * 4;
        let r1 = sy1 * dw * 4;
        let dst_row = y * w * 4;

        for x in 0..w {
            let sx_fp = x * x_ratio;
            let sx0 = sx_fp >> 16;
            let sx1 = (sx0 + 1).min(dw - 1);
            let wx1 = (sx_fp & 0xFFFF) >> 8;
            let wx0 = 256 - wx1;

            let i00 = r0 + sx0 * 4;
            let i01 = r0 + sx1 * 4;
            let i10 = r1 + sx0 * 4;
            let i11 = r1 + sx1 * 4;
            let o = dst_row + x * 4;

            for c in 0..3 {
                let top = small[i00 + c] as usize * wx0 + small[i01 + c] as usize * wx1;
                let bot = small[i10 + c] as usize * wx0 + small[i11 + c] as usize * wx1;
                out[o + c] = ((top * wy0 + bot * wy1) >> 16) as u8;
            }
        }
    }
    out
}

fn box_blur_h(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let span = (2 * r + 1) as u32;
    for y in 0..h {
        let row = y * w * 4;
        for x in 0..w {
            let (mut b, mut g, mut cr) = (0u32, 0u32, 0u32);
            for d in -(r as isize)..=(r as isize) {
                let sx = (x as isize + d).clamp(0, w as isize - 1) as usize;
                let i = row + sx * 4;
                b += src[i] as u32;
                g += src[i + 1] as u32;
                cr += src[i + 2] as u32;
            }
            let o = row + x * 4;
            dst[o] = (b / span) as u8;
            dst[o + 1] = (g / span) as u8;
            dst[o + 2] = (cr / span) as u8;
        }
    }
}

fn box_blur_v(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let span = (2 * r + 1) as u32;
    for y in 0..h {
        for x in 0..w {
            let (mut b, mut g, mut cr) = (0u32, 0u32, 0u32);
            for d in -(r as isize)..=(r as isize) {
                let sy = (y as isize + d).clamp(0, h as isize - 1) as usize;
                let i = (sy * w + x) * 4;
                b += src[i] as u32;
                g += src[i + 1] as u32;
                cr += src[i + 2] as u32;
            }
            let o = (y * w + x) * 4;
            dst[o] = (b / span) as u8;
            dst[o + 1] = (g / span) as u8;
            dst[o + 2] = (cr / span) as u8;
        }
    }
}

fn finalize_premultiplied_glass(pixels: &mut [u8], alpha_buf: &[u8]) {
    for (px, &a) in pixels.chunks_exact_mut(4).zip(alpha_buf.iter()) {
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            px[3] = 0;
            continue;
        }
        let au = a as u32;
        px[0] = ((px[0] as u32 * au + 127) / 255) as u8;
        px[1] = ((px[1] as u32 * au + 127) / 255) as u8;
        px[2] = ((px[2] as u32 * au + 127) / 255) as u8;
        px[3] = a;
    }
}

fn blend_u8(bg: u8, fg: u8, t: f32) -> u8 {
    (bg as f32 + (fg as f32 - bg as f32) * t)
        .round()
        .clamp(0.0, 255.0) as u8
}

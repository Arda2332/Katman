//! UI/UX Pro Max — OLED Mat Karbon & Bento Grid Kontrol Paneli
//! (Saf Rust + Win32, sıfır bulanıklık, sıfır cam efekti, sıfır neon parlama).
//!
//! Uygulanan `ui_ux_pro_max` tasarım sistemi ve erişilebilirlik ilkeleri:
//! - **OLED Koyu Yüzey Hiyerarşisi (WCAG AA/AAA):** Derin Mat Karbon (`#121316`)
//!   ana adacıklar, yükseltilmiş Koyu Grafit (`#1A1B20`) Bento kartları, ince
//!   üst kenar ışık çizgisi (`#2A2C34`) ve gömülü telemetri yuvaları (`#0E0F12`).
//! - **Bento Box Modüler Yerleşim:** Metin yığınları yerine taranabilir 2 sütunlu
//!   durum karoları, 3 maddelik özet rozetleri ve donanım tuşu (keycap) kısayol
//!   göstergeleri.
//! - **Tam Klavye Erişilebilirliği & Odak Halkası:** `Tab` / `Shift+Tab` ile
//!   tüm etkileşimli kontroller arasında gezinme, `←`/`→` ile sekme ve kaydırıcı
//!   ayarı, `Enter`/`Space` ile tetikleme ve görünür `2 px` Sinyal Turuncusu
//!   (`#FF5500`) odak çerçevesi.
//! - **Dokunsal (Tactile) Durum Geri Bildirimi:** Hover, basılı (`pressed`) ve
//!   odak (`focused`) durumları; sıfır emoji (yalnızca vektörel çizim ikonları).
//! - **4 Parçalı Yüzen Adacık & Sıfır Boşta Yük:** Aralarında net `8 px` şeffaf
//!   boşluk bulunan 4 bağımsız modül; gizlendiğinde çizim durur (~%0 CPU).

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
    VK_CONTROL, VK_ESCAPE, VK_LEFT, VK_MENU, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, GetWindowLongPtrW,
    LoadCursorW, LoadIconW, LoadImageW, PostMessageW, RegisterClassW, SendMessageW, SetCursor,
    SetForegroundWindow, SetWindowLongPtrW, ShowWindow, UpdateLayeredWindow, GWLP_USERDATA, HICON,
    HMENU, HTCAPTION, HTCLIENT, HTTRANSPARENT, ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND,
    IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED, SM_CXICON, SM_CXSCREEN, SM_CXSMICON, SM_CYICON,
    SM_CYSCREEN, SM_CYSMICON, SW_HIDE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, ULW_ALPHA,
    WM_CAPTURECHANGED, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_NCHITTEST, WM_SETCURSOR, WM_SETICON, WM_SYSKEYDOWN, WNDCLASSW, WS_EX_LAYERED,
    WS_MINIMIZEBOX, WS_POPUP,
};

use crate::config::{
    vk_to_hotkey_string, Config, MAX_FONT_PX_LIMIT, MAX_OVERLAY_ALPHA, MIN_FONT_PX_LIMIT,
    MIN_OVERLAY_ALPHA,
};
use crate::gdi::{
    decode_embedded_icon_bgra, rgb, DibSection, GdiObject, MemoryDc, ScreenDc, SelectGuard,
};
use crate::overlay::WM_KATMAN_UI_ACTION;

const PANEL_CLASS: PCWSTR = w!("KatmanProMaxPanel");
/// `build.rs` içinde `winresource::set_icon_with_id(..., "1")` ile gömülen uygulama ikonu.
const APP_ICON_RES_ID: PCWSTR = PCWSTR(1 as *const u16);
const WM_MOUSELEAVE: u32 = 0x02A3;
const GITHUB_URL: &str = "https://github.com/Arda2332/Katman";

// Mantıksal (96 DPI) ölçüler — 4 parçalı yüzen modül geometrisi
const SHADOW_PAD: i32 = 10;
const CONTENT_W: i32 = 628;
const CONTENT_H: i32 = 492;
const LOGICAL_W: i32 = CONTENT_W + SHADOW_PAD * 2;
const LOGICAL_H: i32 = CONTENT_H + SHADOW_PAD * 2;

const GAP: i32 = 8;
const TOP_H: i32 = 44;
const BTN_BOX: i32 = 44;
const TITLE_W: i32 = CONTENT_W - BTN_BOX * 2 - GAP * 2; // 524

// Keskin endüstriyel köşe yarıçapları
const ISLAND_R: f32 = 8.0;
const INNER_R: f32 = 6.0;
const MAIN_PAD: i32 = 16;
const TAB_BAR_H: i32 = 44;

// UI/UX Pro Max OLED Dark + Mat Karbon & Sinyal Turuncusu Paleti (WCAG AA/AAA)
const BG_CARBON: (u8, u8, u8) = (0x12, 0x13, 0x16); // #121316 (%100 opak ana adacık)
const BG_WELL: (u8, u8, u8) = (0x0D, 0x0E, 0x11); // #0D0E11 (gömülü telemetri / keycap yuvası)
const BG_GRAPHITE: (u8, u8, u8) = (0x1A, 0x1B, 0x20); // #1A1B20 (Bento kart yüzeyi)
const BG_BTN_SEC: (u8, u8, u8) = (0x23, 0x25, 0x2C); // #23252C (ikincil buton)
const BG_BTN_SEC_HOVER: (u8, u8, u8) = (0x2C, 0x2F, 0x38);
const BG_BTN_SEC_PRESS: (u8, u8, u8) = (0x1B, 0x1D, 0x22);
const BG_TAB_ACTIVE: (u8, u8, u8) = (0x18, 0x19, 0x1E);
const BG_TAB_HOVER: (u8, u8, u8) = (0x17, 0x18, 0x1D);
const BG_CAPTURE: (u8, u8, u8) = (0x26, 0x17, 0x11);

const BORDER_DEFAULT: (u8, u8, u8) = (0x27, 0x29, 0x31); // #272931
const BORDER_TOP_LIP: (u8, u8, u8) = (0x34, 0x37, 0x42); // Üst kenar ince fiziksel ışık yakalama
const BORDER_HOVER: (u8, u8, u8) = (0x48, 0x4C, 0x58); // #484C58
const BORDER_BTN_SEC: (u8, u8, u8) = (0x36, 0x39, 0x44);
const DIVIDER_SUBTLE: (u8, u8, u8) = (0x20, 0x22, 0x28);
const TRACK_RAIL: (u8, u8, u8) = (0x2B, 0x2E, 0x37);

const SIGNAL_ORANGE: (u8, u8, u8) = (0xFF, 0x55, 0x00); // #FF5500 (Ana vurgu & odak halkası)
const SIGNAL_ORANGE_HOVER: (u8, u8, u8) = (0xFF, 0x6A, 0x1E);
const SIGNAL_ORANGE_PRESS: (u8, u8, u8) = (0xD9, 0x47, 0x00);

const TEXT_PRIMARY: (u8, u8, u8) = (0xF8, 0xFA, 0xFC); // #F8FAFC (WCAG AAA 17:1+)
const TEXT_SECONDARY: (u8, u8, u8) = (0x9C, 0xA3, 0xAF); // #9CA3AF (WCAG AA 6.5:1+)
const TEXT_MUTED: (u8, u8, u8) = (0x71, 0x77, 0x84);
const TEXT_ON_ORANGE: (u8, u8, u8) = (0x0F, 0x10, 0x13); // #0F1013 (6.6:1 kontrast)
const ICON_REST: (u8, u8, u8) = (0xB0, 0xB5, 0xC0);

const LED_READY: (u8, u8, u8) = (0x22, 0xC5, 0x5E); // #22C55E (Hazır / Yüklü)
const LED_MISSING: (u8, u8, u8) = (0xFF, 0x55, 0x00); // #FF5500 (Eksik)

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

/// Pencere mesaj yordamının eriştiği durum (yalnızca ana UI iş parçacığında yaşar).
struct PanelState {
    hwnd: HWND,
    notify_hwnd: isize,
    action_tx: Sender<UiAction>,
    dpi_scale: f32,
    /// WIC yüksek kaliteli kübik ölçekleme ile önceden çözülmüş gömülü logo tamponları (BGRA).
    logo_title: Option<(u32, Vec<u8>)>,
    logo_about: Option<(u32, Vec<u8>)>,
    active_tab: Tab,
    snapshot: PanelSnapshot,
    hovered: Option<WidgetId>,
    pressed: Option<WidgetId>,
    focused: Option<WidgetId>,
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

    fn in_drag_block(&self, lx: i32, ly: i32) -> bool {
        LogicalRect::content(0, 0, TITLE_W, TOP_H).contains(lx, ly)
    }

    fn in_any_island(&self, lx: i32, ly: i32) -> bool {
        LogicalRect::content(0, 0, TITLE_W, TOP_H).contains(lx, ly)
            || LogicalRect::content(TITLE_W + GAP, 0, BTN_BOX, BTN_BOX).contains(lx, ly)
            || LogicalRect::content(TITLE_W + GAP + BTN_BOX + GAP, 0, BTN_BOX, BTN_BOX)
                .contains(lx, ly)
            || LogicalRect::content(0, TOP_H + GAP, CONTENT_W, CONTENT_H - TOP_H - GAP)
                .contains(lx, ly)
    }

    /// Görsel sıraya uygun klavye `Tab` odak listesi.
    fn focusable_widgets(&self) -> Vec<WidgetId> {
        let mut list = vec![
            WidgetId::Tab(Tab::Status),
            WidgetId::Tab(Tab::HowItWorks),
            WidgetId::Tab(Tab::Settings),
            WidgetId::Tab(Tab::About),
        ];
        match self.active_tab {
            Tab::Status => {
                if !self.snapshot.ocr_ready {
                    list.push(WidgetId::InstallOcr);
                }
                if !self.snapshot.model_ready {
                    list.push(WidgetId::DownloadModel);
                }
                list.push(WidgetId::TranslateNow);
            }
            Tab::HowItWorks => {}
            Tab::Settings => {
                list.push(WidgetId::HotkeyButton);
                list.push(WidgetId::AutoRefreshToggle);
                list.push(WidgetId::AlphaSlider);
                list.push(WidgetId::FontSlider);
            }
            Tab::About => {
                list.push(WidgetId::OpenGithub);
            }
        }
        list.push(WidgetId::Minimize);
        list.push(WidgetId::HideToTray);
        list
    }

    fn cycle_focus(&mut self, backwards: bool) {
        let items = self.focusable_widgets();
        if items.is_empty() {
            return;
        }
        let next = match self.focused.and_then(|f| items.iter().position(|&w| w == f)) {
            Some(idx) if backwards => items[(idx + items.len() - 1) % items.len()],
            Some(idx) => items[(idx + 1) % items.len()],
            None if backwards => *items.last().unwrap(),
            None => items[0],
        };
        self.focused = Some(next);
    }

    fn nudge_slider(&mut self, slider: WidgetId, delta: i32) -> bool {
        match slider {
            WidgetId::AlphaSlider => {
                let next = (self.snapshot.config.overlay_alpha as i32 + delta * 10)
                    .clamp(MIN_OVERLAY_ALPHA as i32, MAX_OVERLAY_ALPHA as i32)
                    as u8;
                if next != self.snapshot.config.overlay_alpha {
                    self.snapshot.config.overlay_alpha = next;
                    self.send_action(UiAction::SetOverlayAlpha(next));
                    return true;
                }
            }
            WidgetId::FontSlider => {
                let next = (self.snapshot.config.min_font_px as i32 + delta)
                    .clamp(MIN_FONT_PX_LIMIT as i32, MAX_FONT_PX_LIMIT as i32)
                    as u8;
                if next != self.snapshot.config.min_font_px {
                    self.snapshot.config.min_font_px = next;
                    self.send_action(UiAction::SetMinFontPx(next));
                    return true;
                }
            }
            _ => {}
        }
        false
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
        dib.pixels_mut().fill(0); // 4 adacık arasındaki 8 px boşluklar %100 şeffaf

        let _selected = SelectGuard::new(memory.raw(), dib.as_gdi_object());
        let mut alpha_buf = vec![0u8; wu * hu];
        self.hit_regions.clear();

        // 1) 4 Bağımsız Yüzen Mat Karbon Modül (aralarında net 8 px boşluk)
        let r_title = LogicalRect::content(0, 0, TITLE_W, TOP_H);
        let r_min = LogicalRect::content(TITLE_W + GAP, 0, BTN_BOX, BTN_BOX);
        let r_close = LogicalRect::content(TITLE_W + GAP + BTN_BOX + GAP, 0, BTN_BOX, BTN_BOX);
        let r_main = LogicalRect::content(0, TOP_H + GAP, CONTENT_W, CONTENT_H - TOP_H - GAP);

        self.hit_regions.push(HitRegion {
            id: WidgetId::Minimize,
            rect: r_min,
        });
        self.hit_regions.push(HitRegion {
            id: WidgetId::HideToTray,
            rect: r_close,
        });

        // Sol üst başlık/sürükleme bloğu
        paint_matte_island(
            dib.pixels_mut(),
            &mut alpha_buf,
            wu,
            hu,
            self.scale_rect(r_title),
            ISLAND_R * s,
            BG_CARBON,
            BORDER_DEFAULT,
            Some(BORDER_TOP_LIP),
            s,
        );

        // Üst sağ `−` donanım tuşu
        let min_hover = self.hovered == Some(WidgetId::Minimize);
        let min_press = self.pressed == Some(WidgetId::Minimize);
        let min_focus = self.focused == Some(WidgetId::Minimize);
        paint_matte_island(
            dib.pixels_mut(),
            &mut alpha_buf,
            wu,
            hu,
            self.scale_rect(r_min),
            ISLAND_R * s,
            if min_press {
                BG_WELL
            } else if min_hover {
                BG_GRAPHITE
            } else {
                BG_CARBON
            },
            if min_focus {
                SIGNAL_ORANGE
            } else if min_hover {
                BORDER_HOVER
            } else {
                BORDER_DEFAULT
            },
            if min_press { None } else { Some(BORDER_TOP_LIP) },
            s,
        );

        // Üst sağ `×` tepsiye gizleme donanım tuşu
        let close_hover = self.hovered == Some(WidgetId::HideToTray);
        let close_press = self.pressed == Some(WidgetId::HideToTray);
        let close_focus = self.focused == Some(WidgetId::HideToTray);
        paint_matte_island(
            dib.pixels_mut(),
            &mut alpha_buf,
            wu,
            hu,
            self.scale_rect(r_close),
            ISLAND_R * s,
            if close_press {
                BG_WELL
            } else if close_hover {
                BG_GRAPHITE
            } else {
                BG_CARBON
            },
            if close_focus {
                SIGNAL_ORANGE
            } else if close_hover {
                BORDER_HOVER
            } else {
                BORDER_DEFAULT
            },
            if close_press { None } else { Some(BORDER_TOP_LIP) },
            s,
        );

        // Alt ana gövde bloğu
        paint_matte_island(
            dib.pixels_mut(),
            &mut alpha_buf,
            wu,
            hu,
            self.scale_rect(r_main),
            ISLAND_R * s,
            BG_CARBON,
            BORDER_DEFAULT,
            Some(BORDER_TOP_LIP),
            s,
        );

        // Gömülü ana Katman logosu (WIC yüksek kaliteli kübik ölçekleme)
        if let Some((logo_px, ref logo_bgra)) = self.logo_title {
            let lx = self.px(r_title.x + 12);
            let ly = self.px(r_title.y) + (self.px(TOP_H) - logo_px as i32) / 2;
            paint_bgra_bitmap(
                dib.pixels_mut(),
                &mut alpha_buf,
                wu,
                hu,
                lx,
                ly,
                logo_px as usize,
                logo_bgra,
            );
        }

        // Sağ başlık alanında gömülü telemetri yuvası + donanım LED noktası
        let all_ready = self.snapshot.ocr_ready && self.snapshot.model_ready;
        let led_color = if all_ready { LED_READY } else { LED_MISSING };
        let bay_w = if all_ready { 74 } else { 114 };
        let bay = LogicalRect::raw(
            r_title.x + TITLE_W - bay_w - 10,
            r_title.y + 10,
            bay_w,
            TOP_H - 20,
        );
        paint_matte_box(
            dib.pixels_mut(),
            wu,
            hu,
            self.scale_rect(bay),
            4.0 * s,
            BG_WELL,
            Some(DIVIDER_SUBTLE),
            None,
            s,
        );
        paint_circle_solid(
            dib.pixels_mut(),
            &mut alpha_buf,
            wu,
            hu,
            (bay.x + 11) as f32 * s,
            (bay.y as f32 + bay.h as f32 * 0.5) * s,
            3.3 * s,
            led_color,
        );

        // Keskin vektörel `−` ve `×` ikonları
        let min_dy = if min_press { 0.8 } else { 0.0 };
        paint_minus_icon(
            dib.pixels_mut(),
            &mut alpha_buf,
            wu,
            hu,
            (r_min.x as f32 + BTN_BOX as f32 * 0.5) * s,
            (r_min.y as f32 + BTN_BOX as f32 * 0.5 + min_dy) * s,
            6.0 * s,
            1.4 * s,
            if min_hover || min_focus {
                TEXT_PRIMARY
            } else {
                ICON_REST
            },
        );
        let close_dy = if close_press { 0.8 } else { 0.0 };
        paint_close_icon(
            dib.pixels_mut(),
            &mut alpha_buf,
            wu,
            hu,
            (r_close.x as f32 + BTN_BOX as f32 * 0.5) * s,
            (r_close.y as f32 + BTN_BOX as f32 * 0.5 + close_dy) * s,
            5.0 * s,
            1.4 * s,
            if close_hover || close_focus {
                SIGNAL_ORANGE
            } else {
                ICON_REST
            },
        );

        // 2) Bölünmüş Sekme Şeridi (aktif sekme vurgusu + 2 px Sinyal Turuncusu çizgi + klavye odağı)
        let tab_count = Tab::ALL.len() as i32;
        let tab_inner_x = r_main.x + 1;
        let tab_inner_w = r_main.w - 2;
        let tab_y = r_main.y + 1;
        let tab_h = TAB_BAR_H - 1;
        let tab_w = tab_inner_w / tab_count;
        let mut tab_rects = Vec::with_capacity(Tab::ALL.len());

        // Alt ayırıcı çizgi (1 px)
        paint_solid_rect(
            dib.pixels_mut(),
            wu,
            hu,
            self.scale_rect(LogicalRect::raw(
                r_main.x + 1,
                r_main.y + TAB_BAR_H,
                r_main.w - 2,
                1,
            )),
            BORDER_DEFAULT,
        );

        for (idx, &tab) in Tab::ALL.iter().enumerate() {
            let rx = tab_inner_x + idx as i32 * tab_w;
            let rw = if idx == Tab::ALL.len() - 1 {
                (tab_inner_x + tab_inner_w) - rx
            } else {
                tab_w
            };
            let tr = LogicalRect::raw(rx, tab_y, rw, tab_h);
            self.hit_regions.push(HitRegion {
                id: WidgetId::Tab(tab),
                rect: tr,
            });
            tab_rects.push((tab, tr));

            if idx > 0 {
                paint_solid_rect(
                    dib.pixels_mut(),
                    wu,
                    hu,
                    self.scale_rect(LogicalRect::raw(rx, tab_y + 10, 1, tab_h - 20)),
                    DIVIDER_SUBTLE,
                );
            }

            let is_active = tab == self.active_tab;
            let is_hover = self.hovered == Some(WidgetId::Tab(tab));
            let is_focus = self.focused == Some(WidgetId::Tab(tab));

            if is_active {
                let fill_r = LogicalRect::raw(rx + 4, tab_y + 4, rw - 8, tab_h - 6);
                paint_matte_box(
                    dib.pixels_mut(),
                    wu,
                    hu,
                    self.scale_rect(fill_r),
                    4.0 * s,
                    BG_TAB_ACTIVE,
                    if is_focus { Some(SIGNAL_ORANGE) } else { None },
                    None,
                    s,
                );
                paint_solid_rect(
                    dib.pixels_mut(),
                    wu,
                    hu,
                    self.scale_rect(LogicalRect::raw(
                        rx + 14,
                        r_main.y + TAB_BAR_H - 1,
                        rw - 28,
                        2,
                    )),
                    SIGNAL_ORANGE,
                );
            } else if is_hover || is_focus {
                let hr = LogicalRect::raw(rx + 5, tab_y + 6, rw - 10, tab_h - 12);
                paint_matte_box(
                    dib.pixels_mut(),
                    wu,
                    hu,
                    self.scale_rect(hr),
                    4.0 * s,
                    BG_TAB_HOVER,
                    if is_focus { Some(SIGNAL_ORANGE) } else { None },
                    None,
                    s,
                );
            }
        }

        // 3) Aktif Sekme Geometrisi (Bento Box & Dokunsal Kontroller)
        let content_top = TOP_H + GAP + TAB_BAR_H + 16;
        match self.active_tab {
            Tab::Status => self.paint_status_shapes(&mut dib, &mut alpha_buf, wu, hu, content_top),
            Tab::HowItWorks => self.paint_how_shapes(&mut dib, wu, hu, content_top),
            Tab::Settings => self.paint_settings_shapes(&mut dib, wu, hu, content_top),
            Tab::About => self.paint_about_shapes(&mut dib, &mut alpha_buf, wu, hu, content_top),
        }

        // 4) ClearType Tipografi Katmanı (Segoe UI + teknik değerler için Consolas Monospace)
        unsafe {
            SetBkMode(memory.raw(), TRANSPARENT);
        }
        let f_title = GdiObject::ui_font_bold(self.px(15))?;
        let f_semi = GdiObject::ui_font(self.px(14))?;
        let f_body = GdiObject::ui_font_regular(self.px(13))?;
        let f_small = GdiObject::ui_font_regular(self.px(12))?;
        let f_mono = GdiObject::mono_font(self.px(12))?;
        let f_mono_bold = GdiObject::mono_font_bold(self.px(12))?;
        let f_mono_sm = GdiObject::mono_font_bold(self.px(11))?;

        // Sol üst başlık metinleri
        self.draw_text(
            memory.raw(),
            &f_title,
            LogicalRect::content(46, 0, 82, TOP_H),
            "KATMAN",
            TEXT_PRIMARY,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            memory.raw(),
            &f_mono,
            LogicalRect::content(122, 1, 64, TOP_H),
            concat!("v", env!("CARGO_PKG_VERSION")),
            TEXT_MUTED,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            memory.raw(),
            &f_mono_sm,
            LogicalRect::raw(bay.x + 20, bay.y, bay.w - 24, bay.h),
            if all_ready { "HAZIR" } else { "EKSİK PAKET" },
            if all_ready {
                TEXT_PRIMARY
            } else {
                SIGNAL_ORANGE
            },
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );

        // Sekme başlıkları
        for (tab, tr) in tab_rects {
            let color = if tab == self.active_tab
                || self.hovered == Some(WidgetId::Tab(tab))
                || self.focused == Some(WidgetId::Tab(tab))
            {
                TEXT_PRIMARY
            } else {
                TEXT_SECONDARY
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
            Tab::Status => self.draw_status_text(
                memory.raw(),
                &f_title,
                &f_semi,
                &f_body,
                &f_mono_bold,
                &f_mono_sm,
                content_top,
            ),
            Tab::HowItWorks => self.draw_how_text(
                memory.raw(),
                &f_semi,
                &f_body,
                &f_mono_sm,
                content_top,
            ),
            Tab::Settings => self.draw_settings_text(
                memory.raw(),
                &f_semi,
                &f_small,
                &f_mono_bold,
                &f_mono_sm,
                content_top,
            ),
            Tab::About => self.draw_about_text(
                memory.raw(),
                &f_title,
                &f_semi,
                &f_body,
                &f_mono,
                &f_mono_sm,
                content_top,
            ),
        }

        unsafe {
            let _ = GdiFlush();
        }
        finalize_premultiplied(dib.pixels_mut(), &alpha_buf);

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
        .context("Kontrol paneli yüzeyi güncellenemedi")
    }

    /// Durum & Kurulum: 2 sütunlu Bento modül karoları + alt tam genişlikli hızlı eylem şeridi.
    fn paint_status_shapes(
        &mut self,
        dib: &mut DibSection,
        alpha: &mut [u8],
        w: usize,
        h: usize,
        top: i32,
    ) {
        let s = self.dpi_scale;
        let inner_w = CONTENT_W - MAIN_PAD * 2;
        let tile_gap = 12;
        let tile_w = (inner_w - tile_gap) / 2;
        let tile_h = 196;

        let tile1 = LogicalRect::content(MAIN_PAD, top, tile_w, tile_h);
        let tile2 = LogicalRect::content(MAIN_PAD + tile_w + tile_gap, top, inner_w - tile_w - tile_gap, tile_h);

        for tile in [tile1, tile2] {
            paint_matte_box(
                dib.pixels_mut(),
                w,
                h,
                self.scale_rect(tile),
                INNER_R * s,
                BG_GRAPHITE,
                Some(BORDER_DEFAULT),
                Some(BORDER_TOP_LIP),
                s,
            );
            // Karo üst durum şeridi ayırıcısı
            paint_solid_rect(
                dib.pixels_mut(),
                w,
                h,
                self.scale_rect(LogicalRect::raw(tile.x + 14, tile.y + 38, tile.w - 28, 1)),
                DIVIDER_SUBTLE,
            );
        }

        // Donanım LED noktaları (#22C55E Yüklü, #FF5500 Eksik)
        let dot1 = if self.snapshot.ocr_ready {
            LED_READY
        } else {
            LED_MISSING
        };
        paint_circle_solid(
            dib.pixels_mut(),
            alpha,
            w,
            h,
            (tile1.x + 19) as f32 * s,
            (tile1.y + 20) as f32 * s,
            3.5 * s,
            dot1,
        );
        let dot2 = if self.snapshot.model_ready {
            LED_READY
        } else {
            LED_MISSING
        };
        paint_circle_solid(
            dib.pixels_mut(),
            alpha,
            w,
            h,
            (tile2.x + 19) as f32 * s,
            (tile2.y + 20) as f32 * s,
            3.5 * s,
            dot2,
        );

        // Sağ üst teknik etiket yuvaları (`WINRT` / `ONNX INT8`)
        let tag1 = LogicalRect::raw(tile1.x + tile1.w - 64, tile1.y + 10, 50, 20);
        let tag2 = LogicalRect::raw(tile2.x + tile2.w - 86, tile2.y + 10, 72, 20);
        for tag in [tag1, tag2] {
            paint_matte_box(
                dib.pixels_mut(),
                w,
                h,
                self.scale_rect(tag),
                4.0 * s,
                BG_WELL,
                Some(DIVIDER_SUBTLE),
                None,
                s,
            );
        }

        // Karo alt eylem alanı: eksikse tam genişlikte dokunsal ikincil buton, hazırsa telemetri çubuğu
        let foot1 = LogicalRect::raw(tile1.x + 14, tile1.y + tile1.h - 48, tile1.w - 28, 34);
        if !self.snapshot.ocr_ready {
            self.hit_regions.push(HitRegion {
                id: WidgetId::InstallOcr,
                rect: foot1,
            });
            self.paint_secondary_button(dib, w, h, foot1, WidgetId::InstallOcr);
        } else {
            paint_matte_box(
                dib.pixels_mut(),
                w,
                h,
                self.scale_rect(foot1),
                4.0 * s,
                BG_WELL,
                Some(DIVIDER_SUBTLE),
                None,
                s,
            );
        }

        let foot2 = LogicalRect::raw(tile2.x + 14, tile2.y + tile2.h - 48, tile2.w - 28, 34);
        if !self.snapshot.model_ready {
            self.hit_regions.push(HitRegion {
                id: WidgetId::DownloadModel,
                rect: foot2,
            });
            self.paint_secondary_button(dib, w, h, foot2, WidgetId::DownloadModel);
        } else {
            paint_matte_box(
                dib.pixels_mut(),
                w,
                h,
                self.scale_rect(foot2),
                4.0 * s,
                BG_WELL,
                Some(DIVIDER_SUBTLE),
                None,
                s,
            );
        }

        // Alt hızlı eylem ve kısayol şeridi (Bento Action Dock)
        let dock = LogicalRect::content(MAIN_PAD, top + tile_h + 14, inner_w, 72);
        paint_matte_box(
            dib.pixels_mut(),
            w,
            h,
            self.scale_rect(dock),
            INNER_R * s,
            BG_GRAPHITE,
            Some(BORDER_DEFAULT),
            Some(BORDER_TOP_LIP),
            s,
        );

        // Birincil CTA: Sinyal Turuncusu (#FF5500) + vektörel oynatma üçgeni
        let btn_translate = LogicalRect::raw(dock.x + 14, dock.y + 14, 224, 44);
        self.hit_regions.push(HitRegion {
            id: WidgetId::TranslateNow,
            rect: btn_translate,
        });
        let hover = self.hovered == Some(WidgetId::TranslateNow);
        let press = self.pressed == Some(WidgetId::TranslateNow);
        let focus = self.focused == Some(WidgetId::TranslateNow);
        paint_matte_box(
            dib.pixels_mut(),
            w,
            h,
            self.scale_rect(btn_translate),
            INNER_R * s,
            if press {
                SIGNAL_ORANGE_PRESS
            } else if hover {
                SIGNAL_ORANGE_HOVER
            } else {
                SIGNAL_ORANGE
            },
            if focus { Some(TEXT_PRIMARY) } else { None },
            None,
            s,
        );
        // Vektörel ok/başlat ikonu (emoji yok)
        paint_play_chevron(
            dib.pixels_mut(),
            alpha,
            w,
            h,
            (btn_translate.x + 28) as f32 * s,
            (btn_translate.y as f32 + btn_translate.h as f32 * 0.5 + if press { 0.8 } else { 0.0 })
                * s,
            4.6 * s,
            1.6 * s,
            TEXT_ON_ORANGE,
        );

        // Sağ tarafta gömülü donanım tuşu (keycap) kısayol göstergeleri
        let cap_translate = LogicalRect::raw(dock.x + 256, dock.y + 20, 128, 32);
        let cap_esc = LogicalRect::raw(dock.x + dock.w - 118, dock.y + 20, 104, 32);
        for cap in [cap_translate, cap_esc] {
            paint_matte_box(
                dib.pixels_mut(),
                w,
                h,
                self.scale_rect(cap),
                4.0 * s,
                BG_WELL,
                Some(BORDER_DEFAULT),
                None,
                s,
            );
        }
    }

    fn paint_secondary_button(
        &self,
        dib: &mut DibSection,
        w: usize,
        h: usize,
        rect: LogicalRect,
        id: WidgetId,
    ) {
        let s = self.dpi_scale;
        let hover = self.hovered == Some(id);
        let press = self.pressed == Some(id);
        let focus = self.focused == Some(id);
        paint_matte_box(
            dib.pixels_mut(),
            w,
            h,
            self.scale_rect(rect),
            INNER_R * s,
            if press {
                BG_BTN_SEC_PRESS
            } else if hover {
                BG_BTN_SEC_HOVER
            } else {
                BG_BTN_SEC
            },
            Some(if focus {
                SIGNAL_ORANGE
            } else if hover {
                BORDER_HOVER
            } else {
                BORDER_BTN_SEC
            }),
            if press { None } else { Some(BORDER_HOVER) },
            s,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_status_text(
        &self,
        dc: HDC,
        f_title: &GdiObject,
        f_semi: &GdiObject,
        f_body: &GdiObject,
        f_mono_bold: &GdiObject,
        f_mono_sm: &GdiObject,
        top: i32,
    ) {
        let inner_w = CONTENT_W - MAIN_PAD * 2;
        let tile_gap = 12;
        let tile_w = (inner_w - tile_gap) / 2;
        let tile_h = 196;
        let tile1 = LogicalRect::content(MAIN_PAD, top, tile_w, tile_h);
        let tile2 = LogicalRect::content(
            MAIN_PAD + tile_w + tile_gap,
            top,
            inner_w - tile_w - tile_gap,
            tile_h,
        );

        // Karo 1: Windows OCR
        let (ocr_state, ocr_col) = if self.snapshot.ocr_ready {
            ("YÜKLÜ", LED_READY)
        } else if self.snapshot.ocr_installing {
            ("KURULUYOR", SIGNAL_ORANGE)
        } else {
            ("EKSİK", LED_MISSING)
        };
        self.draw_text(
            dc,
            f_mono_sm,
            LogicalRect::raw(tile1.x + 28, tile1.y + 11, 96, 18),
            ocr_state,
            ocr_col,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_mono_sm,
            LogicalRect::raw(tile1.x + tile1.w - 64, tile1.y + 10, 50, 20),
            "WINRT",
            TEXT_MUTED,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_semi,
            LogicalRect::raw(tile1.x + 14, tile1.y + 50, tile1.w - 28, 22),
            "Windows OCR Paketi (en-US)",
            TEXT_PRIMARY,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_body,
            LogicalRect::raw(tile1.x + 14, tile1.y + 78, tile1.w - 28, 58),
            "Ekran metinlerini ek model ve GPU kullanmadan doğrudan yerel olarak okur.",
            TEXT_SECONDARY,
            DT_LEFT | DT_WORDBREAK,
        );
        let foot1 = LogicalRect::raw(tile1.x + 14, tile1.y + tile1.h - 48, tile1.w - 28, 34);
        if !self.snapshot.ocr_ready {
            let txt = if self.snapshot.ocr_installing {
                "Kuruluyor..."
            } else {
                "Kur (UAC)"
            };
            self.draw_text(
                dc,
                f_semi,
                foot1,
                txt,
                TEXT_PRIMARY,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        } else {
            self.draw_text(
                dc,
                f_mono_sm,
                foot1,
                "HAZIR  •  YEREL MOTOR",
                LED_READY,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }

        // Karo 2: OPUS-MT INT8
        let (nmt_state, nmt_col) = if self.snapshot.model_ready {
            ("YÜKLÜ", LED_READY)
        } else if self.snapshot.model_downloading {
            ("İNİYOR", SIGNAL_ORANGE)
        } else {
            ("EKSİK", LED_MISSING)
        };
        self.draw_text(
            dc,
            f_mono_sm,
            LogicalRect::raw(tile2.x + 28, tile2.y + 11, 96, 18),
            nmt_state,
            nmt_col,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_mono_sm,
            LogicalRect::raw(tile2.x + tile2.w - 86, tile2.y + 10, 72, 20),
            "ONNX INT8",
            TEXT_MUTED,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_semi,
            LogicalRect::raw(tile2.x + 14, tile2.y + 50, tile2.w - 28, 22),
            "Yerel Çeviri Modeli (OPUS-MT)",
            TEXT_PRIMARY,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_body,
            LogicalRect::raw(tile2.x + 14, tile2.y + 78, tile2.w - 28, 58),
            "Uzun cümleler için %100 çevrimdışı CPU NMT (~340 MB). Yoksa hızlı sözlük çalışır.",
            TEXT_SECONDARY,
            DT_LEFT | DT_WORDBREAK,
        );
        let foot2 = LogicalRect::raw(tile2.x + 14, tile2.y + tile2.h - 48, tile2.w - 28, 34);
        if !self.snapshot.model_ready {
            let txt = if self.snapshot.model_downloading {
                "İndiriliyor..."
            } else {
                "İndir (~340 MB)"
            };
            self.draw_text(
                dc,
                f_semi,
                foot2,
                txt,
                TEXT_PRIMARY,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        } else {
            self.draw_text(
                dc,
                f_mono_sm,
                foot2,
                "HAZIR  •  ÇEVRİMDIŞI NMT",
                LED_READY,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }

        // Alt eylem şeridi metinleri
        let dock = LogicalRect::content(MAIN_PAD, top + tile_h + 14, inner_w, 72);
        let press_dy = if self.pressed == Some(WidgetId::TranslateNow) {
            1
        } else {
            0
        };
        self.draw_text(
            dc,
            f_title,
            LogicalRect::raw(dock.x + 36, dock.y + 14 + press_dy, 196, 44),
            "Şimdi Ekranı Çevir",
            TEXT_ON_ORANGE,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        let hk_upper = self.snapshot.config.hotkey.to_ascii_uppercase();
        self.draw_text(
            dc,
            f_mono_bold,
            LogicalRect::raw(dock.x + 256, dock.y + 20, 128, 32),
            &hk_upper,
            TEXT_PRIMARY,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_mono_sm,
            LogicalRect::raw(dock.x + 390, dock.y + 20, 74, 32),
            "ÇEVİR",
            TEXT_MUTED,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_mono_bold,
            LogicalRect::raw(dock.x + dock.w - 118, dock.y + 20, 104, 32),
            "ESC • KAPAT",
            TEXT_SECONDARY,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }

    fn paint_how_shapes(&mut self, dib: &mut DibSection, w: usize, h: usize, top: i32) {
        let s = self.dpi_scale;
        let cw = (CONTENT_W - MAIN_PAD * 2 - 12) / 2;
        let ch = 136;
        for idx in 0..4 {
            let col = idx % 2;
            let row = idx / 2;
            let card =
                LogicalRect::content(MAIN_PAD + col * (cw + 12), top + row * (ch + 12), cw, ch);
            paint_matte_box(
                dib.pixels_mut(),
                w,
                h,
                self.scale_rect(card),
                INNER_R * s,
                BG_GRAPHITE,
                Some(BORDER_DEFAULT),
                Some(BORDER_TOP_LIP),
                s,
            );
            let num_box = LogicalRect::raw(card.x + 14, card.y + 14, 32, 22);
            paint_matte_box(
                dib.pixels_mut(),
                w,
                h,
                self.scale_rect(num_box),
                4.0 * s,
                BG_WELL,
                Some(BORDER_DEFAULT),
                None,
                s,
            );
        }
    }

    fn draw_how_text(
        &self,
        dc: HDC,
        f_semi: &GdiObject,
        f_body: &GdiObject,
        f_mono_sm: &GdiObject,
        top: i32,
    ) {
        let cw = (CONTENT_W - MAIN_PAD * 2 - 12) / 2;
        let ch = 136;
        let step1_desc = format!(
            "{} tuşlarına basın. Aktif monitör doğrudan RAM'e alınır ve yerel olarak çevrilir.",
            self.snapshot.config.hotkey.to_ascii_uppercase()
        );
        let steps = [
            ("01", "Kısayola Bas", step1_desc.as_str()),
            (
                "02",
                "Kesintisiz Kullan",
                "Click-through katmanı açıkken alttaki programa tıklamaya, kaydırmaya ve yazmaya devam edin.",
            ),
            (
                "03",
                "Akıllı Yenileme",
                "Sayfayı kaydırınca 500 ms, tıklayınca 800 ms sonra değişen içerik otomatik yenilenir.",
            ),
            (
                "04",
                "Esc ile Temizle",
                "Esc tuşu katmanı kapatır, fare kancasını kaldırır ve belleği anında serbest bırakır.",
            ),
        ];
        for (idx, (num, title, desc)) in steps.iter().enumerate() {
            let col = (idx % 2) as i32;
            let row = (idx / 2) as i32;
            let card =
                LogicalRect::content(MAIN_PAD + col * (cw + 12), top + row * (ch + 12), cw, ch);
            self.draw_text(
                dc,
                f_mono_sm,
                LogicalRect::raw(card.x + 14, card.y + 14, 32, 22),
                num,
                SIGNAL_ORANGE,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            self.draw_text(
                dc,
                f_semi,
                LogicalRect::raw(card.x + 54, card.y + 13, cw - 68, 24),
                title,
                TEXT_PRIMARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
            self.draw_text(
                dc,
                f_body,
                LogicalRect::raw(card.x + 14, card.y + 48, cw - 28, 76),
                desc,
                TEXT_SECONDARY,
                DT_LEFT | DT_WORDBREAK,
            );
        }
    }

    fn paint_settings_shapes(&mut self, dib: &mut DibSection, w: usize, h: usize, top: i32) {
        let s = self.dpi_scale;
        let row_h = 66;
        let row_gap = 10;

        for i in 0..4 {
            let row = LogicalRect::content(
                MAIN_PAD,
                top + i * (row_h + row_gap),
                CONTENT_W - MAIN_PAD * 2,
                row_h,
            );
            paint_matte_box(
                dib.pixels_mut(),
                w,
                h,
                self.scale_rect(row),
                INNER_R * s,
                BG_GRAPHITE,
                Some(BORDER_DEFAULT),
                Some(BORDER_TOP_LIP),
                s,
            );
        }

        // Satır 0: Kısayol yakalama düğmesi
        let hk_btn = LogicalRect::content(CONTENT_W - 210, top + 16, 180, 34);
        self.hit_regions.push(HitRegion {
            id: WidgetId::HotkeyButton,
            rect: hk_btn,
        });
        let hk_hover = self.hovered == Some(WidgetId::HotkeyButton);
        let hk_press = self.pressed == Some(WidgetId::HotkeyButton);
        let hk_focus = self.focused == Some(WidgetId::HotkeyButton);
        let (hk_bg, hk_border) = if self.capturing_hotkey {
            (BG_CAPTURE, SIGNAL_ORANGE)
        } else if hk_press {
            (BG_BTN_SEC_PRESS, BORDER_HOVER)
        } else if hk_focus {
            (BG_BTN_SEC, SIGNAL_ORANGE)
        } else if hk_hover {
            (BG_BTN_SEC_HOVER, BORDER_HOVER)
        } else {
            (BG_BTN_SEC, BORDER_BTN_SEC)
        };
        paint_matte_box(
            dib.pixels_mut(),
            w,
            h,
            self.scale_rect(hk_btn),
            INNER_R * s,
            hk_bg,
            Some(hk_border),
            None,
            s,
        );

        // Satır 1: Mekanik dikdörtgen Toggle
        let y1 = top + (row_h + row_gap);
        let toggle = LogicalRect::content(CONTENT_W - 80, y1 + 20, 50, 26);
        self.hit_regions.push(HitRegion {
            id: WidgetId::AutoRefreshToggle,
            rect: toggle,
        });
        let on = self.snapshot.config.auto_refresh;
        let tg_hover = self.hovered == Some(WidgetId::AutoRefreshToggle);
        let tg_focus = self.focused == Some(WidgetId::AutoRefreshToggle);
        let (tg_bg, tg_border) = if on {
            (
                if tg_hover {
                    SIGNAL_ORANGE_HOVER
                } else {
                    SIGNAL_ORANGE
                },
                if tg_focus { TEXT_PRIMARY } else { SIGNAL_ORANGE },
            )
        } else {
            (
                if tg_hover { BG_BTN_SEC_HOVER } else { BG_BTN_SEC },
                if tg_focus {
                    SIGNAL_ORANGE
                } else if tg_hover {
                    BORDER_HOVER
                } else {
                    BORDER_BTN_SEC
                },
            )
        };
        paint_matte_box(
            dib.pixels_mut(),
            w,
            h,
            self.scale_rect(toggle),
            4.0 * s,
            tg_bg,
            Some(tg_border),
            None,
            s,
        );
        let knob_x = if on {
            toggle.x + toggle.w - 23
        } else {
            toggle.x + 3
        };
        paint_matte_box(
            dib.pixels_mut(),
            w,
            h,
            self.scale_rect(LogicalRect::raw(knob_x, toggle.y + 3, 20, 20)),
            2.5 * s,
            if on { TEXT_PRIMARY } else { TEXT_SECONDARY },
            None,
            None,
            s,
        );

        // Satır 2: Opaklık kaydırıcısı + gömülü sayısal okuma kutusu
        let y2 = top + 2 * (row_h + row_gap);
        let alpha_ratio = (self.snapshot.config.overlay_alpha - MIN_OVERLAY_ALPHA) as f32
            / (MAX_OVERLAY_ALPHA - MIN_OVERLAY_ALPHA) as f32;
        self.paint_tactile_slider(
            dib,
            w,
            h,
            LogicalRect::content(CONTENT_W - 266, y2 + 22, 162, 22),
            WidgetId::AlphaSlider,
            alpha_ratio,
        );
        paint_matte_box(
            dib.pixels_mut(),
            w,
            h,
            self.scale_rect(LogicalRect::content(CONTENT_W - 88, y2 + 19, 58, 28)),
            4.0 * s,
            BG_WELL,
            Some(DIVIDER_SUBTLE),
            None,
            s,
        );

        // Satır 3: Minimum Yazı Boyutu kaydırıcısı + gömülü sayısal okuma kutusu
        let y3 = top + 3 * (row_h + row_gap);
        let font_ratio = (self.snapshot.config.min_font_px - MIN_FONT_PX_LIMIT) as f32
            / (MAX_FONT_PX_LIMIT - MIN_FONT_PX_LIMIT) as f32;
        self.paint_tactile_slider(
            dib,
            w,
            h,
            LogicalRect::content(CONTENT_W - 266, y3 + 22, 162, 22),
            WidgetId::FontSlider,
            font_ratio,
        );
        paint_matte_box(
            dib.pixels_mut(),
            w,
            h,
            self.scale_rect(LogicalRect::content(CONTENT_W - 88, y3 + 19, 58, 28)),
            4.0 * s,
            BG_WELL,
            Some(DIVIDER_SUBTLE),
            None,
            s,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_tactile_slider(
        &mut self,
        dib: &mut DibSection,
        w: usize,
        h: usize,
        rect: LogicalRect,
        id: WidgetId,
        ratio: f32,
    ) {
        let s = self.dpi_scale;
        self.hit_regions.push(HitRegion { id, rect });

        // Stüdyo fader referans çentikleri (25%, 50%, 75%)
        for frac in [0.25_f32, 0.50, 0.75] {
            let tx = rect.x + (rect.w as f32 * frac).round() as i32;
            paint_solid_rect(
                dib.pixels_mut(),
                w,
                h,
                self.scale_rect(LogicalRect::raw(tx, rect.y + 15, 1, 4)),
                DIVIDER_SUBTLE,
            );
        }

        // İnce düz ray
        let track = LogicalRect::raw(rect.x, rect.y + 9, rect.w, 4);
        paint_matte_box(
            dib.pixels_mut(),
            w,
            h,
            self.scale_rect(track),
            2.0 * s,
            TRACK_RAIL,
            None,
            None,
            s,
        );

        // Dolu kısım (#FF5500)
        let fill_w = ((rect.w as f32) * ratio).round().max(4.0) as i32;
        let fill = LogicalRect::raw(rect.x, rect.y + 9, fill_w.min(rect.w), 4);
        paint_matte_box(
            dib.pixels_mut(),
            w,
            h,
            self.scale_rect(fill),
            2.0 * s,
            SIGNAL_ORANGE,
            None,
            None,
            s,
        );

        // Keskin dikdörtgen tutamaç (stüdyo fader bloğu)
        let thumb_w = 12;
        let thumb_h = 18;
        let thumb_x =
            (rect.x as f32 + (rect.w as f32) * ratio - thumb_w as f32 * 0.5).round() as i32;
        let thumb_y = rect.y + (rect.h - thumb_h) / 2;
        let thumb = LogicalRect::raw(thumb_x, thumb_y, thumb_w, thumb_h);
        let active = self.hovered == Some(id) || self.dragging_slider == Some(id);
        let focus = self.focused == Some(id);
        paint_matte_box(
            dib.pixels_mut(),
            w,
            h,
            self.scale_rect(thumb),
            2.0 * s,
            if active { (255, 255, 255) } else { TEXT_PRIMARY },
            Some(if focus { SIGNAL_ORANGE } else { BG_CARBON }),
            None,
            s,
        );
    }

    fn draw_settings_text(
        &self,
        dc: HDC,
        f_semi: &GdiObject,
        f_small: &GdiObject,
        f_mono_bold: &GdiObject,
        f_mono_sm: &GdiObject,
        top: i32,
    ) {
        let row_h = 66;
        let row_gap = 10;

        self.draw_text(
            dc,
            f_semi,
            LogicalRect::content(30, top + 12, 300, 22),
            "Çeviri Kısayolu",
            TEXT_PRIMARY,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_small,
            LogicalRect::content(30, top + 36, 340, 18),
            "Değiştirmek için düğmeye tıklayıp yeni tuşlara basın",
            TEXT_SECONDARY,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        let hk_btn = LogicalRect::content(CONTENT_W - 210, top + 16, 180, 34);
        let hk_upper = self.snapshot.config.hotkey.to_ascii_uppercase();
        let (hk_label, hk_col) = if self.capturing_hotkey {
            ("TUŞLARA BASIN...", SIGNAL_ORANGE)
        } else {
            (hk_upper.as_str(), TEXT_PRIMARY)
        };
        self.draw_text(
            dc,
            f_mono_bold,
            hk_btn,
            hk_label,
            hk_col,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        let y1 = top + (row_h + row_gap);
        self.draw_text(
            dc,
            f_semi,
            LogicalRect::content(30, y1 + 12, 340, 22),
            "Otomatik Yenileme",
            TEXT_PRIMARY,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_small,
            LogicalRect::content(30, y1 + 36, 420, 18),
            "Kaydırma (500 ms) ve tıklama (800 ms) sonrası otomatik günceller",
            TEXT_SECONDARY,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        let on = self.snapshot.config.auto_refresh;
        self.draw_text(
            dc,
            f_mono_sm,
            LogicalRect::content(CONTENT_W - 144, y1 + 21, 56, 24),
            if on { "AÇIK" } else { "KAPALI" },
            if on { SIGNAL_ORANGE } else { TEXT_MUTED },
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
        );

        let y2 = top + 2 * (row_h + row_gap);
        let pct = (self.snapshot.config.overlay_alpha as u32 * 100 + 127) / 255;
        self.draw_text(
            dc,
            f_semi,
            LogicalRect::content(30, y2 + 12, 260, 22),
            "Çeviri Kutusu Opaklığı",
            TEXT_PRIMARY,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_small,
            LogicalRect::content(30, y2 + 36, 300, 18),
            "Arkadaki İngilizce yazıyı kapatma düzeyi",
            TEXT_SECONDARY,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_mono_bold,
            LogicalRect::content(CONTENT_W - 88, y2 + 19, 58, 28),
            &format!("%{pct}"),
            TEXT_PRIMARY,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        let y3 = top + 3 * (row_h + row_gap);
        self.draw_text(
            dc,
            f_semi,
            LogicalRect::content(30, y3 + 12, 260, 22),
            "Minimum Yazı Boyutu",
            TEXT_PRIMARY,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_small,
            LogicalRect::content(30, y3 + 36, 300, 18),
            "Küçük metinler için en düşük okunabilir boyut (96 DPI)",
            TEXT_SECONDARY,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_mono_bold,
            LogicalRect::content(CONTENT_W - 88, y3 + 19, 58, 28),
            &format!("{} PX", self.snapshot.config.min_font_px),
            TEXT_PRIMARY,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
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
        let inner_w = CONTENT_W - MAIN_PAD * 2;
        let card = LogicalRect::content(MAIN_PAD, top, inner_w, 224);
        paint_matte_box(
            dib.pixels_mut(),
            w,
            h,
            self.scale_rect(card),
            INNER_R * s,
            BG_GRAPHITE,
            Some(BORDER_DEFAULT),
            Some(BORDER_TOP_LIP),
            s,
        );

        // Hakkında kartı sol üst gömülü ana logo (44×44 mantıksal px)
        if let Some((logo_px, ref logo_bgra)) = self.logo_about {
            paint_bgra_bitmap(
                dib.pixels_mut(),
                alpha,
                w,
                h,
                self.px(card.x + 16),
                self.px(card.y + 16),
                logo_px as usize,
                logo_bgra,
            );
        }

        // 3 adet kompakt Bento teknik özellik karosu (metin yığını yerine taranabilir özet)
        let pill_gap = 10;
        let pill_w = (card.w - 28 - pill_gap * 2) / 3;
        for i in 0..3 {
            let pr = LogicalRect::raw(
                card.x + 14 + i * (pill_w + pill_gap),
                card.y + 150,
                pill_w,
                56,
            );
            paint_matte_box(
                dib.pixels_mut(),
                w,
                h,
                self.scale_rect(pr),
                4.0 * s,
                BG_WELL,
                Some(DIVIDER_SUBTLE),
                None,
                s,
            );
        }

        let gh_btn = LogicalRect::content(MAIN_PAD, top + 240, 214, 42);
        self.hit_regions.push(HitRegion {
            id: WidgetId::OpenGithub,
            rect: gh_btn,
        });
        self.paint_secondary_button(dib, w, h, gh_btn, WidgetId::OpenGithub);

        // Vektörel dış bağlantı oku
        let arrow_col = if self.hovered == Some(WidgetId::OpenGithub)
            || self.focused == Some(WidgetId::OpenGithub)
        {
            SIGNAL_ORANGE
        } else {
            TEXT_SECONDARY
        };
        paint_external_arrow(
            dib.pixels_mut(),
            alpha,
            w,
            h,
            (gh_btn.x + gh_btn.w - 24) as f32 * s,
            (gh_btn.y as f32 + gh_btn.h as f32 * 0.5) * s,
            4.5 * s,
            1.4 * s,
            arrow_col,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_about_text(
        &self,
        dc: HDC,
        f_title: &GdiObject,
        f_semi: &GdiObject,
        f_body: &GdiObject,
        f_mono: &GdiObject,
        f_mono_sm: &GdiObject,
        top: i32,
    ) {
        let inner_w = CONTENT_W - MAIN_PAD * 2;
        let card = LogicalRect::content(MAIN_PAD, top, inner_w, 224);

        self.draw_text(
            dc,
            f_title,
            LogicalRect::raw(card.x + 72, card.y + 16, 90, 26),
            "KATMAN",
            TEXT_PRIMARY,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_mono,
            LogicalRect::raw(card.x + 152, card.y + 17, 80, 26),
            concat!("v", env!("CARGO_PKG_VERSION")),
            SIGNAL_ORANGE,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_mono_sm,
            LogicalRect::raw(card.x + 72, card.y + 42, 420, 18),
            "MIT LİSANS  •  SAF RUST + WIN32 + CPU ONNX",
            TEXT_MUTED,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        self.draw_text(
            dc,
            f_body,
            LogicalRect::raw(card.x + 16, card.y + 76, card.w - 32, 62),
            "Windows 11 için %100 yerel ve çevrimdışı çalışan, tıklamaları alttaki uygulamaya kesintisiz geçiren anlık ekran çeviri katmanı.",
            TEXT_SECONDARY,
            DT_LEFT | DT_WORDBREAK,
        );

        let mode_spec = if crate::config::is_portable_mode() {
            ("PORTABLE MOD", "Tek klasör, sıfır iz")
        } else {
            ("KURULUMLU MOD", "Yerel AppData verisi")
        };
        let specs = [
            ("%100 ÇEVRİMDIŞI", "Bulut veya API yok"),
            ("0 GPU YÜKÜ", "Yalnızca hafif CPU"),
            mode_spec,
        ];
        let pill_gap = 10;
        let pill_w = (card.w - 28 - pill_gap * 2) / 3;
        for (i, (head, sub)) in specs.iter().enumerate() {
            let pr = LogicalRect::raw(
                card.x + 14 + i as i32 * (pill_w + pill_gap),
                card.y + 150,
                pill_w,
                56,
            );
            self.draw_text(
                dc,
                f_mono_sm,
                LogicalRect::raw(pr.x + 10, pr.y + 10, pr.w - 20, 18),
                head,
                TEXT_PRIMARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
            self.draw_text(
                dc,
                f_body,
                LogicalRect::raw(pr.x + 10, pr.y + 29, pr.w - 20, 18),
                sub,
                TEXT_SECONDARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
        }

        let gh_btn = LogicalRect::content(MAIN_PAD, top + 240, 214, 42);
        self.draw_text(
            dc,
            f_semi,
            LogicalRect::raw(gh_btn.x + 14, gh_btn.y, gh_btn.w - 40, gh_btn.h),
            "GitHub Deposunu Aç",
            TEXT_PRIMARY,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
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
        let _sel = SelectGuard::new(dc, font.raw());
        let mut rc = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        unsafe {
            SetTextColor(dc, rgb(color.0, color.1, color.2));
            DrawTextW(dc, &mut wide, &mut rc, flags | DT_NOPREFIX);
        }
    }
}

/// Ana döngü tarafından sahip olunan yüzen kontrol paneli.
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

        // Görev çubuğu ve Alt+Tab için gömülü .ico kaynağından büyük & küçük pencere ikonlarını ata
        apply_window_icons(hwnd, hinstance);

        let title_logo_px = (24.0 * dpi_scale).round().max(16.0) as u32;
        let about_logo_px = (44.0 * dpi_scale).round().max(24.0) as u32;
        let logo_title = decode_embedded_icon_bgra(title_logo_px)
            .ok()
            .map(|px| (title_logo_px, px));
        let logo_about = decode_embedded_icon_bgra(about_logo_px)
            .ok()
            .map(|px| (about_logo_px, px));

        let mut state = Box::new(PanelState {
            hwnd,
            notify_hwnd,
            action_tx,
            dpi_scale,
            logo_title,
            logo_about,
            active_tab: Tab::Status,
            snapshot,
            hovered: None,
            pressed: None,
            focused: None,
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

    pub fn show(&mut self, tab: Option<Tab>, snapshot: PanelSnapshot) {
        if let Some(t) = tab {
            self.state.active_tab = t;
        }
        self.state.snapshot = snapshot;
        self.state.capturing_hotkey = false;
        self.state.pressed = None;
        let _ = self.state.render();
        unsafe {
            let _ = ShowWindow(self.state.hwnd, SW_RESTORE);
            let _ = ShowWindow(self.state.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.state.hwnd);
        }
        self.state.visible = true;
    }

    pub fn hide(&mut self) {
        self.state.capturing_hotkey = false;
        self.state.dragging_slider = None;
        self.state.hovered = None;
        self.state.pressed = None;
        self.state.focused = None;
        self.state.visible = false;
        unsafe {
            let _ = ShowWindow(self.state.hwnd, SW_HIDE);
        }
    }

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
    let hicon = unsafe { LoadIconW(hinstance, APP_ICON_RES_ID) }.unwrap_or_default();
    let class = WNDCLASSW {
        lpfnWndProc: Some(panel_wndproc),
        hInstance: hinstance,
        hIcon: hicon,
        lpszClassName: PANEL_CLASS,
        ..Default::default()
    };
    let atom = unsafe { RegisterClassW(&class) };
    if atom == 0 && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS {
        bail!("Panel pencere sınıfı kaydedilemedi");
    }
    Ok(())
}

/// Gömülü `.ico` kaynağından (`APP_ICON_RES_ID`) büyük (`ICON_BIG`) ve küçük (`ICON_SMALL`)
/// pencere ikonlarını yükleyip `WM_SETICON` ile atar.
fn apply_window_icons(hwnd: HWND, hinstance: HINSTANCE) {
    unsafe {
        let big_w = GetSystemMetrics(SM_CXICON).max(32);
        let big_h = GetSystemMetrics(SM_CYICON).max(32);
        let small_w = GetSystemMetrics(SM_CXSMICON).max(16);
        let small_h = GetSystemMetrics(SM_CYSMICON).max(16);

        let big_icon = LoadImageW(
            hinstance,
            APP_ICON_RES_ID,
            IMAGE_ICON,
            big_w,
            big_h,
            LR_DEFAULTCOLOR | LR_SHARED,
        )
        .ok()
        .map(|h| HICON(h.0))
        .or_else(|| LoadIconW(hinstance, APP_ICON_RES_ID).ok());

        let small_icon = LoadImageW(
            hinstance,
            APP_ICON_RES_ID,
            IMAGE_ICON,
            small_w,
            small_h,
            LR_DEFAULTCOLOR | LR_SHARED,
        )
        .ok()
        .map(|h| HICON(h.0))
        .or(big_icon);

        if let Some(icon) = big_icon {
            let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(icon.0 as isize));
        }
        if let Some(icon) = small_icon {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_SMALL as usize),
                LPARAM(icon.0 as isize),
            );
        }
    }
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
            if state.in_drag_block(lx, ly) {
                return LRESULT(HTCAPTION as isize);
            }
            if state.in_any_island(lx, ly) {
                return LRESULT(HTCLIENT as isize);
            }
            LRESULT(HTTRANSPARENT as isize)
        }
        WM_SETCURSOR => {
            let cursor_id = if state.hovered.is_some() {
                IDC_HAND
            } else {
                IDC_ARROW
            };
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
            if state.hovered.is_some() || state.pressed.is_some() {
                state.hovered = None;
                state.pressed = None;
                let _ = state.render();
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (lx, ly) = state.to_logical(
                (lparam.0 & 0xFFFF) as i16 as i32,
                ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            );
            state.focused = None; // Fare tıklamasında klavye odak halkasını temizle
            if let Some(widget) = state.hit_test_widget(lx, ly) {
                match widget {
                    WidgetId::AlphaSlider | WidgetId::FontSlider => {
                        state.dragging_slider = Some(widget);
                        SetCapture(hwnd);
                        if state.update_slider_at(widget, lx) {
                            let _ = state.render();
                        }
                    }
                    _ => {
                        state.pressed = Some(widget);
                        SetCapture(hwnd);
                        let _ = state.render();
                    }
                }
            } else if state.capturing_hotkey {
                state.capturing_hotkey = false;
                let _ = state.render();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (lx, ly) = state.to_logical(
                (lparam.0 & 0xFFFF) as i16 as i32,
                ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            );
            let was_dragging = state.dragging_slider.take().is_some();
            let was_pressed = state.pressed.take();
            if was_dragging || was_pressed.is_some() {
                let _ = ReleaseCapture();
            }
            if let Some(widget) = was_pressed {
                if state.hit_test_widget(lx, ly) == Some(widget) {
                    activate_widget(state, widget);
                } else {
                    let _ = state.render();
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let changed = state.dragging_slider.take().is_some() || state.pressed.take().is_some();
            if changed {
                let _ = state.render();
            }
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u32;
            if state.capturing_hotkey {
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

            // Tam klavye gezinimi (Tab / Shift+Tab, ok tuşları, Enter/Space, Esc)
            if vk == VK_TAB.0 as u32 {
                let shift = (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                state.cycle_focus(shift);
                let _ = state.render();
                return LRESULT(0);
            }
            if vk == VK_ESCAPE.0 as u32 {
                state.visible = false;
                state.focused = None;
                let _ = ShowWindow(hwnd, SW_HIDE);
                return LRESULT(0);
            }
            if vk == VK_LEFT.0 as u32 || vk == VK_RIGHT.0 as u32 {
                let delta = if vk == VK_RIGHT.0 as u32 { 1 } else { -1 };
                match state.focused {
                    Some(w @ (WidgetId::AlphaSlider | WidgetId::FontSlider)) => {
                        if state.nudge_slider(w, delta) {
                            let _ = state.render();
                        }
                        return LRESULT(0);
                    }
                    Some(WidgetId::Tab(cur)) => {
                        let pos = Tab::ALL.iter().position(|&t| t == cur).unwrap_or(0);
                        let next_idx =
                            (pos as i32 + delta).rem_euclid(Tab::ALL.len() as i32) as usize;
                        let next_tab = Tab::ALL[next_idx];
                        state.active_tab = next_tab;
                        state.focused = Some(WidgetId::Tab(next_tab));
                        let _ = state.render();
                        return LRESULT(0);
                    }
                    _ => {}
                }
            }
            if vk == VK_RETURN.0 as u32 || vk == VK_SPACE.0 as u32 {
                if let Some(widget) = state.focused {
                    activate_widget(state, widget);
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            state.visible = false;
            state.pressed = None;
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn activate_widget(state: &mut PanelState, widget: WidgetId) {
    match widget {
        WidgetId::Minimize => unsafe {
            let _ = ShowWindow(state.hwnd, SW_MINIMIZE);
        },
        WidgetId::HideToTray => {
            state.capturing_hotkey = false;
            state.visible = false;
            unsafe {
                let _ = ShowWindow(state.hwnd, SW_HIDE);
            }
        }
        WidgetId::Tab(tab) => {
            if state.active_tab != tab {
                state.active_tab = tab;
                state.capturing_hotkey = false;
            }
            let _ = state.render();
        }
        WidgetId::InstallOcr => {
            state.send_action(UiAction::InstallOcr);
            let _ = state.render();
        }
        WidgetId::DownloadModel => {
            state.send_action(UiAction::DownloadModel);
            let _ = state.render();
        }
        WidgetId::TranslateNow => {
            state.visible = false;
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
        WidgetId::AlphaSlider | WidgetId::FontSlider => {}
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
            let _ = state.render();
        },
    }
}

// ---------------------------------------------------------------------------
// Mat Donanım Çizim Motoru (Sıfır Blur, Fiziksel Derinlik, Keskin 1 px Kenarlık)
// ---------------------------------------------------------------------------

/// 4 yüzen ana modül: %100 opak mat yüzey + 1 px kenarlık + ince üst ışık yakalama + sıkı gölge.
#[allow(clippy::too_many_arguments)]
fn paint_matte_island(
    pixels: &mut [u8],
    alpha_buf: &mut [u8],
    cw: usize,
    ch: usize,
    rect: (i32, i32, i32, i32),
    radius: f32,
    fill: (u8, u8, u8),
    border: (u8, u8, u8),
    top_lip: Option<(u8, u8, u8)>,
    dpi_scale: f32,
) {
    let (left, top, width, height) = rect;
    if width <= 0 || height <= 0 {
        return;
    }

    let shadow_margin = (7.0 * dpi_scale).ceil() as i32;
    let shadow_dy = 2.0 * dpi_scale;
    let shadow_sigma = 2.4 * dpi_scale;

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
    let r = radius.min(half_w).min(half_h);
    let inner_w = half_w - r;
    let inner_h = half_h - r;
    let border_w = (1.0 * dpi_scale).max(1.0);
    let top_band = top as f32 + border_w + 1.2 * dpi_scale;

    for y in y0..y1 {
        let fy = y as f32 + 0.5;
        let py = (fy - cy).abs() - inner_h;
        let is_top_edge = fy <= top_band;
        let row = y * cw;

        for x in x0..x1 {
            let fx = x as f32 + 0.5;
            let px = (fx - cx).abs() - inner_w;
            let qx = px.max(0.0);
            let qy = py.max(0.0);
            let sdf = (qx * qx + qy * qy).sqrt() + px.max(py).min(0.0) - r;

            let idx = row + x;
            let p = idx * 4;

            if sdf >= 0.5 {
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
                continue;
            }

            let cov = (0.5 - sdf).clamp(0.0, 1.0);
            let border_t = (1.0 - (-sdf - border_w).clamp(0.0, 1.0)).clamp(0.0, 1.0);
            let edge_col = if is_top_edge {
                top_lip.unwrap_or(border)
            } else {
                border
            };
            let r_ch = blend_u8(fill.0, edge_col.0, border_t);
            let g_ch = blend_u8(fill.1, edge_col.1, border_t);
            let b_ch = blend_u8(fill.2, edge_col.2, border_t);

            pixels[p] = b_ch;
            pixels[p + 1] = g_ch;
            pixels[p + 2] = r_ch;
            pixels[p + 3] = 0;
            alpha_buf[idx] = alpha_buf[idx].max((cov * 255.0).round() as u8);
        }
    }
}

/// Bento kartları, butonlar, toggle ve gömülü yuvalar için keskin mat kutu.
#[allow(clippy::too_many_arguments)]
fn paint_matte_box(
    pixels: &mut [u8],
    cw: usize,
    ch: usize,
    rect: (i32, i32, i32, i32),
    radius: f32,
    fill: (u8, u8, u8),
    border: Option<(u8, u8, u8)>,
    top_lip: Option<(u8, u8, u8)>,
    dpi_scale: f32,
) {
    let (left, top, width, height) = rect;
    let x0 = left.max(0) as usize;
    let y0 = top.max(0) as usize;
    let x1 = (left + width).min(cw as i32) as usize;
    let y1 = (top + height).min(ch as i32) as usize;
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let half_w = width as f32 * 0.5;
    let half_h = height as f32 * 0.5;
    let cx = left as f32 + half_w;
    let cy = top as f32 + half_h;
    let r = radius.min(half_w).min(half_h);
    let inner_w = half_w - r;
    let inner_h = half_h - r;
    let border_w = (1.0 * dpi_scale).max(1.0);
    let top_band = top as f32 + border_w + 1.0 * dpi_scale;

    for y in y0..y1 {
        let fy = y as f32 + 0.5;
        let py = (fy - cy).abs() - inner_h;
        let is_top_edge = fy <= top_band;
        let row = y * cw;
        for x in x0..x1 {
            let px = (x as f32 + 0.5 - cx).abs() - inner_w;
            let qx = px.max(0.0);
            let qy = py.max(0.0);
            let sdf = (qx * qx + qy * qy).sqrt() + px.max(py).min(0.0) - r;
            if sdf >= 0.5 {
                continue;
            }
            let cov = (0.5 - sdf).clamp(0.0, 1.0);
            let (fr, fg, fb) = if let Some(bc) = border {
                let bt = (1.0 - (-sdf - border_w).clamp(0.0, 1.0)).clamp(0.0, 1.0);
                let ec = if is_top_edge {
                    top_lip.unwrap_or(bc)
                } else {
                    bc
                };
                (
                    blend_u8(fill.0, ec.0, bt),
                    blend_u8(fill.1, ec.1, bt),
                    blend_u8(fill.2, ec.2, bt),
                )
            } else {
                fill
            };
            let p = (row + x) * 4;
            pixels[p] = blend_u8(pixels[p], fb, cov);
            pixels[p + 1] = blend_u8(pixels[p + 1], fg, cov);
            pixels[p + 2] = blend_u8(pixels[p + 2], fr, cov);
        }
    }
}

fn paint_solid_rect(
    pixels: &mut [u8],
    cw: usize,
    ch: usize,
    rect: (i32, i32, i32, i32),
    color: (u8, u8, u8),
) {
    let (left, top, width, height) = rect;
    let x0 = left.max(0) as usize;
    let y0 = top.max(0) as usize;
    let x1 = (left + width).min(cw as i32) as usize;
    let y1 = (top + height).min(ch as i32) as usize;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for y in y0..y1 {
        let row = y * cw;
        for x in x0..x1 {
            let p = (row + x) * 4;
            pixels[p] = color.2;
            pixels[p + 1] = color.1;
            pixels[p + 2] = color.0;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_circle_solid(
    pixels: &mut [u8],
    alpha_buf: &mut [u8],
    cw: usize,
    ch: usize,
    cx: f32,
    cy: f32,
    radius: f32,
    color: (u8, u8, u8),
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
            let cov = (0.5 - d).clamp(0.0, 1.0);
            let idx = row + x;
            let p = idx * 4;
            pixels[p] = blend_u8(pixels[p], color.2, cov);
            pixels[p + 1] = blend_u8(pixels[p + 1], color.1, cov);
            pixels[p + 2] = blend_u8(pixels[p + 2], color.0, cov);
            alpha_buf[idx] = alpha_buf[idx].max((cov * 255.0).round() as u8);
        }
    }
}

/// WIC ile önceden ölçeklenmiş 32-bit BGRA bitmap'i DIB üzerine alfa harmanlamayla çizer.
#[allow(clippy::too_many_arguments)]
fn paint_bgra_bitmap(
    pixels: &mut [u8],
    alpha_buf: &mut [u8],
    cw: usize,
    ch: usize,
    dst_x: i32,
    dst_y: i32,
    size: usize,
    src_bgra: &[u8],
) {
    for sy in 0..size {
        let dy = dst_y + sy as i32;
        if dy < 0 || dy >= ch as i32 {
            continue;
        }
        let dst_row = dy as usize * cw;
        let src_row = sy * size;
        for sx in 0..size {
            let dx = dst_x + sx as i32;
            if dx < 0 || dx >= cw as i32 {
                continue;
            }
            let sp = (src_row + sx) * 4;
            let sa = src_bgra[sp + 3];
            if sa == 0 {
                continue;
            }
            let cov = sa as f32 / 255.0;
            let idx = dst_row + dx as usize;
            let dp = idx * 4;
            pixels[dp] = blend_u8(pixels[dp], src_bgra[sp], cov);
            pixels[dp + 1] = blend_u8(pixels[dp + 1], src_bgra[sp + 1], cov);
            pixels[dp + 2] = blend_u8(pixels[dp + 2], src_bgra[sp + 2], cov);
            alpha_buf[idx] = alpha_buf[idx].max(sa);
        }
    }
}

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
    color: (u8, u8, u8),
) {
    paint_stroke(
        pixels,
        alpha_buf,
        cw,
        ch,
        cx - half_len,
        cy,
        cx + half_len,
        cy,
        half_thick * 0.5,
        color,
    );
}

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
    color: (u8, u8, u8),
) {
    paint_stroke(
        pixels,
        alpha_buf,
        cw,
        ch,
        cx - half_len,
        cy - half_len,
        cx + half_len,
        cy + half_len,
        half_thick * 0.5,
        color,
    );
    paint_stroke(
        pixels,
        alpha_buf,
        cw,
        ch,
        cx + half_len,
        cy - half_len,
        cx - half_len,
        cy + half_len,
        half_thick * 0.5,
        color,
    );
}

/// Birincil eylem butonu için keskin vektörel `>` başlatma işareti.
#[allow(clippy::too_many_arguments)]
fn paint_play_chevron(
    pixels: &mut [u8],
    alpha_buf: &mut [u8],
    cw: usize,
    ch: usize,
    cx: f32,
    cy: f32,
    size: f32,
    thick: f32,
    color: (u8, u8, u8),
) {
    let r = thick * 0.5;
    paint_stroke(
        pixels,
        alpha_buf,
        cw,
        ch,
        cx - size * 0.45,
        cy - size,
        cx + size * 0.65,
        cy,
        r,
        color,
    );
    paint_stroke(
        pixels,
        alpha_buf,
        cw,
        ch,
        cx + size * 0.65,
        cy,
        cx - size * 0.45,
        cy + size,
        r,
        color,
    );
}

/// GitHub butonu için keskin vektörel `↗` dış bağlantı oku.
#[allow(clippy::too_many_arguments)]
fn paint_external_arrow(
    pixels: &mut [u8],
    alpha_buf: &mut [u8],
    cw: usize,
    ch: usize,
    cx: f32,
    cy: f32,
    size: f32,
    thick: f32,
    color: (u8, u8, u8),
) {
    let r = thick * 0.5;
    let x0 = cx - size;
    let y0 = cy + size;
    let x1 = cx + size;
    let y1 = cy - size;
    paint_stroke(pixels, alpha_buf, cw, ch, x0, y0, x1, y1, r, color);
    paint_stroke(pixels, alpha_buf, cw, ch, x1 - size * 1.15, y1, x1, y1, r, color);
    paint_stroke(pixels, alpha_buf, cw, ch, x1, y1, x1, y1 + size * 1.15, r, color);
}

#[allow(clippy::too_many_arguments)]
fn paint_stroke(
    pixels: &mut [u8],
    alpha_buf: &mut [u8],
    cw: usize,
    ch: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
    color: (u8, u8, u8),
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
            let cov = (0.5 - d).clamp(0.0, 1.0);
            let idx = row + x;
            let p = idx * 4;
            pixels[p] = blend_u8(pixels[p], color.2, cov);
            pixels[p + 1] = blend_u8(pixels[p + 1], color.1, cov);
            pixels[p + 2] = blend_u8(pixels[p + 2], color.0, cov);
            alpha_buf[idx] = alpha_buf[idx].max((cov * 255.0).round() as u8);
        }
    }
}

fn finalize_premultiplied(pixels: &mut [u8], alpha_buf: &[u8]) {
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

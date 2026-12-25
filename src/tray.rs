//! Sistem tepsisi simgesi ve menüsü.
//!
//! Simge, harici bir `.ico` dosyasına ihtiyaç duymamak için kod içinde
//! üretilir: mavi yuvarlak kare üzerinde üç beyaz "katman" çizgisi.

use anyhow::{Context, Result};
use tray_icon::menu::{CheckMenuItem, Menu, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

const ICON_SIZE: u32 = 32;

pub struct Tray {
    icon: TrayIcon,
    pub open_panel_id: MenuId,
    pub translate_id: MenuId,
    pub hide_id: MenuId,
    pub auto_refresh_item: CheckMenuItem,
    pub auto_refresh_id: MenuId,
    pub install_components_id: MenuId,
    pub download_model_id: MenuId,
    pub quit_id: MenuId,
}

impl Tray {
    pub fn new(auto_refresh_checked: bool, hotkey_label: &str) -> Result<Self> {
        let open_panel = MenuItem::new("Katman Panelini Aç", true, None);
        let translate = MenuItem::new(format!("Ekranı çevir\t{hotkey_label}"), true, None);
        let hide = MenuItem::new("Katmanı gizle\tEsc", true, None);
        let auto_refresh = CheckMenuItem::new(
            "Otomatik Yenileme (Kaydırma / Tıklama)",
            true,
            auto_refresh_checked,
            None,
        );
        let install_components = MenuItem::new("Eksik Bileşenleri Kur (OCR)", true, None);
        let download_model = MenuItem::new("Gelişmiş Çeviri Modelini İndir (~340 MB)", true, None);
        let quit = MenuItem::new("Çıkış", true, None);

        let menu = Menu::new();
        menu.append(&open_panel)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&translate)?;
        menu.append(&hide)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&auto_refresh)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&install_components)?;
        menu.append(&download_model)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&quit)?;

        let icon = Icon::from_rgba(icon_rgba(), ICON_SIZE, ICON_SIZE)
            .context("Tepsi simgesi oluşturulamadı")?;

        let tray = TrayIconBuilder::new()
            .with_tooltip(tooltip_text(crate::models::is_model_installed(), hotkey_label))
            .with_icon(icon)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .context("Sistem tepsisi simgesi oluşturulamadı")?;

        let auto_refresh_id = auto_refresh.id().clone();
        Ok(Self {
            icon: tray,
            open_panel_id: open_panel.id().clone(),
            translate_id: translate.id().clone(),
            hide_id: hide.id().clone(),
            auto_refresh_item: auto_refresh,
            auto_refresh_id,
            install_components_id: install_components.id().clone(),
            download_model_id: download_model.id().clone(),
            quit_id: quit.id().clone(),
        })
    }

    pub fn is_auto_refresh_enabled(&self) -> bool {
        self.auto_refresh_item.is_checked()
    }

    pub fn set_auto_refresh_checked(&self, checked: bool) {
        self.auto_refresh_item.set_checked(checked);
    }

    /// Tepsi ipucunu aktif çeviri motoruna ve kısayola göre günceller.
    pub fn refresh_status(&self, nmt_installed: bool, hotkey_label: &str) {
        let _ = self
            .icon
            .set_tooltip(Some(tooltip_text(nmt_installed, hotkey_label)));
    }
}

fn tooltip_text(nmt_installed: bool, hotkey_label: &str) -> String {
    let mode = if nmt_installed {
        "ONNX NMT + Sözlük"
    } else {
        "Sözlük"
    };
    format!(
        "Katman {} [{}] — {}: çevir, Esc: gizle",
        env!("CARGO_PKG_VERSION"),
        mode,
        hotkey_label
    )
}

/// 32×32 RGBA simge pikselleri.
fn icon_rgba() -> Vec<u8> {
    let s = ICON_SIZE as i32;
    let radius = 7;
    // (y başlangıç, x başlangıç, x bitiş): yukarıdan aşağıya daralan katmanlar
    let bars = [(8, 6, 26), (14, 9, 23), (20, 12, 20)];
    let mut px = vec![0u8; (s * s * 4) as usize];

    for y in 0..s {
        for x in 0..s {
            if !in_rounded_square(x, y, s, radius) {
                continue;
            }
            let on_bar = bars
                .iter()
                .any(|&(by, bx0, bx1)| (by..by + 4).contains(&y) && (bx0..bx1).contains(&x));
            let color = if on_bar { [255, 255, 255, 255] } else { [37, 99, 235, 255] };
            let i = ((y * s + x) * 4) as usize;
            px[i..i + 4].copy_from_slice(&color);
        }
    }
    px
}

fn in_rounded_square(x: i32, y: i32, size: i32, r: i32) -> bool {
    let dx = if x < r { r - x } else if x >= size - r { x - (size - r - 1) } else { 0 };
    let dy = if y < r { r - y } else if y >= size - r { y - (size - r - 1) } else { 0 };
    dx * dx + dy * dy <= r * r
}

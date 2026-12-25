//! Taşınabilir (portable) kullanıcı ayarları (`katman_config.json`).
//!
//! Dosya `.exe`'nin hemen yanında saklanır; klasör başka bir bilgisayara
//! taşındığında tüm ayarlar (kısayol, otomatik yenileme, overlay opaklığı ve
//! minimum yazı boyutu) olduğu gibi korunur.

use std::fs;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use serde::{Deserialize, Serialize};

pub const MIN_OVERLAY_ALPHA: u8 = 165;
pub const MAX_OVERLAY_ALPHA: u8 = 255;
pub const DEFAULT_OVERLAY_ALPHA: u8 = 248;

pub const MIN_FONT_PX_LIMIT: u8 = 11;
pub const MAX_FONT_PX_LIMIT: u8 = 24;
pub const DEFAULT_MIN_FONT_PX: u8 = 14;

pub const DEFAULT_HOTKEY: &str = "Ctrl+Alt+T";

/// `katman_config.json` şeması. Eksik alanlar otomatik olarak varsayılanla dolar.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Config {
    pub hotkey: String,
    pub auto_refresh: bool,
    pub overlay_alpha: u8,
    pub min_font_px: u8,
    pub onboarding_shown: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: DEFAULT_HOTKEY.to_owned(),
            auto_refresh: true,
            overlay_alpha: DEFAULT_OVERLAY_ALPHA,
            min_font_px: DEFAULT_MIN_FONT_PX,
            onboarding_shown: false,
        }
    }
}

impl Config {
    /// `.exe` yanındaki `katman_config.json` yolunu döndürür.
    pub fn file_path() -> PathBuf {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("katman_config.json")))
            .unwrap_or_else(|| PathBuf::from("katman_config.json"))
    }

    /// Diskten ayarları yükler; dosya yoksa veya bozuksa güvenli varsayılanları döner.
    pub fn load() -> Self {
        let path = Self::file_path();
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self::default();
        };
        let mut cfg: Self = serde_json::from_str(&raw).unwrap_or_default();
        cfg.sanitize();
        cfg
    }

    /// Ayarları okunaklı JSON biçiminde `.exe` yanına kaydeder.
    pub fn save(&self) -> Result<()> {
        let path = Self::file_path();
        let json = serde_json::to_string_pretty(self).context("Ayarlar JSON'a dönüştürülemedi")?;
        fs::write(&path, json)
            .with_context(|| format!("Ayarlar dosyaya yazılamadı: {}", path.display()))
    }

    /// Değerleri güvenli aralıklara sıkıştırır.
    pub fn sanitize(&mut self) {
        self.overlay_alpha = self.overlay_alpha.clamp(MIN_OVERLAY_ALPHA, MAX_OVERLAY_ALPHA);
        self.min_font_px = self.min_font_px.clamp(MIN_FONT_PX_LIMIT, MAX_FONT_PX_LIMIT);
        if parse_hotkey(&self.hotkey).is_err() {
            self.hotkey = DEFAULT_HOTKEY.to_owned();
        }
    }

    pub fn parsed_hotkey(&self) -> HotKey {
        parse_hotkey(&self.hotkey)
            .unwrap_or_else(|_| HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyT))
    }

    pub fn overlay_style(&self) -> crate::overlay::OverlayStyle {
        crate::overlay::OverlayStyle {
            box_alpha: self.overlay_alpha,
            min_font_px: self.min_font_px,
        }
    }
}

/// `"Ctrl+Alt+T"`, `"Ctrl+Shift+Y"`, `"F9"` gibi bir metni `HotKey`'e çevirir.
pub fn parse_hotkey(spec: &str) -> Result<HotKey> {
    let mut mods = Modifiers::empty();
    let mut key_code: Option<Code> = None;

    for part in spec.split('+').map(str::trim).filter(|s| !s.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= Modifiers::CONTROL,
            "alt" => mods |= Modifiers::ALT,
            "shift" => mods |= Modifiers::SHIFT,
            "win" | "super" | "meta" => mods |= Modifiers::SUPER,
            other => {
                if key_code.is_some() {
                    bail!("Kısayolda birden fazla ana tuş olamaz: {spec}");
                }
                key_code = Some(
                    parse_key_code(other)
                        .with_context(|| format!("Desteklenmeyen kısayol tuşu: '{part}'"))?,
                );
            }
        }
    }

    let code = key_code.context("Kısayolda geçerli bir ana tuş bulunamadı")?;
    let mods_opt = (!mods.is_empty()).then_some(mods);
    Ok(HotKey::new(mods_opt, code))
}

/// Win32 sanal tuş kodu (`WM_KEYDOWN` `wparam`) + değiştirici durumundan
/// standart kısayol metni üretir (ör. `"Ctrl+Shift+T"`).
pub fn vk_to_hotkey_string(vk: u32, ctrl: bool, alt: bool, shift: bool) -> Option<String> {
    let key_name: String = match vk {
        0x41..=0x5A => ((vk as u8) as char).to_string(),             // A..Z
        0x30..=0x39 => ((vk as u8) as char).to_string(),             // 0..9
        0x70..=0x7B => format!("F{}", vk - 0x6F),                    // F1..F12
        _ => return None,
    };

    // Tek başına harf/rakam kısayolu kullanıcı yazmasını engeller; en az bir değiştirici veya F-tuşu iste.
    let is_f_key = (0x70..=0x7B).contains(&vk);
    if !is_f_key && !ctrl && !alt {
        return None;
    }

    let mut parts: Vec<&str> = Vec::with_capacity(4);
    if ctrl {
        parts.push("Ctrl");
    }
    if alt {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    parts.push(&key_name);
    Some(parts.join("+"))
}

fn parse_key_code(s: &str) -> Result<Code> {
    let code = match s {
        "a" => Code::KeyA,
        "b" => Code::KeyB,
        "c" => Code::KeyC,
        "d" => Code::KeyD,
        "e" => Code::KeyE,
        "f" => Code::KeyF,
        "g" => Code::KeyG,
        "h" => Code::KeyH,
        "i" => Code::KeyI,
        "j" => Code::KeyJ,
        "k" => Code::KeyK,
        "l" => Code::KeyL,
        "m" => Code::KeyM,
        "n" => Code::KeyN,
        "o" => Code::KeyO,
        "p" => Code::KeyP,
        "q" => Code::KeyQ,
        "r" => Code::KeyR,
        "s" => Code::KeyS,
        "t" => Code::KeyT,
        "u" => Code::KeyU,
        "v" => Code::KeyV,
        "w" => Code::KeyW,
        "x" => Code::KeyX,
        "y" => Code::KeyY,
        "z" => Code::KeyZ,
        "0" => Code::Digit0,
        "1" => Code::Digit1,
        "2" => Code::Digit2,
        "3" => Code::Digit3,
        "4" => Code::Digit4,
        "5" => Code::Digit5,
        "6" => Code::Digit6,
        "7" => Code::Digit7,
        "8" => Code::Digit8,
        "9" => Code::Digit9,
        "f1" => Code::F1,
        "f2" => Code::F2,
        "f3" => Code::F3,
        "f4" => Code::F4,
        "f5" => Code::F5,
        "f6" => Code::F6,
        "f7" => Code::F7,
        "f8" => Code::F8,
        "f9" => Code::F9,
        "f10" => Code::F10,
        "f11" => Code::F11,
        "f12" => Code::F12,
        _ => bail!("Bilinmeyen tuş: {s}"),
    };
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_roundtrip() {
        let cfg = Config::default();
        let json = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(cfg, back);
    }

    #[test]
    fn hotkey_parsing_and_formatting() {
        assert!(parse_hotkey("Ctrl+Alt+T").is_ok());
        assert!(parse_hotkey("Ctrl+Shift+Q").is_ok());
        assert!(parse_hotkey("F9").is_ok());
        assert!(parse_hotkey("Ctrl+").is_err());

        assert_eq!(
            vk_to_hotkey_string(b'T' as u32, true, true, false).as_deref(),
            Some("Ctrl+Alt+T")
        );
        assert_eq!(vk_to_hotkey_string(b'A' as u32, false, false, false), None);
        assert_eq!(
            vk_to_hotkey_string(0x78, false, false, false).as_deref(),
            Some("F9")
        );
    }
}

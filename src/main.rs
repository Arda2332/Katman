//! # Katman
//!
//! Windows 11 için ultra hafif, %100 yerel (offline), tıklamaları arkaya
//! geçiren (click-through) anlık ekran çeviri katmanı.
//!
//! Aşama 1: Proje iskeleti. Çekirdek modüller (`capture`, `ocr`,
//! `translator`, `overlay`) Aşama 2'de eklenecek.

// Release derlemesinde konsol penceresi açılmasın (tepside sessizce çalışır).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> anyhow::Result<()> {
    println!("Katman v{} — iskelet hazır.", env!("CARGO_PKG_VERSION"));
    Ok(())
}

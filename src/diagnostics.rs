//! Çökme günlüğü (`katman_crash.log`) ve uçtan uca öz-test (`--self-test`).
//!
//! - [`install_panic_hook`]: Hem ana iş parçacığında hem işçi/ONNX iş
//!   parçacıklarında oluşan tüm panic'leri `.exe` yanındaki `katman_crash.log`
//!   dosyasına zaman damgası ve backtrace ile yazar.
//! - [`log_error`]: Yakalanan `Err` durumlarını da aynı dosyaya ekler.
//! - [`run_self_test`]: `Ctrl + Alt + T` akışının tamamını
//!   (`OCR kontrol -> ekran yakalama -> OCR -> çevirmen (sözlük + ONNX) -> overlay`)
//!   komut satırından çalıştırıp adım adım raporlar.

use std::backtrace::Backtrace;
use std::fs::OpenOptions;
use std::io::Write;
use std::panic::PanicHookInfo;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_SINGLETHREADED};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

use crate::capture;
use crate::models;
use crate::ocr::OcrReader;
use crate::overlay::{Overlay, OverlayBlock};
use crate::pipeline::OCR_LANGUAGE;
use crate::setup;
use crate::translator::{self, TranslationOrigin};

/// `.exe` yanındaki `katman_crash.log` yolunu döndürür.
pub fn crash_log_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("katman_crash.log")))
        .unwrap_or_else(|| PathBuf::from("katman_crash.log"))
}

/// Tüm iş parçacıkları için global panic kancasını kurar.
pub fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info: &PanicHookInfo<'_>| {
        write_panic_report(info);
        default_hook(info);
    }));
}

fn write_panic_report(info: &PanicHookInfo<'_>) {
    let thread_name = std::thread::current()
        .name()
        .unwrap_or("<unnamed>")
        .to_owned();
    let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic payload>".to_owned()
    };
    let location = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_else(|| "<unknown location>".to_owned());
    let bt = Backtrace::force_capture();

    let entry = format!(
        "=== PANIC [unix={}] thread='{}' ===\nLocation: {}\nMessage: {}\nBacktrace:\n{}\n\n",
        unix_seconds(),
        thread_name,
        location,
        payload,
        bt
    );
    append_log(&entry);
}

/// Yakalanan bir hatayı zaman damgası ve tam hata zinciriyle `katman_crash.log`'a ekler.
pub fn log_error(context: &str, err: &anyhow::Error) {
    let thread_name = std::thread::current()
        .name()
        .unwrap_or("<unnamed>")
        .to_owned();
    let entry = format!(
        "=== ERROR [unix={}] thread='{}' context='{}' ===\n{:#}\n\n",
        unix_seconds(),
        thread_name,
        context,
        err
    );
    append_log(&entry);
}

fn append_log(text: &str) {
    let path = crash_log_path();
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(text.as_bytes());
        let _ = file.flush();
    }
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `katman.exe --self-test`: kısayol tetiklendiğinde çalışan tüm hattı adım
/// adım doğrular ve her aşamayı konsola + hata halinde `katman_crash.log`'a yazar.
pub fn run_self_test() -> Result<()> {
    eprintln!("[self-test] Başlatılıyor (log: {})", crash_log_path().display());

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = RoInitialize(RO_INIT_SINGLETHREADED);
    }

    // 1. OCR dil paketi kontrolü (ana UI STA iş parçacığında — gerçek akışla birebir)
    let ocr_ready = setup::is_ocr_ready(OCR_LANGUAGE);
    eprintln!("[self-test] 1/5 OCR ({OCR_LANGUAGE}) hazır mı: {ocr_ready}");

    // 2. Ekran yakalama
    let t0 = Instant::now();
    let area = capture::active_monitor_rect().context("active_monitor_rect başarısız")?;
    let frame = capture::capture(area).context("capture başarısız")?;
    eprintln!(
        "[self-test] 2/5 Ekran yakalandı: {}x{} @ ({},{}) — {} KB ({} ms)",
        area.width,
        area.height,
        area.x,
        area.y,
        frame.pixels.len() / 1024,
        t0.elapsed().as_millis()
    );

    // 3. OCR (WinRT MTA işçi iş parçacığında — gerçek pipeline::spawn ile birebir)
    let mut ocr_lines = Vec::new();
    if ocr_ready {
        let t_ocr = Instant::now();
        ocr_lines = std::thread::spawn(move || -> Result<Vec<crate::ocr::TextBlock>> {
            let reader = OcrReader::new(OCR_LANGUAGE).context("OcrReader::new başarısız")?;
            reader.recognize(&frame).context("OCR recognize başarısız")
        })
        .join()
        .map_err(|_| anyhow::anyhow!("OCR işçi iş parçacığı panic attı"))??;
        eprintln!(
            "[self-test] 3/5 OCR tamamlandı: {} satır ({} ms)",
            ocr_lines.len(),
            t_ocr.elapsed().as_millis()
        );
    } else {
        drop(frame);
        eprintln!("[self-test] 3/5 OCR atlandı ({OCR_LANGUAGE} yüklü değil)");
    }

    // 4. Çevirmen (sözlük + yüklüyse ONNX NMT)
    let model_installed = models::is_model_installed();
    eprintln!(
        "[self-test] 4/5 Model yüklü mü: {model_installed} (klasör: {})",
        models::model_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "?".into())
    );
    let t_tr = Instant::now();
    let mut tr = translator::default_translator();
    eprintln!(
        "[self-test]     Çevirmen yüklendi: '{}' ({} ms)",
        tr.name(),
        t_tr.elapsed().as_millis()
    );

    let samples = [
        "Save Changes",
        "Layer 1",
        "The quick brown fox jumps over the lazy dog.",
        "Press Save to keep your important document safe.",
    ];
    for s in samples {
        let ts = Instant::now();
        let out = tr.translate_with_origin(s);
        eprintln!(
            "[self-test]     '{s}' -> {:?} ({} ms)",
            out,
            ts.elapsed().as_millis()
        );
    }

    let total_ocr = ocr_lines.len();
    let mut dict_count = 0usize;
    let mut nmt_count = 0usize;
    let mut cache_count = 0usize;
    let mut skipped: Vec<String> = Vec::new();
    let mut blocks: Vec<OverlayBlock> = Vec::with_capacity(total_ocr);

    let t_lines = Instant::now();
    for line in ocr_lines {
        match tr.translate_with_origin(&line.text) {
            Some((text, origin)) => {
                match origin {
                    TranslationOrigin::Dictionary => dict_count += 1,
                    TranslationOrigin::Nmt => nmt_count += 1,
                    TranslationOrigin::Cache => cache_count += 1,
                }
                blocks.push(OverlayBlock { rect: line.rect, text });
            }
            None => skipped.push(line.text),
        }
    }
    let translated_total = dict_count + nmt_count + cache_count;
    eprintln!(
        "[self-test]     Satır istatistikleri ({} ms): OCR={total_ocr}, Çevrilen={translated_total} \
         (Sözlük={dict_count}, ONNX-NMT={nmt_count}, Önbellek={cache_count}), Atlanan={}",
        t_lines.elapsed().as_millis(),
        skipped.len()
    );
    if !skipped.is_empty() {
        eprintln!("[self-test]     Örnek atlanan satırlar (ilk 10):");
        for s in skipped.iter().take(10) {
            eprintln!("[self-test]       - {s}");
        }
    }

    if blocks.is_empty() {
        blocks.push(OverlayBlock {
            rect: capture::ScreenRect {
                x: 40,
                y: 40,
                width: 240,
                height: 32,
            },
            text: "Katman öz-test başarılı".into(),
        });
    }

    // 5. Overlay çizimi ve temizliği
    let t_ov = Instant::now();
    let cfg = crate::config::Config::load();
    let mut overlay = Overlay::new().context("Overlay::new başarısız")?;
    overlay
        .show(area, &blocks, cfg.overlay_style())
        .context("Overlay::show başarısız")?;
    overlay.hide().context("Overlay::hide başarısız")?;
    eprintln!(
        "[self-test] 5/5 Overlay çizim+gizleme başarılı ({} kutu, {} ms)",
        blocks.len(),
        t_ov.elapsed().as_millis()
    );

    eprintln!("[self-test] TAMAMLANDI: Tüm aşamalar hatasız geçti.");
    Ok(())
}

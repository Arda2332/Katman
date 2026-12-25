//! İşlem hattı: yakala → OCR → çevir.
//!
//! Kullanıcı arayüzünü (mesaj döngüsünü) dondurmamak için ayrı bir işçi iş
//! parçacığında çalışır. Bittiğinde sonucu kanala yazar ve overlay penceresine
//! `WM_KATMAN_JOB_DONE` göndererek ana döngüyü uyandırır.

use std::ffi::c_void;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::capture::{self, ScreenRect};
use crate::ocr::OcrReader;
use crate::overlay::{OverlayBlock, WM_KATMAN_JOB_DONE};
use crate::translator::Translator;

/// OCR kaynak dili. (V2: yapılandırılabilir olacak.)
pub const OCR_LANGUAGE: &str = "en-US";

/// İşçiye verilen iş.
pub struct Job {
    pub generation: u64,
    pub area: ScreenRect,
    pub translator: Box<dyn Translator>,
    /// Overlay yakalamadan hariç tutulamıyorsa, gizlendikten sonra DWM'nin
    /// ekranı yenilemesi için kısa bir bekleme yapılır.
    pub settle_before_capture: bool,
}

/// İşçinin geri döndürdüğü sonuç. Çevirmen (ve önbelleği) sahipliğiyle geri verilir.
pub struct JobResult {
    pub generation: u64,
    pub area: ScreenRect,
    pub translator: Box<dyn Translator>,
    pub outcome: Result<Output>,
    pub elapsed: Duration,
}

pub struct Output {
    pub blocks: Vec<OverlayBlock>,
    /// OCR'ın bulduğu toplam satır sayısı (çevrilemeyenler dahil).
    pub lines_seen: usize,
}

/// İşi arka planda başlatır.
pub fn spawn(job: Job, results: Sender<JobResult>, notify_hwnd: isize) -> Result<()> {
    thread::Builder::new()
        .name("katman-pipeline".into())
        .spawn(move || {
            // WinRT (Windows.Media.Ocr) için bu iş parçacığında apartman başlat.
            let ro_initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();

            let Job { generation, area, mut translator, settle_before_capture } = job;
            let started = Instant::now();
            if settle_before_capture {
                thread::sleep(Duration::from_millis(60));
            }
            let outcome = run(area, translator.as_mut());
            let elapsed = started.elapsed();

            if ro_initialized {
                // Tüm WinRT nesneleri `run` içinde düşürüldü.
                unsafe { RoUninitialize() };
            }

            let _ = results.send(JobResult { generation, area, translator, outcome, elapsed });
            unsafe {
                let _ = PostMessageW(
                    HWND(notify_hwnd as *mut c_void),
                    WM_KATMAN_JOB_DONE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        })
        .context("İşçi iş parçacığı başlatılamadı")?;
    Ok(())
}

fn run(area: ScreenRect, translator: &mut dyn Translator) -> Result<Output> {
    let frame = capture::capture(area)?;
    let reader = OcrReader::new(OCR_LANGUAGE)?;
    let lines = reader.recognize(&frame)?;
    drop(frame); // büyük piksel tamponunu hemen bırak

    let lines_seen = lines.len();
    let blocks = lines
        .into_iter()
        .filter_map(|line| {
            translator
                .translate(&line.text)
                .map(|text| OverlayBlock { rect: line.rect, text })
        })
        .collect();

    Ok(Output { blocks, lines_seen })
}

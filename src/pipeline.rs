//! İşlem hattı: yakala → OCR → çevir.
//!
//! Kullanıcı arayüzünü (mesaj döngüsünü) dondurmamak için ayrı bir işçi iş
//! parçacığında çalışır. Bittiğinde sonucu kanala yazar ve overlay penceresine
//! `WM_KATMAN_JOB_DONE` göndererek ana döngüyü uyandırır.

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::capture::{self, ScreenRect};
use crate::ocr::{self, OcrReader};
use crate::overlay::{OverlayBlock, WM_KATMAN_JOB_DONE};
use crate::translator::{self, Translator};

/// OCR kaynak dili. (V2: yapılandırılabilir olacak.)
pub const OCR_LANGUAGE: &str = "en-US";

/// İşçiye verilen iş.
pub struct Job {
    pub generation: u64,
    pub area: ScreenRect,
    /// `None` ise işçi iş parçacığında `default_translator()` yüklenir
    /// (ONNX model yüklemesi UI döngüsünü hiç bloklamaz).
    pub translator: Option<Box<dyn Translator>>,
    /// Overlay yakalamadan hariç tutulamıyorsa, gizlendikten sonra DWM'nin
    /// ekranı yenilemesi için kısa bir bekleme yapılır.
    pub settle_before_capture: bool,
    /// Tıklama sonrası boş tıklama koruması: yeni karenin parmak izi bununla
    /// aynıysa OCR ve çeviri tamamen atlanır.
    pub skip_if_fingerprint: Option<u64>,
}

/// İşçinin geri döndürdüğü sonuç. Çevirmen (ve önbelleği) sahipliğiyle geri verilir.
pub struct JobResult {
    pub generation: u64,
    pub area: ScreenRect,
    pub translator: Box<dyn Translator>,
    pub outcome: Result<Output>,
    pub elapsed: Duration,
}

pub enum Output {
    /// Ekran içeriği önceki kareyle aynı: OCR/çeviri atlandı, mevcut overlay korunur.
    Unchanged,
    /// Yeni kare işlendi ve çeviri kutuları üretildi.
    Translated {
        blocks: Vec<OverlayBlock>,
        /// OCR'ın bulduğu toplam satır sayısı (çevrilemeyenler dahil).
        lines_seen: usize,
        /// Yeni karenin hızlı piksel parmak izi.
        fingerprint: u64,
    },
}

/// İşi arka planda başlatır.
pub fn spawn(job: Job, results: Sender<JobResult>, notify_hwnd: isize) -> Result<()> {
    thread::Builder::new()
        .name("katman-pipeline".into())
        .spawn(move || {
            ocr::ensure_winrt_initialized();

            let Job {
                generation,
                area,
                translator,
                settle_before_capture,
                skip_if_fingerprint,
            } = job;
            let started = Instant::now();
            let mut translator = match catch_unwind(AssertUnwindSafe(|| {
                translator.unwrap_or_else(translator::default_translator)
            })) {
                Ok(t) => t,
                Err(_) => {
                    // ONNX yüklemesi beklenmedik panic atarsa güvenli sözlüğe düş.
                    Box::new(translator::DictionaryTranslator::embedded())
                }
            };
            if settle_before_capture {
                thread::sleep(Duration::from_millis(60));
            }
            let outcome = match catch_unwind(AssertUnwindSafe(|| {
                run(area, translator.as_mut(), skip_if_fingerprint)
            })) {
                Ok(res) => res,
                Err(_) => Err(anyhow!(
                    "Çeviri iş parçacığında beklenmedik panic oluştu (ayrıntılar katman_crash.log dosyasında)."
                )),
            };
            let elapsed = started.elapsed();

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

fn run(
    area: ScreenRect,
    translator: &mut dyn Translator,
    skip_if_fingerprint: Option<u64>,
) -> Result<Output> {
    let frame = capture::capture(area)?;
    let fingerprint = frame.fingerprint();
    if skip_if_fingerprint == Some(fingerprint) {
        return Ok(Output::Unchanged);
    }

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

    Ok(Output::Translated {
        blocks,
        lines_seen,
        fingerprint,
    })
}

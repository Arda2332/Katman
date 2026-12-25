//! # Katman
//!
//! Windows 11 için ultra hafif, %100 yerel (offline), tıklamaları arkaya
//! geçiren (click-through) anlık ekran çeviri katmanı.
//!
//! Akış:
//! ```text
//! Ctrl+Alt+T ─► capture ─► ocr ─► translator ─► overlay
//! Esc ────────► overlay gizlenir, tamponlar ve önbellek serbest bırakılır
//! ```
//!
//! Ana iş parçacığı yalnızca Win32 mesaj döngüsünü çalıştırır (tepsi, kısayollar,
//! overlay). Ağır iş (yakalama + OCR + çeviri) kısa ömürlü bir işçi iş
//! parçacığında yapılır; boştayken uygulama hiçbir şey hesaplamaz.

// Release derlemesinde konsol penceresi açılmasın (tepside sessizce çalışır).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// Yalnızca debug derlemelerinde konsola yazan basit günlük makrosu.
macro_rules! log {
    ($($arg:tt)*) => {
        if cfg!(debug_assertions) {
            eprintln!("[katman] {}", format_args!($($arg)*));
        }
    };
}

mod capture;
mod gdi;
mod ocr;
mod overlay;
mod pipeline;
mod setup;
mod translator;
mod tray;

use std::sync::mpsc::{self, Receiver, Sender};

use anyhow::{bail, Context, Result};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tray_icon::menu::MenuEvent;
use tray_icon::TrayIconEvent;
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{GetLastError, BOOL, ERROR_ALREADY_EXISTS, HWND};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, SetProcessWorkingSetSize};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MessageBoxW, TranslateMessage, MB_ICONERROR,
    MB_ICONINFORMATION, MB_OK, MSG,
};

use overlay::Overlay;
use pipeline::{Job, JobResult};
use translator::Translator;

fn main() {
    if let Err(err) = run() {
        log!("ölümcül hata: {err:#}");
        show_message(&format!("{err:#}"), true);
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    // Koordinatların fiziksel piksel olması için (çoklu monitör / %125-%150 ölçek).
    // Pencere oluşturulmadan önce çağrılmalı.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    if !acquire_single_instance()? {
        show_message("Katman zaten çalışıyor (sistem tepsisine bakın).", false);
        return Ok(());
    }

    let mut app = App::new()?;
    // İlk açılışta en-US OCR paketi yoksa kullanıcıya tek tıkla kurulum öner.
    setup::ensure_ocr_interactive(pipeline::OCR_LANGUAGE, false);
    log!("hazır — Ctrl+Alt+T ile çevir, Esc ile gizle");
    app.run_message_loop()
}

/// Uygulama durumu. Yalnızca ana (UI) iş parçacığında yaşar.
struct App {
    overlay: Overlay,
    tray: tray::Tray,
    hotkeys: GlobalHotKeyManager,
    hk_translate: HotKey,
    hk_dismiss: HotKey,
    dismiss_registered: bool,
    /// Boştayken `None`: Esc sonrası sözlük ve önbellek bellekten atılır.
    translator: Option<Box<dyn Translator>>,
    job_running: bool,
    /// Her yeni iş / iptal ile artar; eski (iptal edilmiş) sonuçlar yok sayılır.
    generation: u64,
    job_tx: Sender<JobResult>,
    job_rx: Receiver<JobResult>,
    quit: bool,
}

impl App {
    fn new() -> Result<Self> {
        let overlay = Overlay::new()?;
        let tray = tray::Tray::new()?;

        let hotkeys = GlobalHotKeyManager::new().context("Global kısayol yöneticisi başlatılamadı")?;
        let hk_translate = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyT);
        // Esc yalnızca overlay görünürken kaydedilir; aksi halde diğer
        // uygulamaların Esc tuşunu çalardık.
        let hk_dismiss = HotKey::new(None, Code::Escape);
        hotkeys.register(hk_translate).context(
            "Ctrl+Alt+T kısayolu kaydedilemedi. Başka bir uygulama bu kısayolu kullanıyor olabilir.",
        )?;

        let (job_tx, job_rx) = mpsc::channel();

        Ok(Self {
            overlay,
            tray,
            hotkeys,
            hk_translate,
            hk_dismiss,
            dismiss_registered: false,
            translator: None,
            job_running: false,
            generation: 0,
            job_tx,
            job_rx,
            quit: false,
        })
    }

    fn run_message_loop(&mut self) -> Result<()> {
        let mut msg = MSG::default();
        loop {
            // Mesaj gelene kadar iş parçacığı uyur: boştayken ~%0 CPU.
            let status = unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) };
            match status.0 {
                0 => break, // WM_QUIT
                -1 => bail!("Mesaj döngüsü hatası (GetMessageW)"),
                _ => {}
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            self.pump_events();
            if self.quit {
                break;
            }
        }
        log!("çıkılıyor");
        Ok(())
    }

    /// Kısayol, tepsi ve işçi kanallarını boşaltır.
    fn pump_events(&mut self) {
        while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
            if event.state != HotKeyState::Pressed {
                continue;
            }
            if event.id == self.hk_translate.id() {
                self.start_translation();
            } else if event.id == self.hk_dismiss.id() {
                self.dismiss();
            }
        }

        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == self.tray.translate_id {
                self.start_translation();
            } else if event.id == self.tray.hide_id {
                self.dismiss();
            } else if event.id == self.tray.install_components_id {
                setup::ensure_ocr_interactive(pipeline::OCR_LANGUAGE, true);
            } else if event.id == self.tray.quit_id {
                self.quit = true;
            }
        }

        // Tepsi fare olaylarını kullanmıyoruz ama kanalın büyümemesi için boşaltıyoruz.
        while TrayIconEvent::receiver().try_recv().is_ok() {}

        while let Ok(result) = self.job_rx.try_recv() {
            self.finish_translation(result);
        }
    }

    /// Ctrl+Alt+T: aktif monitörü yakala, oku, çevir (arka planda).
    fn start_translation(&mut self) {
        if self.job_running {
            log!("önceki çeviri sürüyor, istek yok sayıldı");
            return;
        }

        if !setup::is_ocr_ready(pipeline::OCR_LANGUAGE) {
            setup::ensure_ocr_interactive(pipeline::OCR_LANGUAGE, false);
            return;
        }

        let area = match capture::active_monitor_rect() {
            Ok(area) => area,
            Err(err) => {
                show_message(&format!("{err:#}"), true);
                return;
            }
        };

        // Overlay yakalamadan hariç tutulamıyorsa (eski Windows), önce gizle.
        let settle_before_capture = self.overlay.is_visible() && !self.overlay.excluded_from_capture();
        if settle_before_capture {
            if let Err(err) = self.overlay.hide() {
                log!("overlay gizlenemedi: {err:#}");
            }
        }

        let translator = self.translator.take().unwrap_or_else(|| {
            let t = translator::default_translator();
            log!("çevirmen yüklendi: {}", t.name());
            t
        });

        self.generation += 1;
        let job = Job {
            generation: self.generation,
            area,
            translator,
            settle_before_capture,
        };
        match pipeline::spawn(job, self.job_tx.clone(), self.overlay.notify_handle()) {
            Ok(()) => self.job_running = true,
            Err(err) => show_message(&format!("{err:#}"), true),
        }
    }

    fn finish_translation(&mut self, result: JobResult) {
        self.job_running = false;
        let JobResult { generation, area, translator, outcome, elapsed } = result;

        if generation != self.generation {
            // Kullanıcı bu sırada Esc'ye bastı: sonucu ve çevirmeni at.
            log!("iptal edilmiş sonuç yok sayıldı");
            trim_working_set();
            return;
        }
        self.translator = Some(translator);

        match outcome {
            Ok(output) => {
                log!(
                    "{} satır okundu, {} çevrildi ({} ms)",
                    output.lines_seen,
                    output.blocks.len(),
                    elapsed.as_millis()
                );
                if output.blocks.is_empty() {
                    if let Err(err) = self.overlay.hide() {
                        log!("overlay gizlenemedi: {err:#}");
                    }
                    self.set_dismiss_hotkey(false);
                    return;
                }
                match self.overlay.show(area, &output.blocks) {
                    Ok(()) => self.set_dismiss_hotkey(true),
                    Err(err) => show_message(&format!("{err:#}"), true),
                }
            }
            Err(err) => {
                self.dismiss();
                show_message(&format!("{err:#}"), true);
            }
        }
    }

    /// Esc: overlay'i gizle, bekleyen işi iptal et, belleği temizle.
    fn dismiss(&mut self) {
        self.generation += 1;
        if let Err(err) = self.overlay.hide() {
            log!("overlay gizlenemedi: {err:#}");
        }
        self.set_dismiss_hotkey(false);
        self.translator = None;
        trim_working_set();
        log!("katman kapatıldı, bellek temizlendi");
    }

    fn set_dismiss_hotkey(&mut self, enabled: bool) {
        if enabled == self.dismiss_registered {
            return;
        }
        let result = if enabled {
            self.hotkeys.register(self.hk_dismiss)
        } else {
            self.hotkeys.unregister(self.hk_dismiss)
        };
        match result {
            Ok(()) => self.dismiss_registered = enabled,
            // Başka bir uygulama Esc'yi tutuyorsa tepsi menüsünden gizlenebilir.
            Err(err) => log!("Esc kısayolu güncellenemedi: {err}"),
        }
    }
}

/// Aynı anda yalnızca bir Katman örneği çalışsın.
///
/// Mutex tanıtıcısı bilinçli olarak kapatılmaz; süreç bitince Windows serbest bırakır.
fn acquire_single_instance() -> Result<bool> {
    unsafe {
        CreateMutexW(None, BOOL(0), w!("Local\\Katman.SingleInstance"))
            .context("Tek örnek kilidi oluşturulamadı")?;
        Ok(GetLastError() != ERROR_ALREADY_EXISTS)
    }
}

/// İşletim sisteminden çalışma kümesini (working set) küçültmesini ister.
fn trim_working_set() {
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

fn show_message(text: &str, is_error: bool) {
    let style = if is_error {
        MB_OK | MB_ICONERROR
    } else {
        MB_OK | MB_ICONINFORMATION
    };
    unsafe {
        MessageBoxW(HWND::default(), &HSTRING::from(text), w!("Katman"), style);
    }
}

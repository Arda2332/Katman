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
mod config;
mod diagnostics;
mod gdi;
mod models;
mod mouse_hook;
mod nmt;
mod ocr;
mod overlay;
mod pipeline;
mod setup;
mod spm;
mod translator;
mod tray;
mod ui;

use std::ffi::c_void;
use std::sync::mpsc::{self, Receiver, Sender};

use anyhow::{bail, Context, Result};
use global_hotkey::hotkey::{Code, HotKey};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tray_icon::menu::MenuEvent;
use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{GetLastError, BOOL, ERROR_ALREADY_EXISTS, HWND};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, SetProcessWorkingSetSize};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_SINGLETHREADED};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, KillTimer, MessageBoxW, SetTimer, TranslateMessage,
    MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MSG, WM_TIMER,
};

use config::Config;
use mouse_hook::MouseWatcher;
use overlay::Overlay;
use pipeline::{Job, JobResult, Output};
use translator::Translator;
use ui::{ControlPanel, PanelSnapshot, Tab, UiAction};

/// Debounce zamanlayıcı kimliği ve bekleme süreleri (ms).
const TIMER_AUTO_REFRESH_ID: usize = 1;
const SCROLL_DEBOUNCE_MS: u32 = 500;
const CLICK_DEBOUNCE_MS: u32 = 800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RefreshTrigger {
    Manual,
    Scroll,
    Click,
}

fn main() {
    diagnostics::install_panic_hook();

    if std::env::args().any(|a| a == "--self-test") {
        if let Err(err) = diagnostics::run_self_test() {
            diagnostics::log_error("self-test", &err);
            eprintln!("[self-test] HATA: {err:#}");
            std::process::exit(1);
        }
        return;
    }

    if let Err(err) = run() {
        diagnostics::log_error("main", &err);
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
        // Ana UI iş parçacığını STA olarak bir kez başlat (tray-icon, ShellExecuteExW ve
        // senkron WinRT kontrolleri için güvenli; süreç bitene kadar açık kalır).
        let _ = RoInitialize(RO_INIT_SINGLETHREADED);
    }

    if !acquire_single_instance()? {
        show_message("Katman zaten çalışıyor (sistem tepsisine bakın).", false);
        return Ok(());
    }

    let mut app = App::new()?;
    // İlk çalıştırmada veya eksik bileşen (OCR / NMT) varsa cam paneli Durum sekmesinde aç.
    let ocr_ready = setup::is_ocr_ready(pipeline::OCR_LANGUAGE);
    let model_ready = models::is_model_installed();
    if !app.config.onboarding_shown || !ocr_ready || !model_ready {
        if !app.config.onboarding_shown {
            app.config.onboarding_shown = true;
            let _ = app.config.save();
        }
        app.open_panel(Some(Tab::Status));
    }
    log!("hazır — {} ile çevir, Esc ile gizle", app.config.hotkey);
    app.run_message_loop()
}

/// Uygulama durumu. Yalnızca ana (UI) iş parçacığında yaşar.
struct App {
    config: Config,
    overlay: Overlay,
    tray: tray::Tray,
    /// Tembel (lazy) oluşturulan cam kontrol paneli: açılana kadar hiç kaynak tüketmez.
    panel: Option<ControlPanel>,
    ui_tx: Sender<UiAction>,
    ui_rx: Receiver<UiAction>,
    mouse_watcher: MouseWatcher,
    hotkeys: GlobalHotKeyManager,
    hk_translate: HotKey,
    hk_dismiss: HotKey,
    dismiss_registered: bool,
    /// Overlay oturumu aktif mi (kısayolla açıldı, `Esc` ile kapatılır).
    session_active: bool,
    /// Zamanlayıcı dolunca tetiklenecek bekleyen yenileme türü.
    pending_refresh: Option<RefreshTrigger>,
    /// Bir iş sürerken gelen yenileme isteği (çakışmayı önlemek için tek kuyruk).
    queued_refresh: Option<RefreshTrigger>,
    /// Son çevrilen karenin piksel parmak izi (boş tıklama koruması).
    last_fingerprint: Option<u64>,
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
        let config = Config::load();
        let overlay = Overlay::new()?;
        let tray = tray::Tray::new(config.auto_refresh, &config.hotkey)?;

        let hotkeys = GlobalHotKeyManager::new().context("Global kısayol yöneticisi başlatılamadı")?;
        let hk_translate = config.parsed_hotkey();
        // Esc yalnızca overlay görünürken kaydedilir; aksi halde diğer
        // uygulamaların Esc tuşunu çalardık.
        let hk_dismiss = HotKey::new(None, Code::Escape);
        if let Err(err) = hotkeys.register(hk_translate) {
            diagnostics::log_error("hotkey::register", &anyhow::anyhow!("{err}"));
            show_message(
                &format!(
                    "'{}' kısayolu kaydedilemedi (başka bir uygulama kullanıyor olabilir).\n\
                     Katman Paneli > Ayarlar sekmesinden farklı bir kısayol seçebilirsiniz.",
                    config.hotkey
                ),
                true,
            );
        }

        let (job_tx, job_rx) = mpsc::channel();
        let (ui_tx, ui_rx) = mpsc::channel();

        Ok(Self {
            config,
            overlay,
            tray,
            panel: None,
            ui_tx,
            ui_rx,
            mouse_watcher: MouseWatcher::new(),
            hotkeys,
            hk_translate,
            hk_dismiss,
            dismiss_registered: false,
            session_active: false,
            pending_refresh: None,
            queued_refresh: None,
            last_fingerprint: None,
            translator: None,
            job_running: false,
            generation: 0,
            job_tx,
            job_rx,
            quit: false,
        })
    }

    fn snapshot(&self) -> PanelSnapshot {
        PanelSnapshot {
            ocr_ready: setup::is_ocr_ready(pipeline::OCR_LANGUAGE),
            ocr_installing: setup::is_installing(),
            model_ready: models::is_model_installed(),
            model_downloading: models::is_downloading(),
            config: self.config.clone(),
        }
    }

    fn open_panel(&mut self, tab: Option<Tab>) {
        let snap = self.snapshot();
        if self.panel.is_none() {
            match ControlPanel::new(self.overlay.notify_handle(), self.ui_tx.clone(), snap.clone())
            {
                Ok(p) => self.panel = Some(p),
                Err(err) => {
                    diagnostics::log_error("ui::ControlPanel::new", &err);
                    show_message(&format!("{err:#}"), true);
                    return;
                }
            }
        }
        if let Some(panel) = self.panel.as_mut() {
            panel.show(tab, snap);
        }
    }

    fn refresh_panel(&mut self) {
        let snap = self.snapshot();
        if let Some(panel) = self.panel.as_mut() {
            panel.update_snapshot(snap);
        }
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

            match msg.message {
                overlay::WM_KATMAN_MODEL_READY => {
                    // Yeni indirilen ONNX NMT modeli sonraki çeviride yüklensin.
                    self.translator = None;
                    self.tray
                        .refresh_status(models::is_model_installed(), &self.config.hotkey);
                    self.refresh_panel();
                    log!("gelişmiş NMT modeli hazır; sonraki çeviride etkinleşecek");
                }
                overlay::WM_KATMAN_STATUS_CHANGED => self.refresh_panel(),
                overlay::WM_KATMAN_MOUSE_SCROLL => self.on_mouse_scroll(),
                overlay::WM_KATMAN_MOUSE_CLICK => self.on_mouse_click(),
                WM_TIMER if msg.wParam.0 == TIMER_AUTO_REFRESH_ID => self.on_refresh_timer(),
                _ => {}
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
                self.start_translation(RefreshTrigger::Manual);
            } else if event.id == self.hk_dismiss.id() {
                self.dismiss();
            }
        }

        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == self.tray.open_panel_id {
                self.open_panel(None);
            } else if event.id == self.tray.translate_id {
                self.start_translation(RefreshTrigger::Manual);
            } else if event.id == self.tray.hide_id {
                self.dismiss();
            } else if event.id == self.tray.auto_refresh_id {
                self.apply_auto_refresh(self.tray.is_auto_refresh_enabled());
            } else if event.id == self.tray.install_components_id {
                setup::ensure_ocr_interactive(
                    pipeline::OCR_LANGUAGE,
                    self.overlay.notify_handle(),
                    true,
                );
            } else if event.id == self.tray.download_model_id {
                models::prompt_and_download_async(self.overlay.notify_handle(), true);
            } else if event.id == self.tray.quit_id {
                self.quit = true;
            }
        }

        // Tepsi simgesine sol tıklama veya çift tıklama kontrol panelini açar.
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            match event {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
                | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                } => self.open_panel(None),
                _ => {}
            }
        }

        while let Ok(action) = self.ui_rx.try_recv() {
            self.handle_ui_action(action);
        }

        while let Ok(result) = self.job_rx.try_recv() {
            self.finish_translation(result);
        }
    }

    fn handle_ui_action(&mut self, action: UiAction) {
        match action {
            UiAction::InstallOcr => {
                setup::ensure_ocr_interactive(
                    pipeline::OCR_LANGUAGE,
                    self.overlay.notify_handle(),
                    true,
                );
            }
            UiAction::DownloadModel => {
                models::prompt_and_download_async(self.overlay.notify_handle(), true);
            }
            UiAction::TranslateNow => {
                self.start_translation(RefreshTrigger::Manual);
            }
            UiAction::SetHotkey(spec) => {
                if let Ok(new_hk) = config::parse_hotkey(&spec) {
                    let _ = self.hotkeys.unregister(self.hk_translate);
                    match self.hotkeys.register(new_hk) {
                        Ok(()) => {
                            self.hk_translate = new_hk;
                            self.config.hotkey = spec;
                            let _ = self.config.save();
                            self.tray.refresh_status(
                                models::is_model_installed(),
                                &self.config.hotkey,
                            );
                        }
                        Err(err) => {
                            // Eski kısayolu geri yükle.
                            let _ = self.hotkeys.register(self.hk_translate);
                            show_message(
                                &format!("'{spec}' kısayolu kaydedilemedi: {err}"),
                                true,
                            );
                        }
                    }
                    self.refresh_panel();
                }
            }
            UiAction::SetAutoRefresh(enabled) => {
                self.tray.set_auto_refresh_checked(enabled);
                self.apply_auto_refresh(enabled);
            }
            UiAction::SetOverlayAlpha(alpha) => {
                self.config.overlay_alpha = alpha;
                let _ = self.config.save();
            }
            UiAction::SetMinFontPx(px) => {
                self.config.min_font_px = px;
                let _ = self.config.save();
            }
        }
    }

    /// Kaydırma başladığında eski kutuları anında gizle ve 500 ms debounce başlat.
    fn on_mouse_scroll(&mut self) {
        if !self.session_active || !self.config.auto_refresh {
            return;
        }
        self.overlay.hide_visual_only();
        self.pending_refresh = Some(RefreshTrigger::Scroll);
        self.arm_refresh_timer(SCROLL_DEBOUNCE_MS);
    }

    /// Tıklamada 800 ms debounce başlat (ardışık tıklamalarda zamanlayıcı sıfırlanır).
    fn on_mouse_click(&mut self) {
        if !self.session_active || !self.config.auto_refresh {
            return;
        }
        // Zaten scroll yüzünden gizlenmişse scroll önceliğini koru.
        if self.pending_refresh != Some(RefreshTrigger::Scroll) {
            self.pending_refresh = Some(RefreshTrigger::Click);
        }
        self.arm_refresh_timer(CLICK_DEBOUNCE_MS);
    }

    fn on_refresh_timer(&mut self) {
        self.cancel_refresh_timer();
        let Some(trigger) = self.pending_refresh.take() else {
            return;
        };
        if !self.session_active || !self.config.auto_refresh {
            return;
        }
        self.start_translation(trigger);
    }

    fn apply_auto_refresh(&mut self, enabled: bool) {
        self.config.auto_refresh = enabled;
        let _ = self.config.save();
        log!("otomatik yenileme: {}", enabled);
        if enabled {
            if self.session_active {
                if let Err(err) = self.mouse_watcher.enable(self.overlay.notify_handle()) {
                    diagnostics::log_error("mouse_hook::enable", &err);
                }
            }
        } else {
            self.cancel_refresh_timer();
            self.pending_refresh = None;
            self.queued_refresh = None;
            self.mouse_watcher.disable();
        }
        self.refresh_panel();
    }

    fn arm_refresh_timer(&self, delay_ms: u32) {
        let hwnd = HWND(self.overlay.notify_handle() as *mut c_void);
        unsafe {
            let _ = SetTimer(hwnd, TIMER_AUTO_REFRESH_ID, delay_ms, None);
        }
    }

    fn cancel_refresh_timer(&self) {
        let hwnd = HWND(self.overlay.notify_handle() as *mut c_void);
        unsafe {
            let _ = KillTimer(hwnd, TIMER_AUTO_REFRESH_ID);
        }
    }

    /// Aktif monitörü yakala, oku, çevir (arka planda).
    fn start_translation(&mut self, trigger: RefreshTrigger) {
        if self.job_running {
            // Çakışma koruması: işi üst üste bindirme; bitince en güncel tetiklemeyi çalıştır.
            self.queued_refresh = Some(match (self.queued_refresh, trigger) {
                (Some(RefreshTrigger::Scroll), RefreshTrigger::Click) => RefreshTrigger::Scroll,
                _ => trigger,
            });
            log!("önceki çeviri sürüyor, yeni istek kuyruğa alındı ({trigger:?})");
            return;
        }

        if trigger == RefreshTrigger::Manual {
            self.cancel_refresh_timer();
            self.pending_refresh = None;
            self.queued_refresh = None;
            if let Some(panel) = self.panel.as_mut() {
                panel.hide();
            }
        }

        if !setup::is_ocr_ready(pipeline::OCR_LANGUAGE) {
            if trigger == RefreshTrigger::Manual {
                setup::ensure_ocr_interactive(
                    pipeline::OCR_LANGUAGE,
                    self.overlay.notify_handle(),
                    false,
                );
            }
            return;
        }

        let area = match capture::active_monitor_rect() {
            Ok(area) => area,
            Err(err) => {
                diagnostics::log_error("capture::active_monitor_rect", &err);
                if trigger == RefreshTrigger::Manual {
                    show_message(&format!("{err:#}"), true);
                }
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

        // Boş tıklama koruması: yalnızca tıklama yenilemesinde parmak izi karşılaştır.
        let skip_if_fingerprint = if trigger == RefreshTrigger::Click {
            self.last_fingerprint
        } else {
            None
        };

        self.generation += 1;
        let job = Job {
            generation: self.generation,
            area,
            translator: self.translator.take(),
            settle_before_capture,
            skip_if_fingerprint,
        };
        match pipeline::spawn(job, self.job_tx.clone(), self.overlay.notify_handle()) {
            Ok(()) => self.job_running = true,
            Err(err) => {
                diagnostics::log_error("pipeline::spawn", &err);
                if trigger == RefreshTrigger::Manual {
                    show_message(&format!("{err:#}"), true);
                }
            }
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
        let engine_name = self.translator.as_ref().map_or("", |t| t.name());

        match outcome {
            Ok(Output::Unchanged) => {
                log!(
                    "ekran değişmedi (boş tıklama) — OCR/çeviri atlandı ({} ms)",
                    elapsed.as_millis()
                );
            }
            Ok(Output::Translated {
                blocks,
                lines_seen,
                fingerprint,
            }) => {
                self.last_fingerprint = Some(fingerprint);
                log!(
                    "[{}] {} satır okundu, {} çevrildi ({} ms)",
                    engine_name,
                    lines_seen,
                    blocks.len(),
                    elapsed.as_millis()
                );
                if blocks.is_empty() {
                    if let Err(err) = self.overlay.hide() {
                        log!("overlay gizlenemedi: {err:#}");
                    }
                    if !self.session_active {
                        self.set_dismiss_hotkey(false);
                    }
                } else {
                    match self.overlay.show(area, &blocks, self.config.overlay_style()) {
                        Ok(()) => {
                            self.session_active = true;
                            self.set_dismiss_hotkey(true);
                            if self.config.auto_refresh {
                                if let Err(err) =
                                    self.mouse_watcher.enable(self.overlay.notify_handle())
                                {
                                    diagnostics::log_error("mouse_hook::enable", &err);
                                }
                            }
                        }
                        Err(err) => {
                            diagnostics::log_error("overlay::show", &err);
                            show_message(&format!("{err:#}"), true);
                        }
                    }
                }
            }
            Err(err) => {
                diagnostics::log_error("pipeline", &err);
                self.dismiss();
                show_message(&format!("{err:#}"), true);
                return;
            }
        }

        // Bu iş sürerken yeni bir kaydırma/tıklama geldiyse şimdi güvenle çalıştır.
        if let Some(next_trigger) = self.queued_refresh.take() {
            if self.session_active && self.config.auto_refresh {
                self.start_translation(next_trigger);
            }
        }
    }

    /// Esc: overlay'i gizle, fare kancasını kaldır, zamanlayıcıyı iptal et, belleği temizle.
    fn dismiss(&mut self) {
        self.generation += 1;
        self.session_active = false;
        self.pending_refresh = None;
        self.queued_refresh = None;
        self.last_fingerprint = None;
        self.cancel_refresh_timer();
        self.mouse_watcher.disable();
        if let Err(err) = self.overlay.hide() {
            log!("overlay gizlenemedi: {err:#}");
        }
        self.set_dismiss_hotkey(false);
        self.translator = None;
        trim_working_set();
        log!("katman kapatıldı, fare kancası kaldırıldı, bellek temizlendi");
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

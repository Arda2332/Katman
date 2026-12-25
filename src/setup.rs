//! Otomatik bileşen kontrolü ve tek tıkla kurulum (`Windows.Media.Ocr`).
//!
//! Kullanıcıların manuel PowerShell komutu çalıştırmasına gerek kalmadan
//! eksik `en-US` Windows OCR dil paketini algılar, UAC onayı (`runas`) ile
//! kurar ve kurulum bittiğinde sonucu doğrular.

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use anyhow::{Context, Result};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED, HWND};
use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK,
    MB_YESNO, SW_SHOWNORMAL,
};

use crate::ocr;

/// Aynı anda birden fazla kurulum penceresi açılmasını önler.
static INSTALL_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

/// Verilen OCR dil paketinin (ör. `"en-US"`) sistemde yüklü olup olmadığını
/// kontrol eder. WinRT başlatması gerekiyorsa geçici olarak başlatır.
pub fn is_ocr_ready(language_tag: &str) -> bool {
    let ro_init = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
    let ready = ocr::is_language_installed(language_tag).unwrap_or(false);
    if ro_init {
        unsafe { RoUninitialize() };
    }
    ready
}

/// Eksik OCR paketini kontrol eder; eksikse kullanıcıya sorup arka planda
/// yönetici onayıyla (`runas`) kurulum başlatır.
///
/// - `notify_if_ready`: `true` ise paket zaten yüklüyken bilgi kutusu gösterir
///   (tepsi menüsünden elle tetiklendiğinde kullanışlıdır).
pub fn ensure_ocr_interactive(language_tag: &'static str, notify_if_ready: bool) {
    if INSTALL_IN_PROGRESS.load(Ordering::Acquire) {
        show_box(
            "OCR dil paketi kurulumu zaten devam ediyor.\n\n\
             Lütfen açık PowerShell penceresinin tamamlanmasını bekleyin.",
            MB_OK | MB_ICONINFORMATION,
        );
        return;
    }

    if is_ocr_ready(language_tag) {
        if notify_if_ready {
            show_box(
                &format!(
                    "İngilizce OCR paketi ({language_tag}) zaten yüklü ve kullanıma hazır.\n\n\
                     Ctrl + Alt + T kısayoluyla ekranı çevirebilirsiniz."
                ),
                MB_OK | MB_ICONINFORMATION,
            );
        }
        return;
    }

    let prompt = format!(
        "İngilizce ekran okuma (OCR) paketi ({language_tag}) sisteminizde yüklü değil.\n\n\
         Otomatik olarak kurulsun mu?\n\
         (Yönetici onayı istenir ve Windows bileşeni kurulur. Hayır derseniz \
         daha sonra tepsi menüsündeki 'Eksik Bileşenleri Kur' seçeneğinden kurabilirsiniz.)"
    );
    let choice = show_box(&prompt, MB_YESNO | MB_ICONQUESTION);
    if choice != IDYES.0 {
        return;
    }

    if INSTALL_IN_PROGRESS
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    let spawn_res = thread::Builder::new()
        .name("katman-ocr-setup".into())
        .spawn(move || {
            let _guard = InstallGuard;
            run_elevated_ocr_install(language_tag);
        });

    if let Err(err) = spawn_res {
        INSTALL_IN_PROGRESS.store(false, Ordering::Release);
        show_box(
            &format!("Kurulum iş parçacığı başlatılamadı: {err}"),
            MB_OK | MB_ICONERROR,
        );
    }
}

struct InstallGuard;

impl Drop for InstallGuard {
    fn drop(&mut self) {
        INSTALL_IN_PROGRESS.store(false, Ordering::Release);
    }
}

/// UAC (`runas`) ile PowerShell üzerinden OCR paketini kurar, bitmesini bekler
/// ve sonucu doğrular.
fn run_elevated_ocr_install(language_tag: &str) {
    let capability = format!("Language.OCR~~~{language_tag}~0.0.1.0");
    let params = format!(
        "-NoProfile -ExecutionPolicy Bypass -Command \
         \"Write-Host 'Katman: {language_tag} OCR paketi kuruluyor, lütfen bekleyin...'; \
         Add-WindowsCapability -Online -Name '{capability}'\""
    );

    match launch_elevated_powershell(&params) {
        Ok(LaunchOutcome::Completed) => {
            if is_ocr_ready(language_tag) {
                show_box(
                    &format!(
                        "İngilizce OCR paketi ({language_tag}) başarıyla kuruldu ve doğrulandı!\n\n\
                         Artık Ctrl + Alt + T ile ekranı çevirebilirsiniz."
                    ),
                    MB_OK | MB_ICONINFORMATION,
                );
            } else {
                show_box(
                    &format!(
                        "Kurulum işlemi tamamlandı ancak '{language_tag}' OCR paketi henüz \
                         etkin görünmüyor.\n\n\
                         İnternet / Windows Update bağlantınızı kontrol edin veya Windows'u \
                         yeniden başlatıp tekrar deneyin.\n\
                         Yüklü OCR dilleri: {}",
                        ocr::available_languages().unwrap_or_else(|_| "(alınamadı)".into())
                    ),
                    MB_OK | MB_ICONWARNING,
                );
            }
        }
        Ok(LaunchOutcome::Cancelled) => {
            show_box(
                "Yönetici onayı iptal edildi.\n\n\
                 İstediğiniz zaman sistem tepsisi menüsünden 'Eksik Bileşenleri Kur' \
                 seçeneğiyle kurulumu tekrar başlatabilirsiniz.",
                MB_OK | MB_ICONINFORMATION,
            );
        }
        Err(err) => {
            show_box(
                &format!("OCR kurulumu başlatılamadı:\n{err:#}"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

enum LaunchOutcome {
    Completed,
    Cancelled,
}

fn launch_elevated_powershell(params: &str) -> Result<LaunchOutcome> {
    let params_h = HSTRING::from(params);
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        hwnd: HWND::default(),
        lpVerb: w!("runas"),
        lpFile: w!("powershell.exe"),
        lpParameters: PCWSTR(params_h.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };

    let res = unsafe { ShellExecuteExW(&mut sei) };
    if let Err(err) = res {
        if unsafe { GetLastError() } == ERROR_CANCELLED {
            return Ok(LaunchOutcome::Cancelled);
        }
        return Err(err).context("ShellExecuteExW (runas powershell.exe) başarısız");
    }

    if !sei.hProcess.is_invalid() {
        unsafe {
            WaitForSingleObject(sei.hProcess, INFINITE);
            let _ = CloseHandle(sei.hProcess);
        }
    }
    Ok(LaunchOutcome::Completed)
}

fn show_box(text: &str, style: windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE) -> i32 {
    unsafe { MessageBoxW(HWND::default(), &HSTRING::from(text), w!("Katman"), style).0 }
}

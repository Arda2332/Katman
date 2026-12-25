//! Taşınabilir (portable) model klasörü yönetimi ve tek tıkla indirme.
//!
//! Model dosyaları `.exe`'nin yanındaki `models/opus-mt-en-tr/` klasöründe
//! saklanır; böylece uygulama klasörü başka bir bilgisayara kopyalandığında
//! yeniden indirme gerekmeden %100 çevrimdışı çalışır.
//!
//! Model: `parseh/opus-mt-en-tr` (`Helsinki-NLP/opus-mt-tc-big-en-tr`,
//! INT8 dinamik kuantize ONNX, CC-BY-4.0).

use std::ffi::c_void;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use anyhow::{bail, Context, Result};
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, PostMessageW, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK,
    MB_YESNO,
};

use crate::overlay::{WM_KATMAN_MODEL_READY, WM_KATMAN_STATUS_CHANGED};

/// Konsol penceresi açmadan `curl.exe` çalıştırmak için Win32 bayrağı.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Hugging Face taban indirme adresi (INT8 kuantize EN→TR MarianMT).
const HF_BASE_URL: &str = "https://huggingface.co/parseh/opus-mt-en-tr/resolve/main";

/// Model alt klasörü adı (`.exe` yanında `models/opus-mt-en-tr`).
const MODEL_SUBDIR: &str = "opus-mt-en-tr";

/// Modelin çalışması için gereken dosyalar.
pub const REQUIRED_FILES: &[&str] = &[
    "config.json",
    "vocab.json",
    "source.spm",
    "target.spm",
    "encoder_model.int8.onnx",
    "decoder_model_merged.int8.onnx",
];

static DOWNLOAD_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

/// `.exe` yanındaki `models/opus-mt-en-tr` yolunu döndürür.
pub fn model_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("Uygulama yolu alınamadı")?;
    let root = exe
        .parent()
        .context("Uygulama klasörü belirlenemedi")?;
    Ok(root.join("models").join(MODEL_SUBDIR))
}

/// Tüm gerekli ONNX ve tokenizer dosyaları yerinde ve boş değilse `true` döner.
pub fn is_model_installed() -> bool {
    let Ok(dir) = model_dir() else {
        return false;
    };
    REQUIRED_FILES.iter().all(|name| {
        let p = dir.join(name);
        fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0)
    })
}

/// İndirme şu an sürüyorsa `true` döner.
pub fn is_downloading() -> bool {
    DOWNLOAD_IN_PROGRESS.load(Ordering::Acquire)
}

/// Kullanıcıya sorup arka planda modeli indirir.
///
/// İndirme bittiğinde `notify_hwnd`'ye [`WM_KATMAN_MODEL_READY`] gönderilir;
/// ana döngü çevirmeni yenileyerek hemen NMT moduna geçer.
pub fn prompt_and_download_async(notify_hwnd: isize, notify_if_ready: bool) {
    if is_downloading() {
        show_box(
            "Gelişmiş çeviri modeli zaten arka planda indiriliyor.\n\n\
             Tamamlandığında bildirim alacaksınız; bu sırada sözlük moduyla \
             çeviri yapmaya devam edebilirsiniz.",
            MB_OK | MB_ICONINFORMATION,
        );
        return;
    }

    if is_model_installed() {
        if notify_if_ready {
            let loc = model_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "models/".into());
            show_box(
                &format!(
                    "Gelişmiş çevrimdışı çeviri modeli (OPUS-MT EN→TR INT8) zaten yüklü ve etkin!\n\n\
                     Konum: {loc}"
                ),
                MB_OK | MB_ICONINFORMATION,
            );
        }
        return;
    }

    let choice = show_box(
        "Gelişmiş çevrimdışı çeviri modeli (OPUS-MT EN→TR INT8, ~340 MB) yüklü değil.\n\n\
         Model uygulama yanındaki 'models' klasörüne indirilsin mi?\n\
         • İndirme sonrası %100 çevrimdışı ve yalnızca CPU (2-4 çekirdek) üzerinde çalışır.\n\
         • GPU'ya dokunmaz; indirme sürerken sözlük moduyla çalışmaya devam edebilirsiniz.",
        MB_YESNO | MB_ICONQUESTION,
    );
    if choice != IDYES.0 {
        return;
    }

    if DOWNLOAD_IN_PROGRESS
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    notify_status(notify_hwnd);

    let spawn_res = thread::Builder::new()
        .name("katman-model-download".into())
        .spawn(move || {
            let _guard = DownloadGuard(notify_hwnd);
            match download_all_files() {
                Ok(dir) => {
                    unsafe {
                        let _ = PostMessageW(
                            HWND(notify_hwnd as *mut c_void),
                            WM_KATMAN_MODEL_READY,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                    show_box(
                        &format!(
                            "Gelişmiş çeviri modeli başarıyla indirildi!\n\n\
                             Konum: {}\n\
                             Artık uzun cümleler de %100 çevrimdışı ve akıcı Türkçeye çevrilecek.",
                            dir.display()
                        ),
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
                Err(err) => {
                    show_box(
                        &format!(
                            "Model indirilemedi:\n{err:#}\n\n\
                             İnternet bağlantınızı kontrol edip tepsi menüsünden tekrar \
                             deneyebilirsiniz. Uygulama sözlük modunda çalışmaya devam eder."
                        ),
                        MB_OK | MB_ICONERROR,
                    );
                }
            }
        });

    if let Err(err) = spawn_res {
        DOWNLOAD_IN_PROGRESS.store(false, Ordering::Release);
        notify_status(notify_hwnd);
        show_box(
            &format!("İndirme iş parçacığı başlatılamadı: {err}"),
            MB_OK | MB_ICONERROR,
        );
    }
}

struct DownloadGuard(isize);

impl Drop for DownloadGuard {
    fn drop(&mut self) {
        DOWNLOAD_IN_PROGRESS.store(false, Ordering::Release);
        notify_status(self.0);
    }
}

fn notify_status(notify_hwnd: isize) {
    if notify_hwnd != 0 {
        unsafe {
            let _ = PostMessageW(
                HWND(notify_hwnd as *mut c_void),
                WM_KATMAN_STATUS_CHANGED,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn download_all_files() -> Result<PathBuf> {
    let dir = model_dir()?;
    fs::create_dir_all(&dir)
        .with_context(|| format!("Model klasörü oluşturulamadı: {}", dir.display()))?;

    for &file in REQUIRED_FILES {
        let dest = dir.join(file);
        if fs::metadata(&dest).is_ok_and(|m| m.is_file() && m.len() > 0) {
            continue;
        }
        download_file(file, &dest)?;
    }

    if !is_model_installed() {
        bail!("İndirme tamamlandı ancak bazı model dosyaları doğrulanamadı.");
    }
    Ok(dir)
}

/// Tek bir dosyayı geçici `.part` dosyasına indirip atomik olarak yeniden adlandırır.
/// Windows 10/11 ile yerleşik gelen `curl.exe` kullanılır (ek ağ bağımlılığı yok).
fn download_file(filename: &str, dest: &Path) -> Result<()> {
    let url = format!("{HF_BASE_URL}/{filename}");
    let part = dest.with_extension("part");

    let status = Command::new("curl.exe")
        .args([
            "-fSL",
            "--retry",
            "2",
            "--connect-timeout",
            "20",
            "-o",
        ])
        .arg(&part)
        .arg(&url)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .with_context(|| format!("curl.exe çalıştırılamadı ({filename})"))?;

    if !status.success() {
        let _ = fs::remove_file(&part);
        bail!("'{filename}' indirilemedi (curl çıkış kodu: {status})");
    }

    let size = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if size == 0 {
        let _ = fs::remove_file(&part);
        bail!("'{filename}' boş indirildi");
    }

    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    fs::rename(&part, dest)
        .with_context(|| format!("İndirilen dosya taşınamadı: {}", dest.display()))?;
    Ok(())
}

fn show_box(text: &str, style: windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE) -> i32 {
    unsafe { MessageBoxW(HWND::default(), &HSTRING::from(text), w!("Katman"), style).0 }
}

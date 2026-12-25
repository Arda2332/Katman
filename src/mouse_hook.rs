//! Düşük seviyeli fare izleyicisi (`WH_MOUSE_LL`).
//!
//! Yalnızca overlay aktifken kurulur; `Esc` ile kapatıldığında anında
//! `UnhookWindowsHookEx` çağrılarak kaldırılır (uyku modunda sıfır CPU ve
//! sıfır fare gecikmesi).
//!
//! Callback içinde hiçbir ağır işlem yapılmaz: yalnızca ana pencereye hafif bir
//! `PostMessageW` gönderilip hemen `CallNextHookEx` döndürülür.

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};

use anyhow::{Context, Result};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK, WH_MOUSE_LL,
    WM_LBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEWHEEL, WM_RBUTTONUP,
};

use crate::overlay::{WM_KATMAN_MOUSE_CLICK, WM_KATMAN_MOUSE_SCROLL};

/// Hook callback'inin mesaj göndereceği hedef pencere (0 ise devre dışı).
static TARGET_HWND: AtomicIsize = AtomicIsize::new(0);

/// Sadece overlay açıkken etkinleştirilen RAII fare kancası.
pub struct MouseWatcher {
    hook: Option<HHOOK>,
}

impl MouseWatcher {
    pub fn new() -> Self {
        Self { hook: None }
    }

    /// Fare izleyicisini etkinleştirir (zaten açıksa dokunmaz).
    pub fn enable(&mut self, notify_hwnd: isize) -> Result<()> {
        if self.hook.is_some() {
            TARGET_HWND.store(notify_hwnd, Ordering::Release);
            return Ok(());
        }

        let hinstance: HINSTANCE = unsafe { GetModuleHandleW(PCWSTR::null()) }
            .context("Fare kancası için modül tanıtıcısı alınamadı")?
            .into();

        TARGET_HWND.store(notify_hwnd, Ordering::Release);
        let hook = unsafe {
            SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), hinstance, 0)
        }
        .context("WH_MOUSE_LL fare kancası kurulamadı")?;

        self.hook = Some(hook);
        Ok(())
    }

    /// Fare izleyicisini anında kaldırır.
    pub fn disable(&mut self) {
        TARGET_HWND.store(0, Ordering::Release);
        if let Some(hook) = self.hook.take() {
            unsafe {
                let _ = UnhookWindowsHookEx(hook);
            }
        }
    }
}

impl Drop for MouseWatcher {
    fn drop(&mut self) {
        self.disable();
    }
}

unsafe extern "system" fn low_level_mouse_proc(
    ncode: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if ncode >= 0 {
        let hwnd_raw = TARGET_HWND.load(Ordering::Acquire);
        if hwnd_raw != 0 {
            let msg = match wparam.0 as u32 {
                WM_MOUSEWHEEL | WM_MOUSEHWHEEL => Some(WM_KATMAN_MOUSE_SCROLL),
                WM_LBUTTONUP | WM_RBUTTONUP => Some(WM_KATMAN_MOUSE_CLICK),
                _ => None,
            };
            if let Some(custom_msg) = msg {
                let _ = PostMessageW(
                    HWND(hwnd_raw as *mut c_void),
                    custom_msg,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
    CallNextHookEx(HHOOK::default(), ncode, wparam, lparam)
}

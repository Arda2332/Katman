# Katman

> Windows 11 için ultra hafif, **%100 çevrimdışı**, tıklamaları arkaya geçiren (click-through) **anlık ekran çeviri katmanı**.

Katman sistem tepsisinde uyur. `Ctrl + Alt + T` tuşlarına bastığınızda ekranı yakalar, Windows'un yerleşik OCR motoruyla metni okur, İngilizce metinleri Türkçeye çevirir ve çevirileri **orijinal metnin tam üzerine** yarı saydam kutular olarak çizer. Overlay açıkken altındaki programı tıklamaya, kaydırmaya ve yazmaya kesintisiz devam edebilirsiniz. `Esc` ile katman kapanır ve bellek temizlenir.

---

## ✨ Özellikler

- 🔒 **%100 yerel:** API yok, internet yok, uzak sunucu yok, telemetri yok.
- 🪶 **Ultra hafif:** Yerel LLM veya GPU yükü yok. Blender gibi uygulamalar GPU'yu %100 kullanırken bile arka planda sıfıra yakın kaynakla bekler.
- 🖱️ **Click-through overlay:** `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST` — tıklamalar doğrudan arkadaki programa gider.
- 👁️ **Yerleşik OCR:** Ek model indirmeden `Windows.Media.Ocr` API'si.
- 🧩 **Genişletilebilir çeviri:** `Translator` trait'i sayesinde sözlük, FST/SQLite veya CPU üzerinde INT8 NMT modeli takılabilir.
- 📦 **Tek `.exe`:** Rust ile derlenmiş, kurulum gerektirmeyen tek çalıştırılabilir dosya.

## ⌨️ Kısayollar

| Kısayol            | İşlev                                              |
|--------------------|----------------------------------------------------|
| `Ctrl + Alt + T`   | Ekranı yakala → oku → çevir → göster / güncelle    |
| `Esc`              | Overlay'i gizle ve belleği temizle                 |
| Tepsi menüsü       | Çıkış                                              |

## 🏗️ Mimari

```
src/
├── main.rs        # Giriş noktası, global kısayollar, Win32 mesaj döngüsü
├── capture.rs     # Ekran görüntüsünü doğrudan RAM'e alma (GDI, diske yazmadan)
├── gdi.rs         # GDI kaynakları (DC, DIB, font, fırça) için RAII sarmalayıcılar
├── ocr.rs         # Windows.Media.Ocr ile metin + (x, y, w, h) koordinatları
├── translator.rs  # Translator trait'i, önbellek, sözlük + hibrit NMT yönlendirmesi
├── nmt.rs         # CPU tabanlı yerel ONNX NMT motoru (ort, 2-4 çekirdek, GPU'suz)
├── spm.rs         # Saf Rust SentencePiece (.spm) + vocab.json tokenizer
├── models.rs      # Taşınabilir models/ klasörü yönetimi ve tek tıkla model indirme
├── overlay.rs     # Çerçevesiz, şeffaf, her zaman üstte, click-through pencere
├── pipeline.rs    # Arka plan işçi iş parçacığı (yakala → OCR → çevir)
├── setup.rs       # Eksik Windows OCR paketini algılama ve tek tıkla (UAC) kurma
└── tray.rs        # Sistem tepsisi simgesi ve menüsü
data/
└── en_tr.txt      # .exe içine gömülen EN→TR arayüz ve teknik terimler sözlüğü
```

```
Ctrl+Alt+T ─► capture ─► ocr ─► translator ─► overlay
                (RAM)   (WinRT)   (cache)    (layered window)
Esc ────────► overlay gizlenir, tamponlar serbest bırakılır
```

## 📋 Gereksinimler

- **Windows 10 (1809+) / Windows 11**
- **Rust** (stable, 1.80+) — <https://rustup.rs>
- MSVC derleme araçları (Visual Studio Build Tools, "Desktop development with C++")
- **İngilizce OCR dil paketi** (Windows.Media.Ocr için)

İngilizce OCR desteğini kontrol etmek / kurmak için (PowerShell, **yönetici**):

```powershell
# Yüklü OCR dillerini listele
Get-WindowsCapability -Online | Where-Object { $_.Name -like 'Language.OCR*' }

# İngilizce (ABD) OCR paketini kur
Add-WindowsCapability -Online -Name "Language.OCR~~~en-US~0.0.1.0"
```

## 🚀 Kurulum ve Derleme

```powershell
git clone https://github.com/<kullanici>/Katman.git
cd Katman
cargo build --release
```

Çıktı: `target\release\katman.exe` — çalıştırın, simge sistem tepsisine yerleşir.

## 🗺️ Yol Haritası

- [x] **Aşama 1:** Proje iskeleti ve açık kaynak dosyaları
- [x] **Aşama 2:** Çekirdek MVP (capture, ocr, translator, overlay, main)
- [x] **Aşama 3:** Release derleme, test ve dil paketi kontrolü
- [x] **Adım 4A:** Otomatik `en-US` OCR kurulumu (`setup.rs`), genişletilmiş sözlük ve yarı-çeviri koruması
- [x] **Adım 4B:** CPU üzerinde portable ONNX NMT (`ort`) + tepsi menüsünden tek tıkla model indirme
- [ ] **V2:** Çoklu monitör ve DPI iyileştirmeleri, yapılandırılabilir kısayollar

## 🤝 Katkı

Katkılar memnuniyetle karşılanır!

1. Depoyu fork'layın ve bir dal açın: `git checkout -b feat/harika-ozellik`
2. Kodu biçimlendirin ve denetleyin: `cargo fmt` ve `cargo clippy -- -D warnings`
3. [Conventional Commits](https://www.conventionalcommits.org/) kullanın (`feat:`, `fix:`, `chore:`, `docs:` …)
4. Pull Request açın.

**Temel ilke:** Katman'a ağ erişimi, telemetri veya GPU kullanan bağımlılıklar eklenmez.

## 📄 Lisans

[MIT](LICENSE) © 2026 Katman Contributors

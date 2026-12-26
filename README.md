<div align="center">

<img src="assets/icon.png" alt="Katman Logo" width="128" height="128" />

# Katman

**Windows 11 için %100 çevrimdışı, GPU kullanmayan, tıklamaları arkaya geçiren anlık ekran çeviri katmanı.**

![Rust](https://img.shields.io/badge/Rust-1.81%2B-121316?style=flat-square&logo=rust&logoColor=FF5500)
![Windows 11](https://img.shields.io/badge/Windows-11%20x64-121316?style=flat-square&logo=windows11&logoColor=F8FAFC)
![License](https://img.shields.io/badge/Lisans-MIT-121316?style=flat-square&color=22C55E)
![Offline](https://img.shields.io/badge/%25100-Çevrimdışı-121316?style=flat-square&color=FF5500)

</div>

---

## Öne Çıkan Özellikler

- **%100 Yerel ve Çevrimdışı:** Bulut sunucu, API anahtarı, abonelik veya telemetri yoktur. Tüm OCR ve çeviri işlemleri cihazınızda gerçekleşir.
- **Sıfır GPU Yükü:** Ekran okuma için yerleşik **Windows.Media.Ocr (WinRT)**, cümle çevirisi için yalnızca hafif **CPU ONNX (OPUS-MT INT8)** + dahili hızlı sözlük kullanır. Oyunlarda, Blender/Premiere gibi render araçlarında ve GPU yoğun işlerde darboğaz yaratmaz.
- **Kesintisiz Click-Through Katman:** Çeviri kutuları açıkken alttaki uygulamaya tıklamaya, kaydırmaya ve yazmaya devam edebilirsiniz.
- **Akıllı Otomatik Yenileme:** Düşük seviyeli fare kancası (`WH_MOUSE_LL`) ile sayfayı kaydırınca `500 ms`, tıklayınca `800 ms` sonra değişen ekran içeriğini otomatik günceller.
- **Sıfır Boşta Tüketim:** `Esc` ile katman kapatıldığında bellekteki tamponlar ve model önbelleği serbest bırakılır; kontrol paneli tepsiye gizlendiğinde çizim durur (`~%0 CPU`).
- **Endüstriyel Minimalizm Kontrol Paneli:** Saf Rust + Win32 ile çizilmiş, sıfır bulanıklıkta, mat karbon & sinyal turuncusu donanım estetiğinde kontrol paneli ve tam klavye gezinimi.

---

## İndirme ve Kurulum

En güncel sürümü [**GitHub Releases**](https://github.com/Arda2332/Katman/releases/latest) sayfasından indirebilirsiniz.

### 1. Kurulumlu Sürüm (Önerilen) — `Katman-v1.0.0-Setup-x64.exe`
- Standart Windows kurulum sihirbazı ile `Program Files\Katman` dizinine kurulur.
- Masaüstü kısayolu, Başlat Menüsü kısayolu ve isteğe bağlı **Windows ile başlat** seçeneği sunar.
- Ayarlar (`katman_config.json`) ve indirilen çeviri modeli (`models/`) yetki sorunu olmadan `%LOCALAPPDATA%\Katman\` altında saklanır.
- Program Ekle/Kaldır üzerinden kaldırırken indirilen model ve ayarları da temizleme seçeneği sunar.

### 2. Portable (Taşınabilir) Sürüm — `Katman-v1.0.0-Portable-x64.zip`
- Kurulum gerektirmez; `.zip` arşivini dilediğiniz klasöre çıkarıp `katman.exe` dosyasını çalıştırmanız yeterlidir.
- Yanındaki `portable.flag` dosyası sayesinde tüm ayarlar ve indirilen modeller doğrudan `.exe` klasöründe saklanır; USB bellekle başka bir Windows 11 bilgisayara taşıyabilirsiniz.

---

## Kullanım ve Kısayollar

1. **İlk Açılış Kurulumu:** Uygulama ilk kez açıldığında kontrol paneli **Durum & Kurulum** sekmesinde açılır:
   - **Windows OCR Paketi (`en-US`):** Eksikse tek tıkla (**Kur (UAC)**) sistem dil paketi yüklenir.
   - **Yerel Çeviri Modeli (OPUS-MT INT8, ~340 MB):** İsteğe bağlı olarak tek tıkla arka planda indirilir. İndirilmeden önce de dahili hızlı sözlük motoru anında çalışır.
2. **Varsayılan Kısayollar:**

| Kısayol | İşlev |
| :--- | :--- |
| `Ctrl + Alt + T` | Aktif monitörü yakalar, metinleri okur ve Türkçe çeviri katmanını gösterir |
| `Esc` | Çeviri katmanını kapatır, fare kancasını kaldırır ve belleği serbest bırakır |

3. **Ayarlar:** Sistem tepsisindeki Katman simgesine tıklayarak kısayolu değiştirebilir, otomatik yenilemeyi açıp kapatabilir, çeviri kutusu opaklığını (`%65–%100`) ve minimum yazı boyutunu (`11–24 px`) özelleştirebilirsiniz.

---

## Ekran Görüntüleri

<!-- Kendi ekran görüntülerinizi docs/screenshots/ klasörüne ekleyip aşağıdaki yorumları açabilirsiniz. -->
<!--
| Kontrol Paneli (Durum & Kurulum) | Anlık Çeviri Katmanı |
| :---: | :---: |
| ![Kontrol Paneli](docs/screenshots/panel-status.png) | ![Çeviri Katmanı](docs/screenshots/overlay-demo.png) |
-->

> Ekran görüntüleri `docs/screenshots/` dizinine eklenecektir.

---

## Kaynaktan Derleme

### Gereksinimler
- Windows 11 (x64)
- [Rust 1.81+](https://rustup.rs/) (MSVC toolchain)
- Visual Studio Build Tools (C++ masaüstü geliştirme araçları)

### Derleme Komutları

```powershell
git clone https://github.com/Arda2332/Katman.git
cd Katman

# Birim testleri ve statik analiz
cargo test
cargo clippy --all-targets -- -D warnings

# Optimize tek dosya release derlemesi
cargo build --release
```

Derlenen ikili dosya `target\release\katman.exe` konumunda oluşturulur.

### Proje Yapısı

```text
Katman/
├── assets/             # Uygulama logosu (icon.png) ve çoklu çözünürlüklü ikon (katman.ico)
├── data/               # Gömülü hızlı EN→TR sözlük verisi
├── installer/          # Inno Setup (katman.iss) Windows kurulum betiği
├── src/
│   ├── capture.rs      # Ekran yakalama ve piksel parmak izi
│   ├── config.rs       # Portable / Kurulumlu veri dizini ve ayar yönetimi
│   ├── diagnostics.rs  # Çökme günlüğü ve --self-test akışı
│   ├── gdi.rs          # RAII GDI, ClearType font ve WIC ikon çözücü yardımcıları
│   ├── main.rs         # Win32 mesaj döngüsü, kısayol ve oturum koordinasyonu
│   ├── models.rs       # OPUS-MT INT8 model yönetimi ve arka plan indirici
│   ├── mouse_hook.rs   # Düşük seviyeli WH_MOUSE_LL otomatik yenileme kancası
│   ├── nmt.rs          # CPU tabanlı yerel ONNX NMT çıkarım motoru
│   ├── ocr.rs          # Windows.Media.Ocr (WinRT) metin okuyucu
│   ├── overlay.rs      # Click-through katman penceresi ve çizim motoru
│   ├── pipeline.rs     # Arka plan yakalama → OCR → çeviri iş hattı
│   ├── setup.rs        # Windows OCR dil paketi kontrolü ve tek tık kurulum
│   ├── spm.rs          # Saf Rust SentencePiece Unigram tokenizer
│   ├── translator.rs   # Hibrit çevirmen (sözlük + ONNX NMT + önbellek)
│   ├── tray.rs         # Sistem tepsisi simgesi ve bağlam menüsü
│   └── ui.rs           # Endüstriyel Minimalizm kontrol paneli arayüzü
└── build.rs            # Windows .exe ikon kaynağı gömme betiği
```

---

## Lisans

Bu proje [MIT Lisansı](LICENSE) altında açık kaynak olarak sunulmaktadır.

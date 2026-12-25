//! Çeviri motoru.
//!
//! Mimari, genişletilebilir [`Translator`] trait'i üzerine kuruludur:
//!
//! - [`DictionaryTranslator`]: Katman 1. Derleme zamanında `.exe`'ye gömülen
//!   EN → TR arayüz/teknik terimler sözlüğü (`data/en_tr.txt`). Kısa buton ve
//!   menülerde 0 ms hızla çalışır; yarı-çeviri koruması sayesinde bozuk
//!   cümleler üretmez.
//! - [`HybridTranslator`]: Katman 1 (hızlı sözlük) → Katman 2 (CPU tabanlı
//!   yerel ONNX NMT modeli `models/opus-mt-en-tr`). Model kurulu değilse
//!   sorunsuz biçimde yalnızca sözlük modunda çalışır.
//! - [`CachedTranslator`]: Herhangi bir çevirmeni saran, sınırlı boyutlu bellek
//!   içi önbellek.

use std::collections::HashMap;

use crate::models;
use crate::nmt::OnnxNmtTranslator;

/// `.exe` içine gömülü sözlük kaynağı.
const EMBEDDED_DICTIONARY: &str = include_str!("../data/en_tr.txt");

/// Önbellekte tutulacak en fazla satır sayısı (aşılınca önbellek sıfırlanır).
const DEFAULT_CACHE_CAPACITY: usize = 2048;

/// Çok kelimeli satırlarda yarı-Türkçe/yarı-İngilizce ("Tarzanca") bozuk
/// çeviriyi önlemek için gereken en düşük kelime eşleşme yüzdesi.
/// Bu oranın altındaki satırlar sözlük modunda bozulmadan bırakılır (`None`).
const MIN_COVERAGE_PERCENT: usize = 75;

/// Çevirinin hangi katmandan geldiğini belirtir (teşhis ve istatistik için).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranslationOrigin {
    Dictionary,
    Nmt,
    Cache,
}

/// Tüm çeviri arka uçlarının uyguladığı ortak arayüz.
///
/// `Send`: çeviri, kullanıcı arayüzünü dondurmamak için işçi iş parçacığında yapılır.
pub trait Translator: Send {
    /// Günlükler ve hata ayıklama için kısa ad.
    fn name(&self) -> &str;

    /// Bir metin satırını çevirir. Çevrilecek hiçbir şey bulunamazsa `None`
    /// döner; böylece overlay gereksiz kutularla doldurulmaz.
    fn translate(&mut self, text: &str) -> Option<String>;

    /// Çeviriyi kaynağıyla birlikte döndürür.
    fn translate_with_origin(&mut self, text: &str) -> Option<(String, TranslationOrigin)> {
        self.translate(text).map(|t| (t, TranslationOrigin::Nmt))
    }
}

/// Uygulamanın varsayılan çevirmenini oluşturur:
/// **Önbellek → Gömülü Sözlük (0 ms) → Yerel CPU ONNX NMT (yüklüyse)**.
pub fn default_translator() -> Box<dyn Translator> {
    let dict = DictionaryTranslator::embedded();
    let nmt = if models::is_model_installed() {
        match models::model_dir().and_then(|dir| OnnxNmtTranslator::load(&dir)) {
            Ok(engine) => Some(engine),
            Err(err) => {
                crate::diagnostics::log_error("nmt::load", &err);
                if cfg!(debug_assertions) {
                    eprintln!("[katman] ONNX NMT yüklenemedi, sözlük moduna düşüldü: {err:#}");
                }
                None
            }
        }
    } else {
        None
    };

    Box::new(CachedTranslator::new(
        HybridTranslator::new(dict, nmt),
        DEFAULT_CACHE_CAPACITY,
    ))
}

/// İki katmanlı hibrit çevirmen: önce gömülü sözlük, eşleşmezse isteğe bağlı NMT.
pub struct HybridTranslator<F> {
    dictionary: DictionaryTranslator,
    fallback: Option<F>,
}

impl<F: Translator> HybridTranslator<F> {
    pub fn new(dictionary: DictionaryTranslator, fallback: Option<F>) -> Self {
        Self {
            dictionary,
            fallback,
        }
    }
}

impl<F: Translator> Translator for HybridTranslator<F> {
    fn name(&self) -> &str {
        if self.fallback.is_some() {
            "hibrit (sözlük + onnx-nmt-cpu)"
        } else {
            self.dictionary.name()
        }
    }

    fn translate(&mut self, text: &str) -> Option<String> {
        self.translate_with_origin(text).map(|(s, _)| s)
    }

    fn translate_with_origin(&mut self, text: &str) -> Option<(String, TranslationOrigin)> {
        if let Some(fast) = self.dictionary.translate(text) {
            return Some((fast, TranslationOrigin::Dictionary));
        }
        self.fallback
            .as_mut()
            .and_then(|nmt| nmt.translate(text))
            .map(|tr| (tr, TranslationOrigin::Nmt))
    }
}

// ---------------------------------------------------------------------------
// Sözlük tabanlı çevirmen
// ---------------------------------------------------------------------------

/// Gömülü sözlükle ifade/kelime düzeyinde çeviri yapar.
pub struct DictionaryTranslator {
    /// Anahtar: küçük harfli, tek boşlukla ayrılmış İngilizce ifade.
    entries: HashMap<String, &'static str>,
    /// Sözlükteki en uzun ifadenin kelime sayısı.
    max_phrase_words: usize,
}

impl DictionaryTranslator {
    /// `.exe`'ye gömülü varsayılan sözlüğü yükler.
    pub fn embedded() -> Self {
        Self::from_source(EMBEDDED_DICTIONARY)
    }

    /// `ingilizce = türkçe` biçimindeki metinden sözlük oluşturur.
    pub fn from_source(source: &'static str) -> Self {
        let mut entries = HashMap::new();
        let mut max_phrase_words = 1;

        for line in source.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((en, tr)) = line.split_once('=') else {
                continue;
            };
            let key = normalize_key(en);
            let tr = tr.trim();
            if key.is_empty() || tr.is_empty() {
                continue;
            }
            max_phrase_words = max_phrase_words.max(key.split(' ').count());
            entries.insert(key, tr);
        }

        Self {
            entries,
            max_phrase_words,
        }
    }

    /// Sözlükteki kayıt sayısı.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    fn lookup(&self, key: &str) -> Option<&'static str> {
        self.entries.get(key).copied()
    }

    /// Tek kelime için çoğul eki geri dönüşümü: "files" → "dosya" + "lar".
    fn lookup_plural(&self, word_lower: &str) -> Option<String> {
        plural_stems(word_lower)
            .into_iter()
            .find_map(|stem| self.lookup(&stem))
            .map(turkish_plural)
    }

    /// Satırı kelimelere ayırıp en uzun ifade önce olacak şekilde çevirir.
    ///
    /// Çok kelimeli satırlarda harf içeren kelimelerin en az
    /// [`MIN_COVERAGE_PERCENT`]'i eşleşmezse `None` döner; böylece yarı Türkçe /
    /// yarı İngilizce bozuk cümleler yerine satır korunur (ve V2'de NMT'ye
    /// düşebilir).
    fn translate_tokens(&self, text: &str) -> Option<String> {
        let tokens = tokenize(text);
        let mut out = String::with_capacity(text.len() + 16);
        let mut total_alpha_words = 0usize;
        let mut translated_alpha_words = 0usize;
        let mut i = 0;

        'tokens: while i < tokens.len() {
            let token = tokens[i];
            if !token.is_word {
                out.push_str(token.text);
                i += 1;
                continue;
            }

            // En uzun ifadeden tek kelimeye doğru dene.
            for n in (1..=self.max_phrase_words).rev() {
                let Some(end) = phrase_end(&tokens, i, n) else {
                    continue;
                };
                let span: String = tokens[i..=end].iter().map(|t| t.text).collect();
                if let Some(tr) = self.lookup(&normalize_key(&span)) {
                    let alpha_in_span = tokens[i..=end]
                        .iter()
                        .filter(|t| t.is_word && has_alpha(t.text))
                        .count();
                    total_alpha_words += alpha_in_span;
                    translated_alpha_words += alpha_in_span;
                    out.push_str(&apply_case(&span, tr));
                    i = end + 1;
                    continue 'tokens;
                }
            }

            let is_alpha = has_alpha(token.text);
            if is_alpha {
                total_alpha_words += 1;
            }

            if is_alpha {
                if let Some(tr) = self.lookup_plural(&token.text.to_lowercase()) {
                    out.push_str(&apply_case(token.text, &tr));
                    translated_alpha_words += 1;
                    i += 1;
                    continue;
                }
            }

            out.push_str(token.text);
            i += 1;
        }

        if translated_alpha_words == 0 {
            return None;
        }
        if total_alpha_words >= 2
            && translated_alpha_words * 100 < total_alpha_words * MIN_COVERAGE_PERCENT
        {
            return None;
        }

        Some(out)
    }
}

impl Translator for DictionaryTranslator {
    fn name(&self) -> &str {
        "gömülü-sözlük"
    }

    fn translate(&mut self, text: &str) -> Option<String> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }

        // 1) Satırın tamamı sözlükte mi? (sondaki ":" "..." gibi işaretler korunur)
        let (core, trailing) = split_trailing_punctuation(text);
        if let Some(tr) = self.lookup(&normalize_key(core)) {
            return Some(format!("{}{}", apply_case(core, tr), trailing));
        }

        // 2) İfade/kelime düzeyinde çeviri.
        self.translate_tokens(text)
    }
}

// ---------------------------------------------------------------------------
// Önbellek
// ---------------------------------------------------------------------------

/// Herhangi bir [`Translator`]'ı sınırlı boyutlu bellek içi önbellekle sarar.
///
/// Aynı ekran tekrar çevrildiğinde (ör. `Ctrl+Alt+T` ile güncelleme) satırlar
/// yeniden hesaplanmaz. Kapasite aşılınca önbellek tamamen temizlenir; basit ve
/// bellek kullanımı öngörülebilir.
pub struct CachedTranslator<T> {
    inner: T,
    cache: HashMap<String, Option<String>>,
    capacity: usize,
}

impl<T: Translator> CachedTranslator<T> {
    pub fn new(inner: T, capacity: usize) -> Self {
        Self {
            inner,
            cache: HashMap::new(),
            capacity: capacity.max(1),
        }
    }
}

impl<T: Translator> Translator for CachedTranslator<T> {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn translate(&mut self, text: &str) -> Option<String> {
        self.translate_with_origin(text).map(|(s, _)| s)
    }

    fn translate_with_origin(&mut self, text: &str) -> Option<(String, TranslationOrigin)> {
        if let Some(hit) = self.cache.get(text) {
            return hit.clone().map(|s| (s, TranslationOrigin::Cache));
        }
        let result = self.inner.translate_with_origin(text);
        if self.cache.len() >= self.capacity {
            self.cache.clear();
        }
        self.cache
            .insert(text.to_owned(), result.as_ref().map(|(s, _)| s.clone()));
        result
    }
}

// ---------------------------------------------------------------------------
// Yardımcılar: belirteçleme (tokenize)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Token<'a> {
    text: &'a str,
    is_word: bool,
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '\'' || c == '’'
}

fn has_alpha(text: &str) -> bool {
    text.chars().any(char::is_alphabetic)
}

/// Metni kelime ve ayraç parçalarına böler; birleştirilince orijinali verir.
fn tokenize(text: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut start = 0;
    let mut current: Option<bool> = None;

    for (idx, c) in text.char_indices() {
        let word = is_word_char(c);
        match current {
            Some(kind) if kind == word => {}
            Some(kind) => {
                tokens.push(Token { text: &text[start..idx], is_word: kind });
                start = idx;
                current = Some(word);
            }
            None => current = Some(word),
        }
    }
    if let Some(kind) = current {
        tokens.push(Token { text: &text[start..], is_word: kind });
    }
    tokens
}

/// `start`'tan başlayan `n` kelimelik ifadenin son belirteç indeksini döndürür.
/// Kelimeler arasında yalnızca boşluk varsa geçerlidir.
fn phrase_end(tokens: &[Token<'_>], start: usize, n: usize) -> Option<usize> {
    let end = start + (n - 1) * 2;
    if end >= tokens.len() {
        return None;
    }
    for (offset, token) in tokens[start..=end].iter().enumerate() {
        let ok = if offset % 2 == 0 {
            token.is_word
        } else {
            !token.is_word && token.text.chars().all(char::is_whitespace)
        };
        if !ok {
            return None;
        }
    }
    Some(end)
}

/// Küçük harfe çevirir ve boşlukları tek boşluğa indirger.
fn normalize_key(text: &str) -> String {
    text.split_whitespace()
        .map(|w| w.replace('’', "'").to_lowercase())
        .collect::<Vec<_>>()
        .join(" ")
}

/// "Kaydet:" → ("Kaydet", ":") ; "Loading..." → ("Loading", "...")
fn split_trailing_punctuation(text: &str) -> (&str, &str) {
    let core = text.trim_end_matches([':', '.', '…', '!', '?', ' ']);
    if core.is_empty() {
        (text, "")
    } else {
        (core, &text[core.len()..])
    }
}

// ---------------------------------------------------------------------------
// Yardımcılar: Türkçe büyük/küçük harf ve çoğul
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
enum CaseStyle {
    /// "SAVE FILE"
    Upper,
    /// "Save File"
    Title,
    /// "Save file"
    Sentence,
    /// "save file"
    Lower,
}

fn detect_case(source: &str) -> CaseStyle {
    let letters: Vec<char> = source.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() >= 3 && letters.iter().all(|c| c.is_uppercase()) {
        return CaseStyle::Upper;
    }
    let words: Vec<&str> = source.split_whitespace().collect();
    let starts_upper = |w: &&str| w.chars().find(|c| c.is_alphabetic()).is_some_and(char::is_uppercase);
    if words.len() > 1 && words.iter().all(starts_upper) {
        CaseStyle::Title
    } else if words.first().is_some_and(starts_upper) {
        CaseStyle::Sentence
    } else {
        CaseStyle::Lower
    }
}

/// Kaynak metnin harf düzenini Türkçe çeviriye uygular.
fn apply_case(source: &str, translation: &str) -> String {
    match detect_case(source) {
        CaseStyle::Upper => turkish_upper(translation),
        CaseStyle::Title => translation
            .split(' ')
            .map(turkish_capitalize)
            .collect::<Vec<_>>()
            .join(" "),
        CaseStyle::Sentence => turkish_capitalize(translation),
        CaseStyle::Lower => translation.to_owned(),
    }
}

/// Türkçe kurallarına uygun büyük harf: i → İ, ı → I.
fn push_turkish_upper(out: &mut String, c: char) {
    match c {
        'i' => out.push('İ'),
        'ı' => out.push('I'),
        _ => out.extend(c.to_uppercase()),
    }
}

fn turkish_upper(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    text.chars().for_each(|c| push_turkish_upper(&mut out, c));
    out
}

fn turkish_capitalize(word: &str) -> String {
    let mut chars = word.chars();
    let mut out = String::with_capacity(word.len());
    if let Some(first) = chars.next() {
        push_turkish_upper(&mut out, first);
        out.extend(chars);
    }
    out
}

/// İngilizce çoğul kelimeden olası tekil kökleri üretir.
fn plural_stems(word: &str) -> Vec<String> {
    let mut stems = Vec::new();
    if word.chars().count() <= 3 || !word.ends_with('s') || word.ends_with("ss") {
        return stems;
    }
    if let Some(stem) = word.strip_suffix("ies") {
        stems.push(format!("{stem}y"));
    }
    if let Some(stem) = word.strip_suffix("es") {
        stems.push(stem.to_owned());
    }
    stems.push(word[..word.len() - 1].to_owned());
    stems
}

/// Büyük ünlü uyumuna göre -lar / -ler ekler.
fn turkish_plural(word: &str) -> String {
    let last_vowel = word
        .chars()
        .rev()
        .find(|c| "aıoueiöüâîû".contains(*c));
    let suffix = match last_vowel {
        Some('a' | 'ı' | 'o' | 'u' | 'â' | 'û') => "lar",
        _ => "ler",
    };
    format!("{word}{suffix}")
}

// ---------------------------------------------------------------------------
// Testler
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn dict() -> DictionaryTranslator {
        DictionaryTranslator::embedded()
    }

    #[test]
    fn embedded_dictionary_loads() {
        let d = dict();
        assert!(d.len() > 600, "sözlük çok küçük: {}", d.len());
        assert!(d.max_phrase_words >= 3);
    }

    #[test]
    fn whole_line_and_case() {
        let mut d = dict();
        assert_eq!(d.translate("Save").as_deref(), Some("Kaydet"));
        assert_eq!(d.translate("save").as_deref(), Some("kaydet"));
        assert_eq!(d.translate("SETTINGS").as_deref(), Some("AYARLAR"));
        assert_eq!(d.translate("Open File").as_deref(), Some("Dosya Aç"));
        assert_eq!(d.translate("Save as...").as_deref(), Some("Farklı kaydet..."));
        assert_eq!(d.translate("OK").as_deref(), Some("Tamam"));
    }

    #[test]
    fn turkish_dotted_capitals() {
        let mut d = dict();
        assert_eq!(d.translate("Import").as_deref(), Some("İçe aktar"));
        assert_eq!(d.translate("CANCEL").as_deref(), Some("İPTAL"));
    }

    #[test]
    fn phrase_inside_sentence() {
        let mut d = dict();
        assert_eq!(
            d.translate("Click Save Changes now").as_deref(),
            Some("Tıkla Değişiklikleri Kaydet şimdi")
        );
    }

    #[test]
    fn rejects_partial_broken_sentences() {
        let mut d = dict();
        // Düşük kapsama: yarı Türkçe yarı İngilizce "Tarzanca" üretmek yerine None dönmeli.
        assert_eq!(
            d.translate("Press Save to keep your important document safe forever"),
            None
        );
        assert_eq!(d.translate("Unknown Widget Settings"), None);
    }

    #[test]
    fn numbers_do_not_penalize_ui_labels() {
        let mut d = dict();
        assert_eq!(d.translate("Layer 1").as_deref(), Some("Katman 1"));
        assert_eq!(d.translate("Opacity 80%").as_deref(), Some("Opaklık 80%"));
    }

    #[test]
    fn plural_fallback() {
        let mut d = dict();
        assert_eq!(d.translate("Files").as_deref(), Some("Dosyalar"));
        assert_eq!(d.translate("windows").as_deref(), Some("pencereler"));
    }

    #[test]
    fn untranslatable_returns_none() {
        let mut d = dict();
        assert_eq!(d.translate("Blender 4.2"), None);
        assert_eq!(d.translate("   "), None);
    }

    #[test]
    fn tokenize_roundtrip() {
        let text = "Hello, world! It's 3:45 — ok?";
        let joined: String = tokenize(text).iter().map(|t| t.text).collect();
        assert_eq!(joined, text);
    }

    #[test]
    fn cache_returns_same_result() {
        let mut c = CachedTranslator::new(dict(), 2);
        assert_eq!(c.translate("Save").as_deref(), Some("Kaydet"));
        assert_eq!(c.translate("Save").as_deref(), Some("Kaydet"));
        assert_eq!(c.translate("Unknownword"), None);
        assert_eq!(c.translate("Delete").as_deref(), Some("Sil")); // kapasite aşımı → temizlenir
    }
}

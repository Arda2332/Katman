//! Saf Rust SentencePiece (`.spm`) + MarianMT `vocab.json` tokenizer'ı.
//!
//! C++ / `cmake` / `protobuf` derleyicisi gerektirmez; Windows MSVC üzerinde
//! ek araçsız derlenir.
//!
//! - `source.spm` (SentencePiece `ModelProto`) içinden parça listesi, skorlar
//!   ve model türü (Unigram veya BPE) doğrudan okunur.
//! - Unigram için Viterbi dinamik programlama, BPE için en yüksek skorlu
//!   çift birleştirme kullanılır.
//! - Çıkan parçalar `vocab.json` üzerinden MarianMT tamsayı kimliklerine
//!   eşlenir; çözümleme (decode) ters haritadan yapılır.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use anyhow::{bail, Context, Result};

const SPIECE_UNDERLINE: char = '\u{2581}'; // ▁

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelType {
    Unigram,
    Bpe,
}

/// MarianMT için kaynak kodlayıcı (`source.spm`) ve hedef çözücü (`vocab.json`).
pub struct MarianTokenizer {
    model_type: ModelType,
    /// Parça metni -> SentencePiece skoru (log-olasığı veya BPE önceliği).
    piece_scores: HashMap<String, f32>,
    /// En uzun parçanın bayt uzunluğu (Viterbi arama sınırlandırması için).
    max_piece_bytes: usize,
    /// Parça -> model token ID (`vocab.json`).
    piece_to_id: HashMap<String, i64>,
    /// Model token ID -> parça metni (`vocab.json` tersi).
    id_to_piece: Vec<Option<String>>,
    unk_id: i64,
    eos_id: i64,
    pad_id: i64,
}

impl MarianTokenizer {
    /// `source.spm` ve `vocab.json` dosyalarından tokenizer oluşturur.
    pub fn load(source_spm: &Path, vocab_json: &Path, eos_id: i64, pad_id: i64) -> Result<Self> {
        let spm_bytes = fs::read(source_spm)
            .with_context(|| format!("SentencePiece dosyası okunamadı: {}", source_spm.display()))?;
        let vocab_str = fs::read_to_string(vocab_json)
            .with_context(|| format!("Sözlük dosyası okunamadı: {}", vocab_json.display()))?;
        let piece_to_id: HashMap<String, i64> =
            serde_json::from_str(&vocab_str).context("vocab.json ayrıştırılamadı")?;

        Self::from_parts(&spm_bytes, piece_to_id, eos_id, pad_id)
    }

    fn from_parts(
        spm_bytes: &[u8],
        piece_to_id: HashMap<String, i64>,
        eos_id: i64,
        pad_id: i64,
    ) -> Result<Self> {
        let parsed = parse_model_proto(spm_bytes)?;
        if parsed.pieces.is_empty() {
            bail!("SentencePiece modelinde hiç parça bulunamadı");
        }

        let mut piece_scores = HashMap::with_capacity(parsed.pieces.len());
        let mut max_piece_bytes = 1usize;
        for p in parsed.pieces {
            // NORMAL (1) ve USER_DEFINED (4) parçalar segmentasyonda kullanılır.
            if p.piece_type == 1 || p.piece_type == 4 {
                max_piece_bytes = max_piece_bytes.max(p.piece.len());
                piece_scores.insert(p.piece, p.score);
            }
        }

        let max_id = piece_to_id.values().copied().max().unwrap_or(0).max(0) as usize;
        let mut id_to_piece = vec![None; max_id + 1];
        for (piece, &id) in &piece_to_id {
            if let Ok(idx) = usize::try_from(id) {
                if idx < id_to_piece.len() {
                    id_to_piece[idx] = Some(piece.clone());
                }
            }
        }

        let unk_id = piece_to_id
            .get("<unk>")
            .copied()
            .unwrap_or(1);

        Ok(Self {
            model_type: parsed.model_type,
            piece_scores,
            max_piece_bytes,
            piece_to_id,
            id_to_piece,
            unk_id,
            eos_id,
            pad_id,
        })
    }

    /// İngilizce kaynak metni MarianMT token kimliklerine çevirir (sonunda `eos_id`).
    pub fn encode(&self, text: &str) -> Vec<i64> {
        let normalized = normalize_input(text);
        if normalized.is_empty() {
            return vec![self.eos_id];
        }

        let pieces = match self.model_type {
            ModelType::Unigram => self.segment_unigram(&normalized),
            ModelType::Bpe => self.segment_bpe(&normalized),
        };

        let mut ids = Vec::with_capacity(pieces.len() + 1);
        for piece in pieces {
            let id = self.piece_to_id.get(&piece).copied().unwrap_or(self.unk_id);
            ids.push(id);
        }
        ids.push(self.eos_id);
        ids
    }

    /// Üretilen token kimliklerini okunabilir Türkçe metne dönüştürür.
    pub fn decode(&self, ids: &[i64]) -> String {
        let mut out = String::new();
        for &id in ids {
            if id == self.pad_id || id == self.eos_id {
                continue;
            }
            if let Ok(idx) = usize::try_from(id) {
                if let Some(Some(piece)) = self.id_to_piece.get(idx) {
                    if piece == "<pad>" || piece == "</s>" || piece == "<unk>" {
                        continue;
                    }
                    out.push_str(piece);
                }
            }
        }
        out.replace(SPIECE_UNDERLINE, " ").trim().to_owned()
    }

    /// Unigram Viterbi segmentasyonu (SentencePiece varsayılan algoritması).
    fn segment_unigram(&self, input: &str) -> Vec<String> {
        let n = input.len();
        let mut best_score = vec![f32::NEG_INFINITY; n + 1];
        let mut back_ptr = vec![0usize; n + 1];
        best_score[0] = 0.0;

        // Bilinmeyen tek karakter için ceza skoru.
        const UNK_PENALTY: f32 = -20.0;

        for (i, ch) in input.char_indices() {
            if !best_score[i].is_finite() {
                continue;
            }
            let ch_end = i + ch.len_utf8();
            let mut matched_any = false;

            let max_end = (i + self.max_piece_bytes).min(n);
            let mut end = ch_end;
            while end <= max_end {
                if input.is_char_boundary(end) {
                    let slice = &input[i..end];
                    if let Some(&score) = self.piece_scores.get(slice) {
                        let cand = best_score[i] + score;
                        if cand > best_score[end] {
                            best_score[end] = cand;
                            back_ptr[end] = i;
                        }
                        matched_any = true;
                    }
                }
                if end == max_end {
                    break;
                }
                end += input[end..].chars().next().map_or(1, char::len_utf8);
            }

            if !matched_any {
                let cand = best_score[i] + UNK_PENALTY;
                if cand > best_score[ch_end] {
                    best_score[ch_end] = cand;
                    back_ptr[ch_end] = i;
                }
            }
        }

        let mut pieces = Vec::new();
        let mut pos = n;
        while pos > 0 {
            let prev = back_ptr[pos];
            pieces.push(input[prev..pos].to_owned());
            pos = prev;
        }
        pieces.reverse();
        pieces
    }

    /// BPE açgözlü çift birleştirme (eğer `.spm` BPE modundaysa).
    fn segment_bpe(&self, input: &str) -> Vec<String> {
        let mut symbols: Vec<String> = input.chars().map(|c| c.to_string()).collect();
        loop {
            let mut best_idx = None;
            let mut best_score = f32::NEG_INFINITY;
            for i in 0..symbols.len().saturating_sub(1) {
                let merged = format!("{}{}", symbols[i], symbols[i + 1]);
                if let Some(&score) = self.piece_scores.get(&merged) {
                    if score > best_score {
                        best_score = score;
                        best_idx = Some(i);
                    }
                }
            }
            let Some(idx) = best_idx else {
                break;
            };
            let merged = format!("{}{}", symbols[idx], symbols[idx + 1]);
            symbols[idx] = merged;
            symbols.remove(idx + 1);
        }
        symbols
    }
}

/// Fazla boşlukları teke indirger ve SentencePiece `▁` öneki/ayırıcısı ekler.
fn normalize_input(text: &str) -> String {
    let trimmed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(trimmed.len() + 4);
    out.push(SPIECE_UNDERLINE);
    for ch in trimmed.chars() {
        if ch == ' ' {
            out.push(SPIECE_UNDERLINE);
        } else {
            out.push(ch);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Minimal Protobuf okuyucu (SentencePiece ModelProto)
// ---------------------------------------------------------------------------

struct RawPiece {
    piece: String,
    score: f32,
    piece_type: u32,
}

struct ParsedModelProto {
    pieces: Vec<RawPiece>,
    model_type: ModelType,
}

fn parse_model_proto(data: &[u8]) -> Result<ParsedModelProto> {
    let mut pos = 0;
    let mut pieces = Vec::new();
    let mut model_type = ModelType::Unigram;

    while pos < data.len() {
        let tag = read_varint(data, &mut pos)?;
        let field = tag >> 3;
        let wire = tag & 0x7;

        match (field, wire) {
            // repeated SentencePiece pieces = 1 (length-delimited)
            (1, 2) => {
                let slice = read_bytes(data, &mut pos)?;
                pieces.push(parse_sentence_piece(slice)?);
            }
            // optional TrainerSpec trainer_spec = 2 (length-delimited)
            (2, 2) => {
                let slice = read_bytes(data, &mut pos)?;
                if let Some(mt) = parse_trainer_model_type(slice)? {
                    model_type = mt;
                }
            }
            _ => skip_field(data, &mut pos, wire)?,
        }
    }

    Ok(ParsedModelProto { pieces, model_type })
}

fn parse_sentence_piece(data: &[u8]) -> Result<RawPiece> {
    let mut pos = 0;
    let mut piece = String::new();
    let mut score = 0.0f32;
    let mut piece_type = 1u32; // NORMAL

    while pos < data.len() {
        let tag = read_varint(data, &mut pos)?;
        let field = tag >> 3;
        let wire = tag & 0x7;

        match (field, wire) {
            (1, 2) => {
                let bytes = read_bytes(data, &mut pos)?;
                piece = String::from_utf8_lossy(bytes).into_owned();
            }
            (2, 5) => {
                score = read_f32(data, &mut pos)?;
            }
            (3, 0) => {
                piece_type = read_varint(data, &mut pos)? as u32;
            }
            _ => skip_field(data, &mut pos, wire)?,
        }
    }

    Ok(RawPiece { piece, score, piece_type })
}

fn parse_trainer_model_type(data: &[u8]) -> Result<Option<ModelType>> {
    let mut pos = 0;
    while pos < data.len() {
        let tag = read_varint(data, &mut pos)?;
        let field = tag >> 3;
        let wire = tag & 0x7;

        // optional ModelType model_type = 3 (UNIGRAM=1, BPE=2)
        if field == 3 && wire == 0 {
            let v = read_varint(data, &mut pos)?;
            return Ok(Some(if v == 2 { ModelType::Bpe } else { ModelType::Unigram }));
        }
        skip_field(data, &mut pos, wire)?;
    }
    Ok(None)
}

fn read_varint(data: &[u8], pos: &mut usize) -> Result<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        if *pos >= data.len() {
            bail!("Protobuf varint beklenmedik şekilde sonlandı");
        }
        let b = data[*pos];
        *pos += 1;
        result |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift >= 64 {
            bail!("Geçersiz protobuf varint");
        }
    }
}

fn read_bytes<'a>(data: &'a [u8], pos: &mut usize) -> Result<&'a [u8]> {
    let len = read_varint(data, pos)? as usize;
    let end = pos.checked_add(len).context("Protobuf uzunluk taşması")?;
    if end > data.len() {
        bail!("Protobuf dilimi dosya sınırını aşıyor");
    }
    let slice = &data[*pos..end];
    *pos = end;
    Ok(slice)
}

fn read_f32(data: &[u8], pos: &mut usize) -> Result<f32> {
    let end = pos.checked_add(4).context("Protobuf f32 taşması")?;
    if end > data.len() {
        bail!("Protobuf f32 eksik");
    }
    let arr: [u8; 4] = data[*pos..end].try_into().unwrap();
    *pos = end;
    Ok(f32::from_le_bytes(arr))
}

fn skip_field(data: &[u8], pos: &mut usize, wire: u64) -> Result<()> {
    match wire {
        0 => {
            let _ = read_varint(data, pos)?;
        }
        1 => {
            let end = pos.checked_add(8).context("Protobuf fixed64 taşması")?;
            if end > data.len() {
                bail!("Protobuf fixed64 eksik");
            }
            *pos = end;
        }
        2 => {
            let _ = read_bytes(data, pos)?;
        }
        5 => {
            let _ = read_f32(data, pos)?;
        }
        other => bail!("Desteklenmeyen protobuf wire türü: {other}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_varint(buf: &mut Vec<u8>, mut v: u64) {
        loop {
            let mut b = (v & 0x7F) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            buf.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn build_fake_spm(entries: &[(&str, f32)]) -> Vec<u8> {
        let mut out = Vec::new();
        for &(piece, score) in entries {
            let mut msg = Vec::new();
            // field 1: piece (wire 2)
            msg.push((1 << 3) | 2);
            push_varint(&mut msg, piece.len() as u64);
            msg.extend_from_slice(piece.as_bytes());
            // field 2: score (wire 5)
            msg.push((2 << 3) | 5);
            msg.extend_from_slice(&score.to_le_bytes());
            // field 3: type = NORMAL (1)
            msg.push(3 << 3);
            msg.push(1);

            out.push((1 << 3) | 2);
            push_varint(&mut out, msg.len() as u64);
            out.extend_from_slice(&msg);
        }
        out
    }

    #[test]
    fn unigram_encode_and_decode_roundtrip() {
        let spm = build_fake_spm(&[
            ("▁Hello", -1.0),
            ("▁world", -1.2),
            ("▁He", -3.0),
            ("llo", -3.0),
            ("!", -0.5),
        ]);
        let vocab = HashMap::from([
            ("<unk>".to_owned(), 1),
            ("▁Hello".to_owned(), 10),
            ("▁world".to_owned(), 11),
            ("!".to_owned(), 12),
            ("</s>".to_owned(), 43741),
        ]);
        let tok = MarianTokenizer::from_parts(&spm, vocab, 43741, 57059).unwrap();

        let ids = tok.encode("Hello world!");
        assert_eq!(ids, vec![10, 11, 12, 43741]);
        assert_eq!(tok.decode(&ids), "Hello world!");
    }
}

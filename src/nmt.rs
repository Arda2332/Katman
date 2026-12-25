//! CPU üzerinde çalışan, taşınabilir (portable) ONNX NMT çeviri motoru.
//!
//! - `ort` (ONNX Runtime) ile yalnızca **CPUExecutionProvider** kullanır;
//!   GPU'ya asla dokunmaz (Blender vb. render uygulamaları etkilenmez).
//! - İş parçacığı sayısı 2–4 çekirdek ile sınırlandırılır (`with_intra_threads`).
//! - MarianMT (`Helsinki-NLP/opus-mt-tc-big-en-tr` INT8) kodlayıcı + KV-önbellekli
//!   birleşik çözücü (`decoder_model_merged.int8.onnx`) ile açgözlü (greedy)
//!   çözümleme yapar.

use std::borrow::Cow;
use std::fs;
use std::path::Path;

use anyhow::{bail, Context, Result};
use ort::session::builder::GraphOptimizationLevel;
use ort::session::{Session, SessionInputValue};
use ort::value::{DynValue, Tensor};
use serde::Deserialize;

use crate::spm::MarianTokenizer;
use crate::translator::Translator;

/// Tek bir OCR satırı için üretilebilecek en fazla hedef token sayısı.
const MAX_GENERATED_TOKENS: usize = 96;

/// `config.json` içinden okunan MarianMT mimari parametreleri.
#[derive(Debug, Deserialize)]
struct MarianConfig {
    decoder_layers: usize,
    decoder_attention_heads: usize,
    d_model: usize,
    decoder_start_token_id: i64,
    eos_token_id: i64,
    pad_token_id: i64,
    #[serde(default)]
    bad_words_ids: Vec<Vec<i64>>,
}

/// CPU tabanlı yerel ONNX EN→TR çevirmeni.
pub struct OnnxNmtTranslator {
    encoder: Session,
    decoder: Session,
    tokenizer: MarianTokenizer,
    config: MarianConfig,
    /// Tek token'lık yasak kimlikler (ör. `pad_token_id`).
    banned_ids: Vec<i64>,
}

impl OnnxNmtTranslator {
    /// Verilen klasördeki (`models/opus-mt-en-tr`) ONNX ve tokenizer dosyalarını yükler.
    pub fn load(model_dir: &Path) -> Result<Self> {
        let cfg_text = fs::read_to_string(model_dir.join("config.json"))
            .context("Model config.json okunamadı")?;
        let config: MarianConfig =
            serde_json::from_str(&cfg_text).context("Model config.json ayrıştırılamadı")?;

        let tokenizer = MarianTokenizer::load(
            &model_dir.join("source.spm"),
            &model_dir.join("vocab.json"),
            config.eos_token_id,
            config.pad_token_id,
        )?;

        // Render / arka plan görevlerini boğmamak için 2-4 CPU çekirdeğiyle sınırla.
        let intra_threads = std::thread::available_parallelism()
            .map(|n| n.get() / 2)
            .unwrap_or(2)
            .clamp(2, 4);

        let encoder = build_cpu_session(&model_dir.join("encoder_model.int8.onnx"), intra_threads)
            .context("ONNX kodlayıcı (encoder) yüklenemedi")?;
        let decoder = build_cpu_session(
            &model_dir.join("decoder_model_merged.int8.onnx"),
            intra_threads,
        )
        .context("ONNX çözücü (decoder) yüklenemedi")?;

        let mut banned_ids = vec![config.pad_token_id];
        for seq in &config.bad_words_ids {
            if seq.len() == 1 && !banned_ids.contains(&seq[0]) {
                banned_ids.push(seq[0]);
            }
        }

        Ok(Self {
            encoder,
            decoder,
            tokenizer,
            config,
            banned_ids,
        })
    }

    fn translate_inner(&mut self, text: &str) -> Result<Option<String>> {
        let input_ids = self.tokenizer.encode(text);
        let src_len = input_ids.len();
        if src_len <= 1 {
            return Ok(None);
        }

        // 1) Kodlayıcı (Encoder)
        let enc_ids = Tensor::from_array(([1usize, src_len], input_ids))?;
        let enc_mask = Tensor::from_array(([1usize, src_len], vec![1i64; src_len]))?;

        let enc_inputs: Vec<(Cow<'_, str>, SessionInputValue<'_>)> = vec![
            (Cow::Borrowed("input_ids"), (&enc_ids).into()),
            (Cow::Borrowed("attention_mask"), (&enc_mask).into()),
        ];
        let mut enc_outputs = self.encoder.run(enc_inputs)?;
        let encoder_hidden = enc_outputs
            .remove("last_hidden_state")
            .context("Encoder çıktısında 'last_hidden_state' bulunamadı")?;

        // 2) Birleşik çözücü (Decoder) + KV-cache döngüsü
        let layers = self.config.decoder_layers;
        let heads = self.config.decoder_attention_heads;
        let head_dim = self.config.d_model / heads.max(1);
        let max_steps = (src_len * 2 + 16).min(MAX_GENERATED_TOKENS);

        let mut generated: Vec<i64> = Vec::with_capacity(max_steps);
        let mut current_token = self.config.decoder_start_token_id;

        // İlk adımda boş KV tensörleri gönderilir; sonraki adımlarda present.* geri beslenir.
        let mut decoder_kv: Option<Vec<(DynValue, DynValue)>> = None;
        let mut encoder_kv: Option<Vec<(DynValue, DynValue)>> = None;

        // `ort` 2.0 `from_array` tüm boyutların >= 1 olmasını ister.
        // 0. adımda (`use_cache_branch = false`) ONNX `If` düğümü `past_key_values`
        // içeriğini kullanmaz; tek bir [1, heads, 1, head_dim] sıfır tensörü
        // tüm yer tutucu girdilere referans olarak verilebilir.
        let dummy_kv = Tensor::from_array((
            [1usize, heads, 1usize, head_dim],
            vec![0.0f32; heads * head_dim],
        ))?;

        for step in 0..max_steps {
            let use_cache = step > 0;
            let dec_ids = Tensor::from_array(([1usize, 1usize], vec![current_token]))?;
            let use_cache_tensor = Tensor::from_array(([1usize], vec![use_cache]))?;

            let mut inputs: Vec<(Cow<'_, str>, SessionInputValue<'_>)> =
                Vec::with_capacity(4 + layers * 4);
            inputs.push((Cow::Borrowed("input_ids"), (&dec_ids).into()));
            inputs.push((Cow::Borrowed("encoder_attention_mask"), (&enc_mask).into()));
            inputs.push((
                Cow::Borrowed("encoder_hidden_states"),
                (&encoder_hidden).into(),
            ));
            inputs.push((Cow::Borrowed("use_cache_branch"), (&use_cache_tensor).into()));

            if use_cache {
                let d_kv = decoder_kv.as_ref().expect("decoder KV must exist for step > 0");
                let e_kv = encoder_kv.as_ref().expect("encoder KV must exist for step > 0");
                for i in 0..layers {
                    inputs.push((
                        Cow::Owned(format!("past_key_values.{i}.decoder.key")),
                        (&d_kv[i].0).into(),
                    ));
                    inputs.push((
                        Cow::Owned(format!("past_key_values.{i}.decoder.value")),
                        (&d_kv[i].1).into(),
                    ));
                    inputs.push((
                        Cow::Owned(format!("past_key_values.{i}.encoder.key")),
                        (&e_kv[i].0).into(),
                    ));
                    inputs.push((
                        Cow::Owned(format!("past_key_values.{i}.encoder.value")),
                        (&e_kv[i].1).into(),
                    ));
                }
            } else {
                for i in 0..layers {
                    inputs.push((
                        Cow::Owned(format!("past_key_values.{i}.decoder.key")),
                        (&dummy_kv).into(),
                    ));
                    inputs.push((
                        Cow::Owned(format!("past_key_values.{i}.decoder.value")),
                        (&dummy_kv).into(),
                    ));
                    inputs.push((
                        Cow::Owned(format!("past_key_values.{i}.encoder.key")),
                        (&dummy_kv).into(),
                    ));
                    inputs.push((
                        Cow::Owned(format!("past_key_values.{i}.encoder.value")),
                        (&dummy_kv).into(),
                    ));
                }
            }

            let mut outputs = self.decoder.run(inputs)?;

            let next_token = {
                let logits = outputs
                    .get("logits")
                    .context("Decoder çıktısında 'logits' bulunamadı")?;
                let (shape, data) = logits.try_extract_tensor::<f32>()?;
                argmax_last_step(shape, data, &self.banned_ids)?
            };

            if next_token == self.config.eos_token_id {
                break;
            }
            generated.push(next_token);
            current_token = next_token;

            // Decoder KV her adımda güncellenir.
            let mut next_d_kv = Vec::with_capacity(layers);
            for i in 0..layers {
                let k = outputs
                    .remove(format!("present.{i}.decoder.key"))
                    .with_context(|| format!("present.{i}.decoder.key eksik"))?;
                let v = outputs
                    .remove(format!("present.{i}.decoder.value"))
                    .with_context(|| format!("present.{i}.decoder.value eksik"))?;
                next_d_kv.push((k, v));
            }
            decoder_kv = Some(next_d_kv);

            // Encoder cross-attention KV yalnızca 0. adımda hesaplanır, sonra sabit kalır.
            if !use_cache {
                let mut next_e_kv = Vec::with_capacity(layers);
                for i in 0..layers {
                    let k = outputs
                        .remove(format!("present.{i}.encoder.key"))
                        .with_context(|| format!("present.{i}.encoder.key eksik"))?;
                    let v = outputs
                        .remove(format!("present.{i}.encoder.value"))
                        .with_context(|| format!("present.{i}.encoder.value eksik"))?;
                    next_e_kv.push((k, v));
                }
                encoder_kv = Some(next_e_kv);
            }
        }

        let decoded = self.tokenizer.decode(&generated);
        if decoded.is_empty() {
            Ok(None)
        } else {
            Ok(Some(decoded))
        }
    }
}

impl Translator for OnnxNmtTranslator {
    fn name(&self) -> &str {
        "onnx-nmt-cpu"
    }

    fn translate(&mut self, text: &str) -> Option<String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        match self.translate_inner(trimmed) {
            Ok(res) => res,
            Err(err) => {
                crate::diagnostics::log_error("nmt::translate", &err);
                if cfg!(debug_assertions) {
                    eprintln!("[katman] NMT çeviri hatası: {err:#}");
                }
                None
            }
        }
    }
}

/// GPU sağlayıcısı olmadan, sınırlı çekirdekli saf CPU oturumu oluşturur.
fn build_cpu_session(path: &Path, intra_threads: usize) -> Result<Session> {
    let session = Session::builder()?
        .with_optimization_level(GraphOptimizationLevel::Level3)?
        .with_intra_threads(intra_threads)?
        .with_inter_threads(1)?
        .with_memory_pattern(true)?
        .commit_from_file(path)?;
    Ok(session)
}

/// `[1, seq, vocab]` şeklindeki logit tensörünün son adımından en yüksek olasılıklı
/// (yasaklı olmayan) token kimliğini seçer.
fn argmax_last_step(shape: &[i64], data: &[f32], banned: &[i64]) -> Result<i64> {
    if shape.len() != 3 || shape[2] <= 0 {
        bail!("Beklenmeyen logits şekli: {shape:?}");
    }
    let vocab = shape[2] as usize;
    if data.len() < vocab {
        bail!("Logits veri uzunluğu sözlük boyutundan küçük");
    }
    let slice = &data[data.len() - vocab..];

    let mut best_id = 0usize;
    let mut best_val = f32::NEG_INFINITY;
    for (idx, &val) in slice.iter().enumerate() {
        if val > best_val && !banned.contains(&(idx as i64)) {
            best_val = val;
            best_id = idx;
        }
    }
    Ok(best_id as i64)
}

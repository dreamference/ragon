//! The SigLIP embedder in process, on ONNX Runtime (bar row W5; owner answers Q12, Q25): DirectML
//! on the GPU where the build has it and the device takes it, otherwise the CPU. The model is the
//! Linux node's (`google/siglip-base-patch16-224`), as its ONNX text and vision towers plus the
//! tokenizer, shipped in the release download (Q42) and installed under the node's model store.
//!
//! The recipe is SigLIP's (and the macOS embedder's, `siglip_onnx_server.py`): text lowercased,
//! tokenized with the end token, cut or padded with id 1 to 64; images decoded to RGB, resized to
//! 224 x 224 bicubic, scaled to [-1, 1], channels first; each tower's pooled output, compared by
//! cosine.

use std::path::Path;
use std::sync::Mutex;

use image::imageops::FilterType;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use tokenizers::Tokenizer;

use crate::upstream::{Embedder, cosine};

pub const IMAGE_SIZE: u32 = 224;
pub const TEXT_LENGTH: usize = 64;
pub const PAD_ID: i64 = 1;
pub const TEXT_MODEL: &str = "text_model.onnx";
pub const VISION_MODEL: &str = "vision_model.onnx";
pub const TOKENIZER: &str = "tokenizer.json";

/// Where the towers run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    DirectMl,
    Cpu,
}

pub struct OnnxEmbedder {
    text: Mutex<Session>,
    vision: Mutex<Session>,
    tokenizer: Tokenizer,
    pub device: Device,
}

fn session(path: &Path, gpu: bool) -> Result<(Session, Device), String> {
    let builder = || {
        Session::builder()
            .and_then(|b| b.with_optimization_level(GraphOptimizationLevel::Level3).map_err(Into::into))
            .map_err(|e| format!("{}: {e}", path.display()))
    };
    #[cfg(all(windows, feature = "directml"))]
    if gpu {
        let gpu_session = builder()?
            .with_execution_providers([ort::ep::DirectML::default().build().error_on_failure()])
            .map_err(|e| e.to_string())
            .and_then(|mut b| b.commit_from_file(path).map_err(|e| e.to_string()));
        if let Ok(s) = gpu_session {
            return Ok((s, Device::DirectMl));
        }
    }
    let _ = gpu;
    let session = builder()?.commit_from_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((session, Device::Cpu))
}

/// The tower's pooled output: `pooler_output` when the export names it, else its first output.
fn pooled(outputs: &ort::session::SessionOutputs<'_>, rows: usize) -> Result<Vec<Vec<f32>>, String> {
    let value = if outputs.contains_key("pooler_output") { &outputs["pooler_output"] } else { &outputs[0] };
    let (shape, data) = value.try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
    if shape.len() != 2 || shape[0] as usize != rows {
        return Err(format!("unexpected embedding shape {shape:?}"));
    }
    Ok(data.chunks(shape[1] as usize).map(<[f32]>::to_vec).collect())
}

/// The 64 token ids of a text.
pub fn token_ids(tokenizer: &Tokenizer, text: &str) -> Result<Vec<i64>, String> {
    let encoding = tokenizer.encode(text.to_lowercase(), true).map_err(|e| e.to_string())?;
    let mut ids: Vec<i64> = encoding.get_ids().iter().take(TEXT_LENGTH).map(|&i| i64::from(i)).collect();
    ids.resize(TEXT_LENGTH, PAD_ID);
    Ok(ids)
}

/// An image as the vision tower takes it: 3 x 224 x 224, channels first, in [-1, 1].
pub fn preprocess(payload: &[u8]) -> Result<Vec<f32>, String> {
    let rgb = image::load_from_memory(payload).map_err(|e| e.to_string())?.to_rgb8();
    let resized = image::imageops::resize(&rgb, IMAGE_SIZE, IMAGE_SIZE, FilterType::CatmullRom);
    let plane = (IMAGE_SIZE * IMAGE_SIZE) as usize;
    let mut out = vec![0.0f32; 3 * plane];
    for (i, pixel) in resized.pixels().enumerate() {
        for c in 0..3 {
            out[c * plane + i] = f32::from(pixel.0[c]) / 127.5 - 1.0;
        }
    }
    Ok(out)
}

impl OnnxEmbedder {
    /// Loads the towers and the tokenizer from a model folder; `gpu` tries DirectML first.
    pub fn load(dir: &Path, gpu: bool) -> Result<OnnxEmbedder, String> {
        let (text, text_device) = session(&dir.join(TEXT_MODEL), gpu)?;
        let (vision, vision_device) = session(&dir.join(VISION_MODEL), gpu)?;
        let tokenizer = Tokenizer::from_file(dir.join(TOKENIZER)).map_err(|e| e.to_string())?;
        let device = if text_device == Device::DirectMl && vision_device == Device::DirectMl { Device::DirectMl } else { Device::Cpu };
        Ok(OnnxEmbedder { text: Mutex::new(text), vision: Mutex::new(vision), tokenizer, device })
    }

    pub fn embed_texts(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let mut ids = Vec::with_capacity(texts.len() * TEXT_LENGTH);
        for t in texts {
            ids.extend(token_ids(&self.tokenizer, t)?);
        }
        let input = Tensor::from_array(([texts.len(), TEXT_LENGTH], ids)).map_err(|e| e.to_string())?;
        let mut session = self.text.lock().map_err(|_| "text tower poisoned")?;
        let name = session.inputs()[0].name().to_string();
        let outputs = session.run(ort::inputs![name => input]).map_err(|e| e.to_string())?;
        pooled(&outputs, texts.len())
    }

    pub fn embed_images(&self, images: &[Vec<u8>]) -> Result<Vec<Vec<f32>>, String> {
        let mut pixels = Vec::with_capacity(images.len() * 3 * (IMAGE_SIZE * IMAGE_SIZE) as usize);
        for image in images {
            pixels.extend(preprocess(image)?);
        }
        let shape = [images.len(), 3, IMAGE_SIZE as usize, IMAGE_SIZE as usize];
        let input = Tensor::from_array((shape, pixels)).map_err(|e| e.to_string())?;
        let mut session = self.vision.lock().map_err(|_| "vision tower poisoned")?;
        let name = session.inputs()[0].name().to_string();
        let outputs = session.run(ort::inputs![name => input]).map_err(|e| e.to_string())?;
        pooled(&outputs, images.len())
    }
}

impl Embedder for OnnxEmbedder {
    fn score(&self, query: &str, thumbnails: &[Vec<u8>]) -> Result<Vec<f32>, String> {
        let text = self.embed_texts(&[query.to_string()])?;
        // An undecodable thumbnail scores lowest rather than failing the whole pre-filter.
        let mut scores = vec![f32::MIN; thumbnails.len()];
        let decodable: Vec<usize> = (0..thumbnails.len()).filter(|&i| preprocess(&thumbnails[i]).is_ok()).collect();
        if decodable.is_empty() {
            return Ok(scores);
        }
        let vectors = self.embed_images(&decodable.iter().map(|&i| thumbnails[i].clone()).collect::<Vec<_>>())?;
        for (slot, vector) in decodable.into_iter().zip(vectors) {
            scores[slot] = cosine(&text[0], &vector);
        }
        Ok(scores)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preprocessing_is_channels_first_in_minus_one_to_one() {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(10, 20, image::Rgb([255, 0, 128])));
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let out = preprocess(png.get_ref()).unwrap();
        let plane = (IMAGE_SIZE * IMAGE_SIZE) as usize;
        assert_eq!(out.len(), 3 * plane);
        assert!((out[0] - 1.0).abs() < 1e-6 && (out[plane] + 1.0).abs() < 1e-6 && out[2 * plane].abs() < 0.01);
        assert!(preprocess(b"junk").is_err());
    }

    fn solid(rgb: [u8; 3]) -> Vec<u8> {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(64, 64, image::Rgb(rgb)));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// With the real model (`RAGON_SIGLIP_TEST_MODEL_DIR`, the files of model.json): 768-wide
    /// vectors, and a colour query ranks the image of that colour first.
    #[test]
    fn the_real_model_embeds_and_ranks_colours() {
        let Ok(dir) = std::env::var("RAGON_SIGLIP_TEST_MODEL_DIR") else {
            // A release-gate run (RAGON_RELEASE_GATE=1) must have the model: fail, never report ok unrun.
            assert!(std::env::var("RAGON_RELEASE_GATE").map_or(true, |v| v != "1"), "RAGON_RELEASE_GATE=1 but RAGON_SIGLIP_TEST_MODEL_DIR is unset");
            return;
        };
        let embedder = OnnxEmbedder::load(Path::new(&dir), false).unwrap();
        assert_eq!(embedder.device, Device::Cpu);
        let texts = embedder.embed_texts(&["a red square".into(), "a blue square".into()]).unwrap();
        assert_eq!((texts.len(), texts[0].len()), (2, 768));
        let images = [solid([220, 20, 20]), solid([20, 40, 220])];
        let red = embedder.score("a red square", &images).unwrap();
        let blue = embedder.score("a blue square", &images).unwrap();
        assert!(red[0] > red[1] && blue[1] > blue[0], "red {red:?} blue {blue:?}");
        assert_eq!(embedder.score("x", &[b"junk".to_vec()]).unwrap(), vec![f32::MIN]);
    }
}

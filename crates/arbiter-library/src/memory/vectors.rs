use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

use serde::Serialize;
use sha2::{Digest, Sha256};
use tokenizers::{Tokenizer, TruncationParams};
use tract_onnx::prelude::*;
use uuid::Uuid;

use super::MemoryRecord;
use crate::{LibraryLayout, document};

const MODEL_ID: &str = "paraphrase-multilingual-MiniLM-L12-v2";
const MODEL_REVISION: &str = "e8f8c211226b894fcb81acc59f3b34ba3efd5f42";
const MODEL_SIZE: u64 = 470_301_610;
const MODEL_SHA: &str = "10f7a088420252b26caf819236ca2c9d2987afd0fc06fec7553b542a5655a05a";
const TOKENIZER_SIZE: u64 = 9_081_518;
const TOKENIZER_SHA: &str = "2c3387be76557bd40970cec13153b3bbf80407865484b209e655e5e4729076b8";
const CACHE_HEADER: &[u8] = b"arbiter-memory-vectors-1\0";
const SEQUENCE: usize = 128;
const DIMENSIONS: usize = 384;
const MAX_CACHE_ENTRIES: usize = 20_000;
const ENTRY_BYTES: usize = 16 + 32 + DIMENSIONS * 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelStatus {
    Missing,
    Ready,
}

fn arbiter_root(layout: &LibraryLayout) -> &Path {
    layout.root().parent().unwrap_or_else(|| layout.root())
}

fn model_directory(layout: &LibraryLayout) -> PathBuf {
    arbiter_root(layout).join("tools/models").join(MODEL_ID)
}

pub fn model_status(layout: &LibraryLayout) -> ModelStatus {
    let directory = model_directory(layout);
    if directory
        .join("model.onnx")
        .metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() == MODEL_SIZE)
        && directory
            .join("tokenizer.json")
            .metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() == TOKENIZER_SIZE)
    {
        ModelStatus::Ready
    } else {
        ModelStatus::Missing
    }
}

/// 从固定修订下载并校验内容。旧模型在两个新文件均验证前保持可读。
pub fn download_model(layout: &LibraryLayout) -> io::Result<()> {
    let directory = model_directory(layout);
    fs::create_dir_all(&directory)?;
    let _lock = document::write_lock(&directory, ".download.lock")?;
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(io::Error::other)?;
    let mut downloaded = Vec::new();
    for (name, upstream, size, checksum) in [
        ("model.onnx", "onnx/model.onnx", MODEL_SIZE, MODEL_SHA),
        (
            "tokenizer.json",
            "tokenizer.json",
            TOKENIZER_SIZE,
            TOKENIZER_SHA,
        ),
    ] {
        let target = directory.join(name);
        if matches!(verified_file(&target, size, checksum), Ok(true)) {
            continue;
        }
        let url = format!(
            "https://huggingface.co/sentence-transformers/{MODEL_ID}/resolve/{MODEL_REVISION}/{upstream}"
        );
        let response = client
            .get(url)
            .send()
            .and_then(|response| response.error_for_status())
            .map_err(io::Error::other)?;
        let mut source = response.take(size + 1);
        let mut file = tempfile::NamedTempFile::new_in(&directory)?;
        let mut hash = Sha256::new();
        let mut length = 0;
        let mut buffer = [0; 64 * 1024];
        loop {
            let count = source.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            file.write_all(&buffer[..count])?;
            hash.update(&buffer[..count]);
            length += count as u64;
        }
        if length != size || format!("{:x}", hash.finalize()) != checksum {
            return Err(document::invalid(
                "downloaded memory model checksum or length mismatch",
            ));
        }
        file.as_file().sync_all()?;
        downloaded.push((file, target));
    }
    for (file, target) in downloaded {
        file.persist(target).map_err(|error| error.error)?;
    }
    Ok(())
}

fn verified_file(path: &Path, size: u64, checksum: &str) -> io::Result<bool> {
    let mut file = fs::File::open(path)?;
    if file.metadata()?.len() != size {
        return Ok(false);
    }
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()) == checksum)
}

enum Input {
    Tokens,
    Mask,
    Segments,
}

struct Model {
    tokenizer: Tokenizer,
    inputs: Vec<Input>,
    network: TypedRunnableModel<TypedModel>,
    pad_id: i64,
}

static MODEL: Mutex<Option<(PathBuf, Model)>> = Mutex::new(None);

impl Model {
    fn load(directory: &Path) -> io::Result<Self> {
        let onnx = directory.join("model.onnx");
        let tokenizer = directory.join("tokenizer.json");
        if !verified_file(&onnx, MODEL_SIZE, MODEL_SHA)?
            || !verified_file(&tokenizer, TOKENIZER_SIZE, TOKENIZER_SHA)?
        {
            return Err(document::invalid(
                "local memory model checksum or length mismatch",
            ));
        }
        let mut tokenizer = Tokenizer::from_file(tokenizer).map_err(io::Error::other)?;
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length: SEQUENCE,
                ..Default::default()
            }))
            .map_err(io::Error::other)?;
        let pad_id = i64::from(
            tokenizer
                .token_to_id("<pad>")
                .ok_or_else(|| document::invalid("memory tokenizer has no padding token"))?,
        );
        let mut graph = tract_onnx::onnx()
            .model_for_path(onnx)
            .map_err(io::Error::other)?;
        let outlets = graph.input_outlets().map_err(io::Error::other)?.to_vec();
        let mut inputs = Vec::new();
        for (index, outlet) in outlets.iter().enumerate() {
            inputs.push(match graph.node(outlet.node).name.as_str() {
                "input_ids" => Input::Tokens,
                "attention_mask" => Input::Mask,
                "token_type_ids" => Input::Segments,
                _ => return Err(document::invalid("unknown memory ONNX model input")),
            });
            graph
                .set_input_fact(
                    index,
                    InferenceFact::dt_shape(i64::datum_type(), tvec![1, SEQUENCE]),
                )
                .map_err(io::Error::other)?;
        }
        let network = graph
            .into_optimized()
            .and_then(|graph| graph.into_runnable())
            .map_err(io::Error::other)?;
        Ok(Self {
            tokenizer,
            inputs,
            network,
            pad_id,
        })
    }

    fn embed(&self, text: &str) -> io::Result<[f32; DIMENSIONS]> {
        let encoding = self
            .tokenizer
            .encode(text, true)
            .map_err(io::Error::other)?;
        let tokens = encoding.get_ids();
        let token_count = tokens.len().min(SEQUENCE);
        let mut inputs = TVec::new();
        for input in &self.inputs {
            let mut values = match input {
                Input::Tokens => [self.pad_id; SEQUENCE],
                _ => [0; SEQUENCE],
            };
            for (index, value) in values.iter_mut().take(token_count).enumerate() {
                *value = match input {
                    Input::Tokens => i64::from(tokens[index]),
                    Input::Mask => i64::from(encoding.get_attention_mask()[index]),
                    Input::Segments => i64::from(encoding.get_type_ids()[index]),
                };
            }
            inputs.push(
                Tensor::from_shape(&[1, SEQUENCE], &values)
                    .map_err(io::Error::other)?
                    .into(),
            );
        }
        let outputs = self.network.run(inputs).map_err(io::Error::other)?;
        let tensor = outputs
            .first()
            .ok_or_else(|| document::invalid("memory ONNX model returned no output"))?;
        let mut embedding = [0_f32; DIMENSIONS];
        let data = tensor.as_slice::<f32>().map_err(io::Error::other)?;
        match tensor.shape() {
            [1, DIMENSIONS] => embedding.copy_from_slice(data),
            [1, SEQUENCE, DIMENSIONS] => {
                for (position, row) in data.chunks_exact(DIMENSIONS).take(token_count).enumerate() {
                    if encoding.get_attention_mask()[position] != 0 {
                        for (total, component) in embedding.iter_mut().zip(row) {
                            *total += component;
                        }
                    }
                }
            }
            _ => {
                return Err(document::invalid(
                    "unexpected memory ONNX embedding dimensions",
                ));
            }
        }
        let norm = embedding
            .iter()
            .map(|component| component * component)
            .sum::<f32>()
            .sqrt();
        if !norm.is_finite() || norm == 0.0 {
            return Err(document::invalid(
                "memory ONNX model produced an invalid embedding",
            ));
        }
        for component in &mut embedding {
            *component /= norm;
        }
        Ok(embedding)
    }
}

type Cache = BTreeMap<Uuid, ([u8; 32], [f32; DIMENSIONS])>;

fn read_cache(path: &Path) -> io::Result<Cache> {
    let mut data = Vec::new();
    let limit = CACHE_HEADER.len() + MAX_CACHE_ENTRIES * ENTRY_BYTES;
    match fs::File::open(path) {
        Ok(file) => file.take(limit as u64 + 1).read_to_end(&mut data)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Cache::new()),
        Err(error) => return Err(error),
    };
    let Some(data) = data.strip_prefix(CACHE_HEADER) else {
        return Ok(Cache::new());
    };
    if data.len() > MAX_CACHE_ENTRIES * ENTRY_BYTES || data.len() % ENTRY_BYTES != 0 {
        return Ok(Cache::new());
    }
    let mut cache = Cache::new();
    for entry in data.chunks_exact(ENTRY_BYTES) {
        let mut vector = [0_f32; DIMENSIONS];
        for (component, raw) in vector.iter_mut().zip(entry[48..].chunks_exact(4)) {
            *component = f32::from_le_bytes(raw.try_into().unwrap());
        }
        if vector.iter().all(|component| component.is_finite()) {
            cache.insert(
                Uuid::from_bytes(entry[..16].try_into().unwrap()),
                (entry[16..48].try_into().unwrap(), vector),
            );
        }
    }
    Ok(cache)
}

fn write_cache(path: &Path, cache: &Cache) -> io::Result<()> {
    let mut bytes = Vec::with_capacity(CACHE_HEADER.len() + cache.len() * ENTRY_BYTES);
    bytes.extend_from_slice(CACHE_HEADER);
    for (id, (digest, vector)) in cache {
        bytes.extend_from_slice(id.as_bytes());
        bytes.extend_from_slice(digest);
        for component in vector {
            bytes.extend_from_slice(&component.to_le_bytes());
        }
    }
    arbiter_workspace::atomic_write_bytes(path, &bytes, true).map_err(io::Error::other)
}

pub(super) fn rank(
    layout: &LibraryLayout,
    query: &str,
    documents: &[MemoryRecord],
) -> io::Result<Vec<usize>> {
    let directory = model_directory(layout);
    let mut cached_model = MODEL
        .lock()
        .map_err(|error| io::Error::other(error.to_string()))?;
    if cached_model
        .as_ref()
        .is_none_or(|(path, _)| *path != directory)
    {
        *cached_model = Some((directory.clone(), Model::load(&directory)?));
    }
    let model = &cached_model.as_ref().unwrap().1;
    let query = model.embed(query)?;
    let cache_path = arbiter_root(layout).join("cache/memory_vectors_v1.bin");
    let mut cache = read_cache(&cache_path).unwrap_or_default();
    let mut updated = false;
    let mut scores = Vec::new();
    for (index, record) in documents.iter().enumerate() {
        let id = record.metadata.id;
        let mut hash = Sha256::new();
        hash.update(record.metadata.title.as_bytes());
        hash.update([0]);
        hash.update(record.content.as_bytes());
        let digest: [u8; 32] = hash.finalize().into();
        let vector = match cache.get(&id) {
            Some((previous, vector)) if *previous == digest => *vector,
            _ => {
                let vector =
                    model.embed(&format!("{}\n{}", record.metadata.title, record.content))?;
                if cache.len() < MAX_CACHE_ENTRIES || cache.contains_key(&id) {
                    cache.insert(id, (digest, vector));
                    updated = true;
                }
                vector
            }
        };
        let score = query
            .iter()
            .zip(vector)
            .map(|(left, right)| left * right)
            .sum::<f32>();
        scores.push((index, score));
    }
    if updated {
        let _ = write_cache(&cache_path, &cache);
    }
    scores.sort_by(|left, right| {
        right
            .1
            .total_cmp(&left.1)
            .then_with(|| left.0.cmp(&right.0))
    });
    Ok(scores.into_iter().map(|(index, _)| index).collect())
}

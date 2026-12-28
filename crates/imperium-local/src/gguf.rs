//! Reads the metadata header of a GGUF file: enough to describe a model and plan its memory
//! without loading its weights. Large arrays (the tokenizer's vocabulary) are skipped, not read.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

const MAGIC: &[u8; 4] = b"GGUF";
/// Longest metadata string kept; longer ones (chat templates) are skipped.
const MAX_STRING: u64 = 64 * 1024;

/// What the header says about a model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GgufInfo {
    pub version: u32,
    pub architecture: Option<String>,
    pub name: Option<String>,
    /// Transformer blocks.
    pub block_count: Option<u64>,
    pub embedding_length: Option<u64>,
    pub head_count: Option<u64>,
    /// Key/value heads; fewer than `head_count` with grouped-query attention.
    pub head_count_kv: Option<u64>,
    /// Per-head key size, when the model declares it.
    pub key_length: Option<u64>,
    pub value_length: Option<u64>,
    /// Longest context the model was trained for.
    pub context_length: Option<u64>,
    /// `attention.sliding_window`: the window of the layers with sliding-window attention.
    pub sliding_window: Option<u64>,
    /// `attention.sliding_window_pattern` as a number: every n-th layer has full attention.
    pub sliding_window_period: Option<u64>,
    /// `attention.sliding_window_pattern` as one flag per layer: the layers with a window.
    pub sliding_window_layers: Option<Vec<bool>>,
    /// `attention.kv_lora_rank`: multi-head latent attention (DeepSeek), whose cache holds the
    /// compressed latent and the rotary part instead of keys and values per head.
    pub kv_lora_rank: Option<u64>,
    /// `rope.dimension_count`: the rotary part of a head.
    pub rope_dimension_count: Option<u64>,
    /// The architecture has state-space (`ssm.*`) layers beside attention: a hybrid model.
    pub ssm: bool,
    /// `full_attention_interval`: in a hybrid model with linear-attention or state-space layers
    /// (Qwen3-Next, Qwen3.5), every n-th layer is full attention and holds a KV cache that
    /// grows with the context; the others keep a small fixed state.
    pub full_attention_interval: Option<u64>,
    /// `ssm.inner_size`, `ssm.state_size` and `ssm.conv_kernel`: the size of the state a layer
    /// without a KV cache keeps for each sequence ([`GgufInfo::recurrent_bytes_per_slot`]).
    pub ssm_inner_size: Option<u64>,
    pub ssm_state_size: Option<u64>,
    pub ssm_conv_kernel: Option<u64>,
    /// Bytes of mixture-of-experts expert tensors (`blk.<n>.ffn_*_exps.*`) per layer, indexed
    /// by layer, in this file's tensor table; empty for a dense model, or when the table was
    /// not read (it ends early, or a tensor type is unknown). A split model's parts each list
    /// their own tensors.
    pub expert_layer_bytes: Vec<u64>,
    /// Bytes of every tensor this file's table lists (0 when it was not read).
    pub tensor_bytes: u64,
    /// Bytes of the tensors the runtime keeps in RAM wherever the layers go: the per-layer
    /// token embeddings (`per_layer_token_embd`), an input lookup table llama.cpp never
    /// offloads. The scan adds up every part of a split model.
    pub host_tensor_bytes: u64,
    /// `general.file_type`: the dominant quantisation.
    pub file_type: Option<u32>,
    /// For split models: which part this is (0-based) and how many there are.
    pub split_index: Option<u32>,
    pub split_count: Option<u32>,
    /// Whether the chat template renders reasoning (a thinking switch, think tags, or a
    /// `reasoning_effort` variable); `None` when the file has no template, or one too long to
    /// read.
    pub template_reasons: Option<bool>,
    /// The reasoning efforts the chat template declares; `None` when it declares none, so any
    /// is sent to it as it is.
    pub template_efforts: Option<imperium_api::TemplateEfforts>,
    /// `tokenizer.ggml.model`, the tokenizer family (`llama`, `gpt2`, ...).
    pub tokenizer_model: Option<String>,
    /// `tokenizer.ggml.pre`, how text is split before it is tokenized (`qwen2`, `llama-bpe`, ...):
    /// a llama.cpp that does not know the type refuses the file ([`crate::preflight`]).
    pub pre_tokenizer: Option<String>,
    /// Entries in the vocabulary (`tokenizer.ggml.tokens`); the entries themselves are not read.
    pub vocab_size: Option<u64>,
    /// What the model card fields of the header say (`general.*`), for the model's card.
    pub about: About,
    /// The shape of a Cursus weight file ([`crate::cursus`]), read from its `cursus_config`.
    pub cursus: Option<crate::cursus::CursusShape>,
    /// Why the model is listed but cannot load (a Cursus header too large to read, a number out
    /// of range, no `tokenizer.json`; for a GGUF file, a llama.cpp too old for it, which the
    /// supervisor puts here), shown with it; `None` when nothing stops it.
    pub load_problem: Option<String>,
}

/// The descriptive `general.*` fields of a GGUF header, and what is known of the model's
/// repository on the Hub.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct About {
    /// `general.basename`, such as `Qwen3-Coder`.
    pub basename: Option<String>,
    /// `general.finetune`, such as `Instruct`.
    pub finetune: Option<String>,
    /// `general.size_label`, such as `30B-A3B`.
    pub size_label: Option<String>,
    pub description: Option<String>,
    pub license: Option<String>,
    /// `general.tags`, such as `text-generation` or `code`.
    pub tags: Vec<String>,
    /// `general.languages`.
    pub languages: Vec<String>,
    /// Where the model says it comes from, as (key, value): its own and its base models'
    /// repositories, addresses and names ([`names_a_source`]).
    pub sources: Vec<(String, String)>,
    /// Why the model's repository on the Hub reads as one whose refusals were removed. Not in the
    /// header: whoever scans the folders adds it from what was recorded at the download.
    pub hub_mark: Option<String>,
}

/// Whether a header key says where the model comes from: `general.repo_url`,
/// `general.source.url`, `general.source.huggingface.repository`,
/// `general.base_model.0.name` and the like.
fn names_a_source(key: &str) -> bool {
    key.strip_prefix("general.").is_some_and(|key| {
        let field = key.rsplit('.').next().unwrap_or(key);
        field == "url"
            || field == "repository"
            || field.ends_with("_url")
            || (key.starts_with("base_model.") && field == "name")
    })
}

impl GgufInfo {
    /// The layers that hold a KV cache growing with the context: every layer, or only every
    /// `full_attention_interval`-th one in a hybrid model whose other layers are linear
    /// attention. `None` when the header gives no layer count.
    pub fn kv_layers(&self) -> Option<u64> {
        let layers = self.block_count?;
        Some(match self.full_attention_interval {
            Some(interval) if interval > 0 => layers / interval,
            _ => layers,
        })
    }

    /// Bytes of recurrent state one slot takes in a hybrid model (`full_attention_interval`):
    /// llama.cpp reserves it for every slot when the server starts, as f32, beside the KV cache.
    /// 0 for any other model, or when the header does not give the sizes.
    pub fn recurrent_bytes_per_slot(&self) -> u64 {
        let (Some(layers), Some(_), Some(inner), Some(state)) = (
            self.block_count,
            self.full_attention_interval,
            self.ssm_inner_size,
            self.ssm_state_size,
        ) else {
            return 0;
        };
        let recurrent = layers.saturating_sub(self.kv_layers().unwrap_or(layers));
        let conv = self.ssm_conv_kernel.unwrap_or(0).saturating_sub(1);
        recurrent
            .saturating_mul(inner)
            .saturating_mul(state.saturating_add(conv))
            .saturating_mul(4)
    }

    /// Bytes of KV cache per token of context at the given cache element size, when the
    /// header has what it takes: KV layers × KV heads × (key + value head size) × element bytes.
    pub fn kv_bytes_per_token(&self, cache_element_bytes: f64) -> Option<u64> {
        self.kv_bytes_per_token_kv(cache_element_bytes, cache_element_bytes)
    }

    /// Like [`GgufInfo::kv_bytes_per_token`], with separate element sizes for the key and the
    /// value cache.
    pub fn kv_bytes_per_token_kv(&self, key_bytes: f64, value_bytes: f64) -> Option<u64> {
        let layers = self.kv_layers()?;
        let heads = self.head_count?;
        let kv_heads = self.head_count_kv.unwrap_or(heads);
        let head_dim = self.embedding_length? / heads.max(1);
        let key = self.key_length.unwrap_or(head_dim);
        let value = self.value_length.unwrap_or(head_dim);
        let bytes =
            (layers * kv_heads) as f64 * (key as f64 * key_bytes + value as f64 * value_bytes);
        Some(bytes.ceil() as u64)
    }

    /// The quantisation label for the file at `path`: the one its name shows when recognised
    /// (Unsloth Dynamic files set `general.file_type` to their dominant base type, so a
    /// `UD-Q3_K_XL` file would read as `Q3_K_M`), else [`GgufInfo::quantization`].
    pub fn quantization_label(&self, path: &Path) -> Option<String> {
        path.file_name()
            .and_then(|name| name.to_str())
            .and_then(label_in_name)
            .or_else(|| self.quantization().map(str::to_string))
    }

    /// The quantisation's usual name, such as `Q4_K_M`.
    pub fn quantization(&self) -> Option<&'static str> {
        Some(match self.file_type? {
            0 => "F32",
            1 => "F16",
            2 => "Q4_0",
            3 => "Q4_1",
            7 => "Q8_0",
            8 => "Q5_0",
            9 => "Q5_1",
            10 => "Q2_K",
            11 => "Q3_K_S",
            12 => "Q3_K_M",
            13 => "Q3_K_L",
            14 => "Q4_K_S",
            15 => "Q4_K_M",
            16 => "Q5_K_S",
            17 => "Q5_K_M",
            18 => "Q6_K",
            19 => "IQ2_XXS",
            20 => "IQ2_XS",
            21 => "Q2_K_S",
            22 => "IQ3_XS",
            23 => "IQ3_XXS",
            24 => "IQ1_S",
            25 => "IQ4_NL",
            26 => "IQ3_S",
            27 => "IQ3_M",
            28 => "IQ2_S",
            29 => "IQ2_M",
            30 => "IQ4_XS",
            31 => "IQ1_M",
            32 => "BF16",
            36 => "TQ1_0",
            37 => "TQ2_0",
            38 => "MXFP4",
            _ => return None,
        })
    }
}

/// The last quantisation name among a file name's `-` and `.` separated parts, upper-cased,
/// with a leading `UD-` kept.
fn label_in_name(name: &str) -> Option<String> {
    let parts: Vec<String> = name
        .split(['-', '.'])
        .map(str::to_ascii_uppercase)
        .collect();
    let at = parts.iter().rposition(|part| is_quantization_name(part))?;
    let dynamic = at > 0 && parts[at - 1] == "UD";
    Some(if dynamic {
        format!("UD-{}", parts[at])
    } else {
        parts[at].clone()
    })
}

/// Whether an upper-cased part names a llama.cpp quantisation, such as `Q4_K_M` or `IQ4_XS`.
fn is_quantization_name(part: &str) -> bool {
    if matches!(part, "F16" | "BF16" | "F32" | "MXFP4" | "TQ1_0" | "TQ2_0") {
        return true;
    }
    let Some(rest) = part.strip_prefix("IQ").or_else(|| part.strip_prefix('Q')) else {
        return false;
    };
    let mut chars = rest.chars();
    chars
        .next()
        .is_some_and(|digit| ('1'..='8').contains(&digit))
        && matches!(
            chars.as_str(),
            "_0" | "_1"
                | "_K"
                | "_K_S"
                | "_K_M"
                | "_K_L"
                | "_K_XL"
                | "_XXS"
                | "_XS"
                | "_S"
                | "_M"
                | "_NL"
        )
}

#[derive(Debug, thiserror::Error)]
pub enum GgufError {
    #[error("not a GGUF file")]
    NotGguf,
    #[error("unsupported GGUF version {0}")]
    Version(u32),
    #[error("malformed GGUF header: {0}")]
    Malformed(&'static str),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Reads the header of the GGUF file at `path`.
pub fn read_info(path: &Path) -> Result<GgufInfo, GgufError> {
    read(&mut BufReader::new(File::open(path)?))
}

/// The chat template in the header of the GGUF file at `path`; `None` when it declares none.
/// [`GgufInfo`] keeps only what it derives from the template, so a check reads it again.
pub fn read_chat_template(path: &Path) -> Result<Option<String>, GgufError> {
    chat_template(&mut BufReader::new(File::open(path)?))
}

fn chat_template(reader: &mut (impl Read + Seek)) -> Result<Option<String>, GgufError> {
    let mut magic = [0; 4];
    reader.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(GgufError::NotGguf);
    }
    let version = read_u32(reader)?;
    if !(2..=3).contains(&version) {
        return Err(GgufError::Version(version));
    }
    let _tensor_count = read_u64(reader)?;
    let kv_count = read_u64(reader)?;
    for _ in 0..kv_count {
        let key = read_string(reader)?.ok_or(GgufError::Malformed("key too long"))?;
        let kind = read_u32(reader)?;
        if kind == ARRAY {
            let element = read_u32(reader)?;
            let count = read_u64(reader)?;
            skip_array(reader, element, count)?;
            continue;
        }
        if let Value::Text(text) = read_value(reader, kind, false)?
            && key == "tokenizer.chat_template"
        {
            return Ok(Some(text));
        }
    }
    Ok(None)
}

/// Reads a GGUF header from `reader`, which must be at the start of the file.
pub fn read(reader: &mut (impl Read + Seek)) -> Result<GgufInfo, GgufError> {
    let mut magic = [0; 4];
    reader.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(GgufError::NotGguf);
    }
    let version = read_u32(reader)?;
    if !(2..=3).contains(&version) {
        return Err(GgufError::Version(version));
    }
    let tensor_count = read_u64(reader)?;
    let kv_count = read_u64(reader)?;
    let mut info = GgufInfo {
        version,
        ..GgufInfo::default()
    };
    // Keys are prefixed by the architecture, which `general.architecture` names (first, by
    // convention, but not relied on): collect the numbers, then pick the architecture's.
    let mut numbers = Vec::new();
    for _ in 0..kv_count {
        let key = read_string(reader)?.ok_or(GgufError::Malformed("key too long"))?;
        let kind = read_u32(reader)?;
        if key == "tokenizer.ggml.tokens" && kind == ARRAY {
            let element = read_u32(reader)?;
            let count = read_u64(reader)?;
            skip_array(reader, element, count)?;
            info.vocab_size = Some(count);
            continue;
        }
        if key.ends_with(".attention.sliding_window_pattern") && kind == ARRAY {
            let element = read_u32(reader)?;
            let count = read_u64(reader)?;
            if matches!(element, BOOL | UINT8 | INT8) && count <= MAX_PATTERN {
                let mut flags = vec![0; usize::try_from(count).unwrap_or(0)];
                reader.read_exact(&mut flags)?;
                info.sliding_window_layers = Some(flags.iter().map(|flag| *flag != 0).collect());
            } else {
                skip_array(reader, element, count)?;
            }
            continue;
        }
        let texts = matches!(key.as_str(), "general.tags" | "general.languages");
        match read_value(reader, kind, texts)? {
            Value::Text(text) => {
                let about = &mut info.about;
                match key.as_str() {
                    "general.architecture" => info.architecture = Some(text),
                    "general.name" => info.name = Some(text),
                    "general.basename" => about.basename = Some(text),
                    "general.finetune" => about.finetune = Some(text),
                    "general.size_label" => about.size_label = Some(text),
                    "general.description" => about.description = Some(text),
                    "general.license" => about.license = Some(text),
                    "tokenizer.ggml.model" => info.tokenizer_model = Some(text),
                    "tokenizer.ggml.pre" => info.pre_tokenizer = Some(text),
                    "tokenizer.chat_template" => {
                        info.template_reasons = Some(imperium_api::template_reasons(&text));
                        info.template_efforts = imperium_api::TemplateEfforts::declared(&text);
                    }
                    source if names_a_source(source) => about.sources.push((key.clone(), text)),
                    _ => {}
                }
            }
            Value::Texts(list) => match key.as_str() {
                "general.tags" => info.about.tags = list,
                "general.languages" => info.about.languages = list,
                _ => {}
            },
            Value::Number(number) => numbers.push((key, number)),
            Value::Skipped => {}
        }
    }
    let arch = info.architecture.clone().unwrap_or_default();
    // Some files key the trained context under another prefix than the architecture's name.
    let other_context = numbers
        .iter()
        .find(|(key, _)| key.ends_with(".context_length"))
        .map(|(key, number)| (key.clone(), *number));
    for (key, number) in numbers {
        let field = match key
            .strip_prefix(arch.as_str())
            .and_then(|k| k.strip_prefix('.'))
        {
            Some(field) => field,
            None => {
                match key.as_str() {
                    "general.file_type" => info.file_type = u32::try_from(number).ok(),
                    "split.no" => info.split_index = u32::try_from(number).ok(),
                    "split.count" => info.split_count = u32::try_from(number).ok(),
                    _ => {}
                }
                continue;
            }
        };
        if field.starts_with("ssm.") {
            info.ssm = true;
            match field {
                "ssm.inner_size" => info.ssm_inner_size = Some(number),
                "ssm.state_size" => info.ssm_state_size = Some(number),
                "ssm.conv_kernel" => info.ssm_conv_kernel = Some(number),
                _ => {}
            }
            continue;
        }
        let slot = match field {
            "full_attention_interval" => &mut info.full_attention_interval,
            "attention.sliding_window" => &mut info.sliding_window,
            "attention.sliding_window_pattern" => &mut info.sliding_window_period,
            "attention.kv_lora_rank" => &mut info.kv_lora_rank,
            "rope.dimension_count" => &mut info.rope_dimension_count,
            "block_count" => &mut info.block_count,
            "embedding_length" => &mut info.embedding_length,
            "attention.head_count" => &mut info.head_count,
            "attention.head_count_kv" => &mut info.head_count_kv,
            "attention.key_length" => &mut info.key_length,
            "attention.value_length" => &mut info.value_length,
            "context_length" => &mut info.context_length,
            _ => continue,
        };
        *slot = Some(number);
    }
    if info.context_length.is_none()
        && let Some((key, number)) = other_context
    {
        tracing::warn!("no context length under the architecture {arch:?}; using {key} = {number}");
        info.context_length = Some(number);
    }
    read_tensors(reader, tensor_count, &mut info)?;
    Ok(info)
}

/// The most tensors a table is read for.
const MAX_TENSORS: u64 = 1 << 20;
/// The per-layer token embeddings, which llama.cpp reads from RAM like every input tensor.
const PER_LAYER_EMBEDDINGS: &str = "per_layer_token_embd.weight";

/// Reads the tensor table after the metadata for the expert tensors' sizes. A table that ends
/// early (a truncated file, or a read stopped at its cap) leaves them unknown; any other
/// failure is the reader's and is returned.
fn read_tensors(
    reader: &mut (impl Read + Seek),
    count: u64,
    info: &mut GgufInfo,
) -> Result<(), GgufError> {
    if count == 0 || count > MAX_TENSORS {
        return Ok(());
    }
    let mut experts: Vec<u64> = Vec::new();
    let mut total = 0u64;
    let mut host = 0u64;
    let mut known = true;
    for _ in 0..count {
        let entry = (|| -> Result<(Option<String>, Option<u64>), GgufError> {
            let name = read_string(reader)?;
            let dims = read_u32(reader)?;
            if dims > 8 {
                return Err(GgufError::Malformed("tensor with too many dimensions"));
            }
            let mut elements = 1u64;
            for _ in 0..dims {
                elements = elements.saturating_mul(read_u64(reader)?);
            }
            let kind = read_u32(reader)?;
            let _offset = read_u64(reader)?;
            Ok((name, tensor_size(kind, elements)))
        })();
        let (name, size) = match entry {
            Ok(entry) => entry,
            Err(GgufError::Io(error)) if error.kind() == io::ErrorKind::UnexpectedEof => {
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let Some(size) = size else {
            known = false;
            continue;
        };
        total = total.saturating_add(size);
        if name.as_deref() == Some(PER_LAYER_EMBEDDINGS) {
            host = host.saturating_add(size);
        }
        if let Some(layer) = name.as_deref().and_then(expert_layer) {
            let index = usize::try_from(layer).unwrap_or(usize::MAX);
            if index < 4096 {
                if experts.len() <= index {
                    experts.resize(index + 1, 0);
                }
                experts[index] = experts[index].saturating_add(size);
            }
        }
    }
    if known {
        info.expert_layer_bytes = experts;
        info.tensor_bytes = total;
        info.host_tensor_bytes = host;
    }
    Ok(())
}

/// The layer of an expert tensor (`blk.<n>.ffn_gate_exps.weight`, `..._up_exps`,
/// `..._down_exps`, `..._gate_up_exps`, and their biases), or `None`.
fn expert_layer(name: &str) -> Option<u64> {
    let rest = name.strip_prefix("blk.")?;
    let (layer, tensor) = rest.split_once('.')?;
    let tensor = tensor.split('.').next()?;
    (tensor.starts_with("ffn_") && tensor.ends_with("_exps"))
        .then(|| layer.parse().ok())
        .flatten()
}

/// Bytes of a tensor of `elements` values of ggml type `kind`: (block elements, block bytes)
/// per type; `None` for a type not listed.
fn tensor_size(kind: u32, elements: u64) -> Option<u64> {
    let (block, bytes): (u64, u64) = match kind {
        0 => (1, 4),
        1 | 30 => (1, 2),
        2 => (32, 18),
        3 => (32, 20),
        6 => (32, 22),
        7 => (32, 24),
        8 => (32, 34),
        9 => (32, 36),
        10 => (256, 84),
        11 => (256, 110),
        12 => (256, 144),
        13 => (256, 176),
        14 => (256, 210),
        15 => (256, 292),
        16 => (256, 66),
        17 => (256, 74),
        18 => (256, 98),
        19 => (256, 50),
        20 => (32, 18),
        21 => (256, 110),
        22 => (256, 82),
        23 => (256, 136),
        24 => (1, 1),
        25 => (1, 2),
        26 => (1, 4),
        27 | 28 => (1, 8),
        29 => (256, 56),
        34 => (256, 54),
        35 => (256, 66),
        39 => (32, 17),
        _ => return None,
    };
    Some(elements.div_ceil(block).saturating_mul(bytes))
}

enum Value {
    Text(String),
    /// A short array of strings, kept only where asked for.
    Texts(Vec<String>),
    Number(u64),
    Skipped,
}

/// Most strings of an array kept as [`Value::Texts`]; longer arrays (the vocabulary) are skipped.
const MAX_TEXTS: u64 = 1024;
/// Most per-layer flags of a sliding-window pattern read.
const MAX_PATTERN: u64 = 4096;

// GGUF value types.
const UINT8: u32 = 0;
const INT8: u32 = 1;
const UINT16: u32 = 2;
const INT16: u32 = 3;
const UINT32: u32 = 4;
const INT32: u32 = 5;
const FLOAT32: u32 = 6;
const BOOL: u32 = 7;
const STRING: u32 = 8;
const ARRAY: u32 = 9;
const UINT64: u32 = 10;
const INT64: u32 = 11;
const FLOAT64: u32 = 12;

/// Reads one value; with `texts`, a short array of strings is kept as [`Value::Texts`].
fn read_value(reader: &mut (impl Read + Seek), kind: u32, texts: bool) -> Result<Value, GgufError> {
    Ok(match kind {
        UINT8 | INT8 | BOOL => Value::Number(u64::from(read_array::<1>(reader)?[0])),
        UINT16 | INT16 => Value::Number(u64::from(u16::from_le_bytes(read_array(reader)?))),
        UINT32 | INT32 => Value::Number(u64::from(read_u32(reader)?)),
        UINT64 | INT64 => Value::Number(read_u64(reader)?),
        FLOAT32 => {
            skip(reader, 4)?;
            Value::Skipped
        }
        FLOAT64 => {
            skip(reader, 8)?;
            Value::Skipped
        }
        STRING => read_string(reader)?.map_or(Value::Skipped, Value::Text),
        ARRAY => {
            let element = read_u32(reader)?;
            let count = read_u64(reader)?;
            if texts && element == STRING && count <= MAX_TEXTS {
                let mut list = Vec::new();
                for _ in 0..count {
                    if let Some(text) = read_string(reader)? {
                        list.push(text);
                    }
                }
                return Ok(Value::Texts(list));
            }
            skip_array(reader, element, count)?;
            Value::Skipped
        }
        _ => return Err(GgufError::Malformed("unknown value type")),
    })
}

/// Skips `count` elements of type `element` of an array whose header was read.
fn skip_array(reader: &mut (impl Read + Seek), element: u32, count: u64) -> Result<(), GgufError> {
    match fixed_size(element) {
        Some(size) => skip(
            reader,
            count
                .checked_mul(size)
                .ok_or(GgufError::Malformed("array too large"))?,
        )?,
        None => {
            for _ in 0..count {
                read_value(reader, element, false)?;
            }
        }
    }
    Ok(())
}

fn fixed_size(kind: u32) -> Option<u64> {
    match kind {
        UINT8 | INT8 | BOOL => Some(1),
        UINT16 | INT16 => Some(2),
        UINT32 | INT32 | FLOAT32 => Some(4),
        UINT64 | INT64 | FLOAT64 => Some(8),
        _ => None,
    }
}

/// A string, or `None` (after skipping it) when it is longer than [`MAX_STRING`].
fn read_string(reader: &mut (impl Read + Seek)) -> Result<Option<String>, GgufError> {
    let len = read_u64(reader)?;
    if len > MAX_STRING {
        skip(reader, len)?;
        return Ok(None);
    }
    let mut bytes = vec![0; usize::try_from(len).map_err(|_| GgufError::Malformed("length"))?];
    reader.read_exact(&mut bytes)?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

fn skip(reader: &mut impl Seek, bytes: u64) -> Result<(), GgufError> {
    let offset = i64::try_from(bytes).map_err(|_| GgufError::Malformed("length"))?;
    reader.seek(SeekFrom::Current(offset))?;
    Ok(())
}

fn read_array<const N: usize>(reader: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn read_u32(reader: &mut impl Read) -> io::Result<u32> {
    read_array(reader).map(u32::from_le_bytes)
}

fn read_u64(reader: &mut impl Read) -> io::Result<u64> {
    read_array(reader).map(u64::from_le_bytes)
}

/// Writes GGUF headers for tests.
#[cfg(test)]
pub(crate) mod fixture {
    pub(crate) enum V<'a> {
        Str(&'a str),
        U32(u32),
        U64(u64),
        F32(f32),
        StrArray(&'a [&'a str]),
        I32Array(&'a [i32]),
        BoolArray(&'a [bool]),
    }

    /// A header with `pairs` and a tensor table of `(name, dims, ggml type)`.
    pub(crate) fn with_tensors(
        pairs: &[(&str, V<'_>)],
        tensors: &[(&str, &[u64], u32)],
    ) -> Vec<u8> {
        let mut out = header(pairs);
        out[8..16].copy_from_slice(&(tensors.len() as u64).to_le_bytes());
        for (name, dims, kind) in tensors {
            out.extend((name.len() as u64).to_le_bytes());
            out.extend(name.as_bytes());
            out.extend((dims.len() as u32).to_le_bytes());
            for dim in *dims {
                out.extend(dim.to_le_bytes());
            }
            out.extend(kind.to_le_bytes());
            out.extend(0u64.to_le_bytes());
        }
        out
    }

    pub(crate) fn header(pairs: &[(&str, V<'_>)]) -> Vec<u8> {
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        out.extend((pairs.len() as u64).to_le_bytes());
        let string = |out: &mut Vec<u8>, text: &str| {
            out.extend((text.len() as u64).to_le_bytes());
            out.extend(text.as_bytes());
        };
        for (key, value) in pairs {
            string(&mut out, key);
            match value {
                V::Str(text) => {
                    out.extend(8u32.to_le_bytes());
                    string(&mut out, text);
                }
                V::U32(n) => {
                    out.extend(4u32.to_le_bytes());
                    out.extend(n.to_le_bytes());
                }
                V::U64(n) => {
                    out.extend(10u32.to_le_bytes());
                    out.extend(n.to_le_bytes());
                }
                V::F32(n) => {
                    out.extend(6u32.to_le_bytes());
                    out.extend(n.to_le_bytes());
                }
                V::StrArray(items) => {
                    out.extend(9u32.to_le_bytes());
                    out.extend(8u32.to_le_bytes());
                    out.extend((items.len() as u64).to_le_bytes());
                    for item in *items {
                        string(&mut out, item);
                    }
                }
                V::I32Array(items) => {
                    out.extend(9u32.to_le_bytes());
                    out.extend(5u32.to_le_bytes());
                    out.extend((items.len() as u64).to_le_bytes());
                    for item in *items {
                        out.extend(item.to_le_bytes());
                    }
                }
                V::BoolArray(items) => {
                    out.extend(9u32.to_le_bytes());
                    out.extend(7u32.to_le_bytes());
                    out.extend((items.len() as u64).to_le_bytes());
                    out.extend(items.iter().map(|item| u8::from(*item)));
                }
            }
        }
        out
    }

    /// A small Llama-shaped model header: 32 layers, 32 heads, 8 KV heads, 4096 wide.
    pub(crate) fn llama(name: &str) -> Vec<u8> {
        header(&[
            ("general.architecture", V::Str("llama")),
            ("general.name", V::Str(name)),
            ("general.file_type", V::U32(15)),
            ("llama.block_count", V::U32(32)),
            ("llama.context_length", V::U32(131_072)),
            ("llama.embedding_length", V::U32(4096)),
            ("llama.attention.head_count", V::U32(32)),
            ("llama.attention.head_count_kv", V::U32(8)),
            ("llama.rope.freq_base", V::F32(500_000.0)),
            (
                "tokenizer.ggml.tokens",
                V::StrArray(&["<s>", "</s>", "hello"]),
            ),
            ("tokenizer.ggml.token_type", V::I32Array(&[3, 3, 1])),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::{V, header, llama};
    use super::*;
    use std::io::Cursor;

    #[test]
    fn a_context_length_under_an_unknown_architecture_key_is_used() {
        let bytes = header(&[
            ("general.architecture", V::Str("newarch")),
            ("otherarch.context_length", V::U32(65_536)),
        ]);
        let info = read(&mut Cursor::new(bytes)).unwrap();
        assert_eq!(info.context_length, Some(65_536));

        let bytes = header(&[
            ("general.architecture", V::Str("newarch")),
            ("newarch.rope.scaling.original_context_length", V::U32(4096)),
        ]);
        let info = read(&mut Cursor::new(bytes)).unwrap();
        assert_eq!(info.context_length, None, "unread stays unknown");
    }

    #[test]
    fn the_file_name_label_wins_over_the_file_type() {
        // `general.file_type` 12 is `Q3_K_M`, the dominant type of an Unsloth Dynamic file.
        let info = GgufInfo {
            file_type: Some(12),
            ..GgufInfo::default()
        };
        let label = |name: &str| info.quantization_label(Path::new(name));
        assert_eq!(
            label("Qwen3-8B-UD-Q3_K_XL.gguf").as_deref(),
            Some("UD-Q3_K_XL")
        );
        assert_eq!(
            label("big-iq4_xs-00001-of-00002.gguf").as_deref(),
            Some("IQ4_XS")
        );
        assert_eq!(label("plain.gguf").as_deref(), Some("Q3_K_M"));
        assert_eq!(label("Qwen3-8B.gguf").as_deref(), Some("Q3_K_M"));
    }

    #[test]
    fn reads_architecture_fields_and_skips_arrays() {
        let info = read(&mut Cursor::new(llama("Test 8B"))).unwrap();
        assert_eq!(info.architecture.as_deref(), Some("llama"));
        assert_eq!(info.name.as_deref(), Some("Test 8B"));
        assert_eq!(info.block_count, Some(32));
        assert_eq!(info.head_count_kv, Some(8));
        assert_eq!(info.context_length, Some(131_072));
        assert_eq!(info.quantization(), Some("Q4_K_M"));
        // 32 layers × 8 KV heads × (128 + 128) × 2 bytes (f16) = 128 KiB per token.
        assert_eq!(info.kv_bytes_per_token(2.0), Some(131_072));
    }

    #[test]
    fn the_model_card_fields_are_read() {
        let bytes = header(&[
            ("general.architecture", V::Str("qwen3")),
            ("general.basename", V::Str("Qwen3-Coder")),
            ("general.finetune", V::Str("Instruct")),
            ("general.size_label", V::Str("30B-A3B")),
            ("general.license", V::Str("apache-2.0")),
            ("general.description", V::Str("A coding model.")),
            ("general.tags", V::StrArray(&["code", "text-generation"])),
            ("general.languages", V::StrArray(&["en"])),
            ("tokenizer.ggml.tokens", V::StrArray(&["a", "b"])),
            ("qwen3.block_count", V::U32(48)),
        ]);
        let info = read(&mut Cursor::new(bytes)).unwrap();
        assert_eq!(info.about.basename.as_deref(), Some("Qwen3-Coder"));
        assert_eq!(info.about.finetune.as_deref(), Some("Instruct"));
        assert_eq!(info.about.size_label.as_deref(), Some("30B-A3B"));
        assert_eq!(info.about.license.as_deref(), Some("apache-2.0"));
        assert_eq!(info.about.description.as_deref(), Some("A coding model."));
        assert_eq!(info.about.tags, ["code", "text-generation"]);
        assert_eq!(info.about.languages, ["en"]);
        // Arrays after the kept ones are still skipped correctly.
        assert_eq!(info.block_count, Some(48));
    }

    #[test]
    fn explicit_head_sizes_and_split_parts_are_read() {
        let bytes = header(&[
            ("general.architecture", V::Str("qwen3")),
            ("qwen3.block_count", V::U64(48)),
            ("qwen3.embedding_length", V::U64(2048)),
            ("qwen3.attention.head_count", V::U32(32)),
            ("qwen3.attention.head_count_kv", V::U32(4)),
            ("qwen3.attention.key_length", V::U32(128)),
            ("qwen3.attention.value_length", V::U32(128)),
            ("split.no", V::U32(1)),
            ("split.count", V::U32(3)),
        ]);
        let info = read(&mut Cursor::new(bytes)).unwrap();
        assert_eq!(info.kv_bytes_per_token(1.0), Some(48 * 4 * 256));
        assert_eq!((info.split_index, info.split_count), (Some(1), Some(3)));
    }

    #[test]
    fn the_chat_template_says_whether_the_model_reasons() {
        let with = |template: &str| {
            let bytes = header(&[
                ("general.architecture", V::Str("qwen3")),
                ("tokenizer.chat_template", V::Str(template)),
            ]);
            read(&mut Cursor::new(bytes)).unwrap().template_reasons
        };
        assert_eq!(
            with("{%- if enable_thinking is defined and enable_thinking is false %}"),
            Some(true)
        );
        assert_eq!(
            with("{% for m in messages %}{{ m.content }}{% endfor %}"),
            Some(false)
        );
        let none = read(&mut Cursor::new(llama("plain"))).unwrap();
        assert_eq!(none.template_reasons, None);
        assert_eq!(none.template_efforts, None);
    }

    #[test]
    fn the_tokenizer_family_and_vocabulary_size_are_read() {
        let bytes = header(&[
            ("general.architecture", V::Str("qwen3")),
            ("tokenizer.ggml.model", V::Str("gpt2")),
            ("tokenizer.ggml.pre", V::Str("qwen2")),
            ("tokenizer.ggml.tokens", V::StrArray(&["a", "b", "c"])),
            ("qwen3.block_count", V::U32(48)),
        ]);
        let info = read(&mut Cursor::new(bytes)).unwrap();
        assert_eq!(info.tokenizer_model.as_deref(), Some("gpt2"));
        assert_eq!(info.pre_tokenizer.as_deref(), Some("qwen2"));
        assert_eq!(info.vocab_size, Some(3));
        // The key after the vocabulary is still read: the array was skipped whole.
        assert_eq!(info.block_count, Some(48));
        let none = read(&mut Cursor::new(header(&[(
            "general.architecture",
            V::Str("x"),
        )])));
        assert_eq!(none.unwrap().vocab_size, None);
    }

    #[test]
    fn malformed_tokenizer_fields_are_ignored_not_fatal() {
        // A tokenizer family that is a number and a vocabulary that is not a list: nothing is
        // learned from them, and the keys after them are still read.
        let bytes = header(&[
            ("general.architecture", V::Str("qwen3")),
            ("tokenizer.ggml.model", V::U32(7)),
            ("tokenizer.ggml.tokens", V::U32(151_936)),
            ("qwen3.block_count", V::U32(48)),
        ]);
        let info = read(&mut Cursor::new(bytes)).unwrap();
        assert_eq!((info.tokenizer_model, info.vocab_size), (None, None));
        assert_eq!(info.block_count, Some(48));
        // A vocabulary of numbers instead of strings still counts its entries.
        let bytes = header(&[
            ("general.architecture", V::Str("qwen3")),
            ("tokenizer.ggml.tokens", V::I32Array(&[1, 2, 3, 4])),
            ("qwen3.block_count", V::U32(48)),
        ]);
        let info = read(&mut Cursor::new(bytes)).unwrap();
        assert_eq!(info.vocab_size, Some(4));
        assert_eq!(info.block_count, Some(48));
    }

    #[test]
    fn a_truncated_or_absurd_vocabulary_is_an_error_not_a_hang() {
        // `header` writes the key count; one more key (the vocabulary) is appended by hand.
        let with_tokens = |element: u32, count: u64, data: &[u8]| {
            let mut bytes = header(&[("general.architecture", V::Str("qwen3"))]);
            bytes[16..24].copy_from_slice(&2u64.to_le_bytes());
            let key = b"tokenizer.ggml.tokens";
            bytes.extend((key.len() as u64).to_le_bytes());
            bytes.extend(key);
            bytes.extend(9u32.to_le_bytes());
            bytes.extend(element.to_le_bytes());
            bytes.extend(count.to_le_bytes());
            bytes.extend(data);
            read(&mut Cursor::new(bytes))
        };
        // Strings: the count promises far more than the file holds.
        let one = [3u64.to_le_bytes().as_slice(), b"abc".as_slice()].concat();
        assert!(matches!(
            with_tokens(8, u64::MAX / 2, &one),
            Err(GgufError::Io(_))
        ));
        // Fixed-size elements: a count whose size overflows, and one that runs past the end.
        assert!(matches!(
            with_tokens(5, u64::MAX, &[]),
            Err(GgufError::Malformed(_))
        ));
        let _ = with_tokens(5, 1 << 40, &[]); // a seek past the end: parsed, not hung on
        // A complete one is read.
        assert_eq!(with_tokens(5, 0, &[]).unwrap().vocab_size, Some(0));
    }

    #[test]
    fn attention_layout_fields_are_read() {
        let bytes = header(&[
            ("general.architecture", V::Str("gemma3n")),
            ("gemma3n.block_count", V::U32(4)),
            ("gemma3n.attention.sliding_window", V::U32(512)),
            (
                "gemma3n.attention.sliding_window_pattern",
                V::BoolArray(&[true, true, false, true]),
            ),
            ("gemma3n.attention.kv_lora_rank", V::U32(64)),
            ("gemma3n.rope.dimension_count", V::U32(16)),
            ("gemma3n.ssm.state_size", V::U32(128)),
        ]);
        let info = read(&mut Cursor::new(bytes)).unwrap();
        assert_eq!(info.sliding_window, Some(512));
        assert_eq!(
            info.sliding_window_layers,
            Some(vec![true, true, false, true])
        );
        assert_eq!(
            (info.kv_lora_rank, info.rope_dimension_count),
            (Some(64), Some(16))
        );
        assert!(info.ssm);
        let period = header(&[
            ("general.architecture", V::Str("x")),
            ("x.attention.sliding_window_pattern", V::U32(4)),
        ]);
        let info = read(&mut Cursor::new(period)).unwrap();
        assert_eq!(info.sliding_window_period, Some(4));
        assert!(!info.ssm);
    }

    #[test]
    fn a_hybrid_model_counts_only_its_full_attention_layers() {
        // Qwen3.5-9B: 32 layers, every 4th full attention, 4 KV heads of 256 + 256.
        let hybrid = header(&[
            ("general.architecture", V::Str("qwen35")),
            ("qwen35.block_count", V::U32(32)),
            ("qwen35.embedding_length", V::U32(4096)),
            ("qwen35.attention.head_count", V::U32(16)),
            ("qwen35.attention.head_count_kv", V::U32(4)),
            ("qwen35.attention.key_length", V::U32(256)),
            ("qwen35.attention.value_length", V::U32(256)),
            ("qwen35.full_attention_interval", V::U32(4)),
            ("qwen35.ssm.state_size", V::U32(128)),
            ("qwen35.ssm.inner_size", V::U32(4096)),
            ("qwen35.ssm.conv_kernel", V::U32(4)),
        ]);
        let info = read(&mut Cursor::new(hybrid)).unwrap();
        assert_eq!(info.full_attention_interval, Some(4));
        assert_eq!(info.kv_layers(), Some(8));
        // 8 layers x 4 heads x 512 x 2 bytes, not the 32 layers of a dense model.
        assert_eq!(info.kv_bytes_per_token(2.0), Some(8 * 4 * 512 * 2));
        // The other 24 layers keep 4096 x (128 + 3) f32 values for each slot.
        assert_eq!(info.recurrent_bytes_per_slot(), 24 * 4096 * 131 * 4);
        let mut dense = info.clone();
        dense.full_attention_interval = None;
        assert_eq!(dense.kv_bytes_per_token(2.0), Some(32 * 4 * 512 * 2));
        assert_eq!(dense.recurrent_bytes_per_slot(), 0);
    }

    #[test]
    fn the_cache_type_scales_the_estimate() {
        let info = read(&mut Cursor::new(llama("Test 8B"))).unwrap();
        let f16 = info.kv_bytes_per_token(2.0).unwrap();
        let q8 = info.kv_bytes_per_token(1.0).unwrap();
        assert_eq!(f16, 2 * q8);
        // Separate key and value types add up.
        assert_eq!(info.kv_bytes_per_token_kv(2.0, 1.0), Some(f16 / 2 * 3 / 2));
    }

    #[test]
    fn expert_tensors_are_summed_per_layer() {
        use super::fixture::with_tensors;
        let pairs = [
            ("general.architecture", V::Str("qwen3moe")),
            ("qwen3moe.block_count", V::U32(2)),
        ];
        // Layer 0: gate and up as Q4_K (256 elements in 144 bytes), down as Q6_K (210 per 256);
        // layer 1 the same; attention as F16 is not an expert.
        let tensors: [(&str, &[u64], u32); 7] = [
            ("blk.0.ffn_gate_exps.weight", &[512, 256, 4], 12),
            ("blk.0.ffn_up_exps.weight", &[512, 256, 4], 12),
            ("blk.0.ffn_down_exps.weight", &[256, 512, 4], 14),
            ("blk.0.attn_q.weight", &[512, 512], 1),
            ("blk.1.ffn_gate_exps.weight", &[512, 256, 4], 12),
            ("blk.1.ffn_up_exps.weight", &[512, 256, 4], 12),
            ("blk.1.ffn_down_exps.weight", &[256, 512, 4], 14),
        ];
        let info = read(&mut Cursor::new(with_tensors(&pairs, &tensors))).unwrap();
        let per_layer = 2 * (512 * 256 * 4 / 256 * 144) + 512 * 256 * 4 / 256 * 210;
        assert_eq!(info.expert_layer_bytes, vec![per_layer, per_layer]);
        assert_eq!(info.tensor_bytes, 2 * per_layer + 512 * 512 * 2);
        // A dense model has none.
        let dense: [(&str, &[u64], u32); 2] = [
            ("blk.0.ffn_gate.weight", &[512, 256], 12),
            ("blk.0.attn_q.weight", &[512, 512], 1),
        ];
        let info = read(&mut Cursor::new(with_tensors(&pairs, &dense))).unwrap();
        assert!(info.expert_layer_bytes.is_empty());
        assert!(info.tensor_bytes > 0);
        // A table cut short leaves the sizes unknown, not the header unread.
        let mut cut = with_tensors(&pairs, &tensors);
        cut.truncate(cut.len() - 10);
        let info = read(&mut Cursor::new(cut)).unwrap();
        assert_eq!(info.block_count, Some(2));
        assert!(info.expert_layer_bytes.is_empty());
        assert_eq!(expert_layer("blk.12.ffn_gate_up_exps.weight"), Some(12));
        assert_eq!(expert_layer("blk.3.ffn_down_exps.bias"), Some(3));
        assert_eq!(expert_layer("blk.3.ffn_down_shexp.weight"), None);
    }

    #[test]
    fn other_files_are_rejected() {
        assert!(matches!(
            read(&mut Cursor::new(b"PK\x03\x04rest".to_vec())),
            Err(GgufError::NotGguf)
        ));
        let mut truncated = llama("x");
        truncated.truncate(40);
        assert!(matches!(
            read(&mut Cursor::new(truncated)),
            Err(GgufError::Io(_))
        ));
    }
}

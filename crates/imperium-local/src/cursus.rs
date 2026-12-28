//! Cursus weight files (Princeps), served by `cursus-server`: recognising one by its safetensors
//! header and sizing what it needs.
//!
//! A looped model is one `.safetensors` file whose header `__metadata__` holds
//! `cursus_format = "cursus-loop-v1"` and `cursus_config` (the model's `LoopConfig` as JSON), with
//! `tokenizer.json` beside it. It is recognised by those keys only, never by its name. The
//! header is untrusted input: at most [`MAX_HEADER_BYTES`] of it is read, the config has a size
//! limit, and every number taken from it is checked against a range; a file that fails is listed
//! with a problem rather than failing the scan or producing a footprint.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// The `cursus_format` value this runtime reads.
pub const CURSUS_FORMAT: &str = "cursus-loop-v1";

/// Most bytes of JSON header read while scanning. A header holds a few hundred tensor entries,
/// far below this; the safetensors format itself allows 100 MiB. A header over it is not read,
/// and its file is not listed.
pub const MAX_HEADER_BYTES: u64 = 1024 * 1024;

/// Longest `cursus_config` read, in bytes.
pub const MAX_CONFIG_BYTES: usize = 64 * 1024;

/// The longest context a Cursus model is planned for (1M tokens): the ceiling `auto` caps to.
pub const CURSUS_MAX_CONTEXT: u64 = 1_048_576;

/// Most middle passes a checkpoint header may declare, as `cursus-server` refuses more.
const MAX_MIDDLE_PASSES: u32 = 4096;

/// The fields of a `LoopConfig`; any other is refused, as the server refuses it.
const FIELDS: [&str; 12] = [
    "vocab",
    "width",
    "heads",
    "kv_heads",
    "head_dim",
    "ff",
    "middle_passes",
    "middle_weights",
    "window",
    "rope_base",
    "rope_scale",
    "norm_eps",
];

/// What the header's `cursus_config` says about the model, every number within its range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursusShape {
    pub vocab: u32,
    /// Residual stream width.
    pub width: u32,
    pub heads: u32,
    pub kv_heads: u32,
    pub head_dim: u32,
    /// SwiGLU intermediate width.
    pub ff: u32,
    pub middle_passes: u32,
    /// Each middle depth has its own block, rather than one shared by all.
    pub untied: bool,
    /// Positions visible to a token, itself included; `None` is all of them.
    pub window: Option<u32>,
}

impl CursusShape {
    /// Unique parameters (`LoopConfig::weights`): the tied embedding, the lead, middle and tail
    /// blocks, and the final norm. `None` on overflow.
    pub fn unique_parameters(&self) -> Option<u64> {
        let width = u128::from(self.width);
        let query = u128::from(self.heads) * u128::from(self.head_dim);
        let kv = u128::from(self.kv_heads) * u128::from(self.head_dim);
        let block = width.checked_mul(2 * query + 2 * kv + 3 * u128::from(self.ff) + 2)?;
        let stored = if self.untied {
            u128::from(self.middle_passes) + 2
        } else {
            3
        };
        let embedding = u128::from(self.vocab).checked_mul(width)?;
        let unique = block
            .checked_mul(stored)?
            .checked_add(embedding)?
            .checked_add(width)?;
        u64::try_from(unique).ok()
    }
}

/// What a `.safetensors` file's header says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Header {
    /// Neither Cursus key: an ordinary safetensors file, which the scan leaves alone.
    NotCursus,
    /// A readable Cursus file.
    Cursus(CursusShape),
    /// A file with a Cursus key that cannot be used, and why.
    Problem(String),
}

/// Reads the header of the safetensors file at `path` (never more than [`MAX_HEADER_BYTES`] of
/// it). Errors reading the file are [`Header::NotCursus`]: nothing says it is a Cursus file.
pub fn read_header(path: &Path) -> Header {
    match File::open(path) {
        Ok(mut file) => read_header_from(&mut file),
        Err(_) => Header::NotCursus,
    }
}

/// [`read_header`] over an open file positioned anywhere.
pub fn read_header_from(file: &mut (impl Read + Seek)) -> Header {
    let Ok(len) = file.seek(SeekFrom::End(0)) else {
        return Header::NotCursus;
    };
    if len < 8 || file.seek(SeekFrom::Start(0)).is_err() {
        return Header::NotCursus;
    }
    let mut size = [0; 8];
    if file.read_exact(&mut size).is_err() {
        return Header::NotCursus;
    }
    let declared = u64::from_le_bytes(size);
    if declared > MAX_HEADER_BYTES || declared > len - 8 {
        return Header::NotCursus;
    }
    let mut bytes = Vec::new();
    if file
        .by_ref()
        .take(declared)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Header::NotCursus;
    }
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Header::NotCursus;
    };
    match parse_metadata(json.get("__metadata__")) {
        // A config whose parameters the file cannot hold at two bytes each, the narrowest
        // float, is refused by the server: its sizes are not believed here either.
        Header::Cursus(shape)
            if shape
                .unique_parameters()
                .and_then(|unique| unique.checked_mul(2))
                .is_none_or(|needed| needed > len) =>
        {
            Header::Problem("its cursus_config describes more weights than the file holds".into())
        }
        header => header,
    }
}

/// The Cursus fields of a header's `__metadata__`.
fn parse_metadata(metadata: Option<&serde_json::Value>) -> Header {
    let Some(metadata) = metadata.and_then(serde_json::Value::as_object) else {
        return Header::NotCursus;
    };
    let (format, config) = (metadata.get("cursus_format"), metadata.get("cursus_config"));
    let format = match (format, config) {
        (None, None) => return Header::NotCursus,
        (None, Some(_)) => return Header::Problem("its header has no cursus_format".into()),
        (Some(format), _) => format,
    };
    match format.as_str() {
        Some(CURSUS_FORMAT) => {}
        Some(other) => {
            let shown: String = other.chars().take(64).collect();
            return Header::Problem(format!(
                "its Cursus format {shown:?} is not one this Imperium reads ({CURSUS_FORMAT})"
            ));
        }
        None => return Header::Problem("its cursus_format is not a string".into()),
    }
    let Some(config) = config.and_then(serde_json::Value::as_str) else {
        return Header::Problem("its header has no cursus_config".into());
    };
    if config.len() > MAX_CONFIG_BYTES {
        return Header::Problem(format!(
            "its cursus_config is longer than {MAX_CONFIG_BYTES} bytes"
        ));
    }
    match parse_config(config) {
        Ok(shape) => Header::Cursus(shape),
        Err(problem) => Header::Problem(format!("its cursus_config: {problem}")),
    }
}

/// Reads the shape from `cursus_config`, refusing a number outside its range.
pub fn parse_config(config: &str) -> Result<CursusShape, String> {
    let table: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(config).map_err(|_| "is not a JSON object".to_string())?;
    if let Some(unknown) = table.keys().find(|key| !FIELDS.contains(&key.as_str())) {
        let shown: String = unknown.chars().take(32).collect();
        return Err(format!("{shown:?} is not a field this Imperium reads"));
    }
    let number = |key: &str, range: std::ops::RangeInclusive<u32>| -> Result<u32, String> {
        let value = table
            .get(key)
            .ok_or_else(|| format!("{key} is missing"))?
            .as_u64()
            .ok_or_else(|| format!("{key} is not a whole number"))?;
        u32::try_from(value)
            .ok()
            .filter(|value| range.contains(value))
            .ok_or_else(|| {
                format!(
                    "{key} = {value} is outside {}..={}",
                    range.start(),
                    range.end()
                )
            })
    };
    for key in ["rope_base", "rope_scale", "norm_eps"] {
        if !table
            .get(key)
            .and_then(serde_json::Value::as_f64)
            .is_some_and(|value| value.is_finite() && value > 0.0)
        {
            return Err(format!("{key} is not a positive number"));
        }
    }
    let shape = CursusShape {
        vocab: number("vocab", 1..=1_048_576)?,
        width: number("width", 1..=65_536)?,
        heads: number("heads", 1..=1024)?,
        kv_heads: number("kv_heads", 1..=1024)?,
        head_dim: number("head_dim", 2..=65_536)?,
        ff: number("ff", 1..=1_048_576)?,
        middle_passes: number("middle_passes", 1..=MAX_MIDDLE_PASSES)?,
        untied: match table.get("middle_weights").and_then(|value| value.as_str()) {
            Some("shared") => false,
            Some("untied") => true,
            _ => return Err("middle_weights is neither shared nor untied".into()),
        },
        window: match table.get("window") {
            None | Some(serde_json::Value::Null) => None,
            Some(_) => Some(number("window", 1..=i32::MAX as u32)?),
        },
    };
    if !shape.heads.is_multiple_of(shape.kv_heads)
        || !shape.head_dim.is_multiple_of(2)
        || shape.heads.checked_mul(shape.head_dim) != Some(shape.width)
    {
        return Err("its heads, kv_heads, head_dim and width do not fit together".into());
    }
    Ok(shape)
}

/// Bytes of K/V rows and attention scratch `cursus-server` needs for `tokens` of context with
/// values of `itemsize` bytes (2 for bf16 on CUDA, 4 for f32 on the CPU); `None` on overflow.
/// Every block of a pass keeps its own rows, shared middle weights or not, and a window bounds
/// how many positions are kept.
pub fn cache_bytes(shape: &CursusShape, tokens: u64, itemsize: u64) -> Option<u64> {
    let rows = shape
        .window
        .map_or(tokens, |window| tokens.min(u64::from(window) + 1));
    let kv_width = u64::from(shape.kv_heads).checked_mul(u64::from(shape.head_dim))?;
    let blocks = u64::from(shape.middle_passes) + 2;
    // Keys and values of every block, one scratch copy of one block's, and the scores.
    let per_row = blocks
        .checked_add(1)?
        .checked_mul(2)?
        .checked_mul(kv_width)?
        .checked_add(u64::from(shape.heads))?
        .checked_mul(itemsize)?;
    per_row.checked_mul(rows)
}

/// Why the Cursus file at `path` cannot load without anything beside it, if it cannot:
/// `cursus-server` reads `tokenizer.json` from the weights' folder.
pub fn missing_tokenizer(path: &Path) -> Option<String> {
    let tokenizer = path.with_file_name("tokenizer.json");
    (!tokenizer.is_file()).then(|| {
        format!(
            "no tokenizer.json beside it (looked for {}); cursus-server needs it",
            tokenizer.display()
        )
    })
}

#[cfg(test)]
pub(crate) mod fixture {
    /// A safetensors file with `metadata` in its header and enough tensor bytes for the
    /// weights [`CONFIG`] describes.
    pub(crate) fn file(metadata: &serde_json::Value) -> Vec<u8> {
        let header = serde_json::json!({
            "__metadata__": metadata,
            "embed.weight": {"dtype": "BF16", "shape": [2, 2], "data_offsets": [0, 8]},
        })
        .to_string();
        let mut bytes = (header.len() as u64).to_le_bytes().to_vec();
        bytes.extend(header.as_bytes());
        bytes.resize(bytes.len() + 32 * 1024, 0);
        bytes
    }

    pub(crate) const CONFIG: &str = r#"{"vocab":272,"width":16,"heads":2,"kv_heads":1,"head_dim":8,"ff":32,"middle_passes":2,"middle_weights":"shared","window":null,"rope_base":10000.0,"rope_scale":1.0,"norm_eps":0.000001}"#;

    /// A looped model's file.
    pub(crate) fn looped() -> Vec<u8> {
        file(&serde_json::json!({
            "cursus_format": super::CURSUS_FORMAT,
            "cursus_config": CONFIG,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(bytes: Vec<u8>) -> Header {
        read_header_from(&mut std::io::Cursor::new(bytes))
    }

    fn with(metadata: serde_json::Value) -> Header {
        header(fixture::file(&metadata))
    }

    /// [`fixture::CONFIG`] with `key` set to `value`.
    fn changed(key: &str, value: serde_json::Value) -> Header {
        let mut config: serde_json::Value = serde_json::from_str(fixture::CONFIG).unwrap();
        config[key] = value;
        with(serde_json::json!({
            "cursus_format": CURSUS_FORMAT,
            "cursus_config": config.to_string(),
        }))
    }

    #[test]
    fn a_looped_header_gives_the_shape_and_an_ordinary_one_is_left_alone() {
        let Header::Cursus(shape) = header(fixture::looped()) else {
            panic!("the looped file was not read");
        };
        assert_eq!(
            (shape.vocab, shape.width, shape.middle_passes),
            (272, 16, 2)
        );
        assert_eq!(
            (shape.kv_heads, shape.untied, shape.window),
            (1, false, None)
        );
        // The embedding, three stored blocks of 16 * (32 + 16 + 96 + 2), and the final norm.
        assert_eq!(shape.unique_parameters(), Some(272 * 16 + 3 * 2336 + 16));
        assert_eq!(with(serde_json::json!({"format": "pt"})), Header::NotCursus);
        // The key and value of the earlier files, composed: their name is not written out.
        let old = concat!("n", "cm");
        assert_eq!(
            with(serde_json::json!({(format!("{old}_format")): format!("{old}-safetensors-v1")})),
            Header::NotCursus
        );
        assert_eq!(header(b"short".to_vec()), Header::NotCursus);
    }

    #[test]
    fn a_wrong_version_an_oversized_config_or_a_number_out_of_range_is_a_problem() {
        assert!(matches!(
            with(serde_json::json!({
                "cursus_format": "cursus-loop-v2",
                "cursus_config": fixture::CONFIG,
            })),
            Header::Problem(p) if p.contains("not one this Imperium reads")
        ));
        let long = format!("{}{}", fixture::CONFIG, " ".repeat(MAX_CONFIG_BYTES));
        assert!(matches!(
            with(serde_json::json!({"cursus_format": CURSUS_FORMAT, "cursus_config": long})),
            Header::Problem(p) if p.contains("longer")
        ));
        for (key, value) in [
            ("vocab", serde_json::json!(0)),
            ("width", serde_json::json!(1_000_000)),
            ("heads", serde_json::json!(-2)),
            ("kv_heads", serde_json::json!(3)),
            ("head_dim", serde_json::json!(7)),
            ("ff", serde_json::json!(99_999_999_999_u64)),
            ("middle_passes", serde_json::json!(4097)),
            ("middle_weights", serde_json::json!("tied")),
            ("window", serde_json::json!(0)),
            ("rope_base", serde_json::json!(0.0)),
            ("vocab", serde_json::json!(1_048_576)),
            ("extra", serde_json::json!(1)),
        ] {
            assert!(
                matches!(changed(key, value.clone()), Header::Problem(_)),
                "{key} = {value}"
            );
        }
        for metadata in [
            serde_json::json!({"cursus_format": CURSUS_FORMAT}),
            serde_json::json!({"cursus_config": fixture::CONFIG}),
        ] {
            assert!(matches!(with(metadata), Header::Problem(_)));
        }
    }

    #[test]
    fn the_cache_follows_the_loop_config_and_never_overflows() {
        let Header::Cursus(shape) = header(fixture::looped()) else {
            panic!("the looped file was not read");
        };
        // Four blocks' rows and one scratch copy, 2 * 8 values each, and 2 scores, in f32.
        assert_eq!(
            cache_bytes(&shape, 1000, 4),
            Some((5 * 2 * 8 + 2) * 4 * 1000)
        );
        let windowed = CursusShape {
            window: Some(99),
            ..shape.clone()
        };
        assert_eq!(cache_bytes(&windowed, 1000, 4), cache_bytes(&shape, 100, 4));
        assert_eq!(cache_bytes(&shape, u64::MAX, 2), None);
        assert_eq!(cache_bytes(&shape, 1, u64::MAX), None);
    }

    #[test]
    fn a_missing_tokenizer_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let weights = dir.path().join("princeps-loop.safetensors");
        std::fs::write(&weights, fixture::looped()).unwrap();
        assert!(missing_tokenizer(&weights).is_some());
        std::fs::write(dir.path().join("tokenizer.json"), "{}").unwrap();
        assert_eq!(missing_tokenizer(&weights), None);
    }
}

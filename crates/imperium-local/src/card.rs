//! A local model's card from its own metadata: the GGUF header's `general.*` fields, a vision
//! projector beside it, and the Hugging Face model card (`README.md` with front matter) in its
//! folder when one was downloaded with it. Agents read it, with the user's own card, when they
//! pick a model to delegate to (`list_models`); nothing here loads the model.

use std::io::Read;
use std::path::Path;

use crate::scan::{Format, LocalModel};

/// Most bytes of a `README.md` read for its front matter and first paragraph.
const README_BYTES: u64 = 64 * 1024;
/// Longest description or summary kept, in characters.
const SUMMARY_CHARS: usize = 400;

/// What a model is good at, guessed from the words of its name, tags and pipeline: each entry
/// is a strength and the words that suggest it.
const STRENGTHS: [(&str, &[&str]); 8] = [
    (
        "coding",
        &[
            "coder",
            "code",
            "codestral",
            "starcoder",
            "starcoder2",
            "devstral",
            "codegemma",
            "codellama",
            "programming",
        ],
    ),
    ("math", &["math", "mathstral"]),
    (
        "step-by-step reasoning",
        &["r1", "thinking", "reasoning", "qwq", "think"],
    ),
    (
        "reading images",
        &[
            "vl",
            "vision",
            "llava",
            "pixtral",
            "multimodal",
            "image-text-to-text",
        ],
    ),
    (
        "tool calling",
        &["tool", "tools", "function-calling", "hermes", "xlam"],
    ),
    (
        "creative writing",
        &["writer", "writing", "creative", "story", "roleplay"],
    ),
    (
        "following instructions and chat",
        &["instruct", "chat", "it", "conversational"],
    ),
    (
        "text embeddings (not chat)",
        &["embed", "embedding", "feature-extraction"],
    ),
];

/// The model's card from its metadata, as a few short lines; empty when nothing is known
/// beyond the id.
pub fn metadata_card(model: &LocalModel) -> String {
    let about = &model.info.about;
    let readme = readme_of(model);
    let languages = if about.languages.is_empty() {
        &readme.languages
    } else {
        &about.languages
    };
    [
        identity_line(model),
        build_line(model),
        strengths_line(model, &readme),
        model
            .mmproj
            .is_some()
            .then(|| "Reads images: a vision projector (mmproj) is beside it.".to_string()),
        (model.format == Format::Safetensors)
            .then(|| "A Hugging Face folder, served by vLLM.".to_string()),
        (model.format == Format::CursusSafetensors)
            .then(|| "A Cursus weight file (Princeps), served by cursus-server.".to_string()),
        list_line("Tags", &unique(about.tags.iter().chain(&readme.tags))),
        list_line(
            "Languages",
            &languages.iter().map(String::as_str).collect::<Vec<_>>(),
        ),
        readme
            .base_model
            .as_ref()
            .map(|base| format!("Base model: {base}.")),
        about
            .license
            .as_ref()
            .or(readme.license.as_ref())
            .map(|license| format!("License: {license}.")),
        about
            .description
            .as_ref()
            .or(readme.summary.as_ref())
            .map(|description| clip(description)),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n")
}

/// `label: a, b, c.`, or `None` for no items.
fn list_line(label: &str, items: &[&str]) -> Option<String> {
    (!items.is_empty()).then(|| format!("{label}: {}.", items.join(", ")))
}

/// The texts without repeats, in the order first seen.
fn unique<'a>(texts: impl Iterator<Item = &'a String>) -> Vec<&'a str> {
    texts
        .map(String::as_str)
        .fold(Vec::new(), |mut seen, text| {
            if !seen.contains(&text) {
                seen.push(text);
            }
            seen
        })
}

/// Who the model is: its name, size, fine-tune and repository.
fn identity_line(model: &LocalModel) -> Option<String> {
    let info = &model.info;
    let about = &info.about;
    let parts: Vec<String> = info
        .name
        .as_ref()
        .or(about.basename.as_ref())
        .cloned()
        .into_iter()
        .chain(
            about
                .size_label
                .as_ref()
                .map(|size| format!("{size} parameters")),
        )
        .chain(
            about
                .finetune
                .as_ref()
                .map(|finetune| format!("{finetune} fine-tune")),
        )
        .chain(model.repo.as_ref().map(|repo| format!("from {repo}")))
        .collect();
    (!parts.is_empty()).then(|| format!("{}.", parts.join(", ")))
}

/// How it is built: architecture, quantisation and trained context.
fn build_line(model: &LocalModel) -> Option<String> {
    let info = &model.info;
    let parts: Vec<String> = info
        .architecture
        .as_ref()
        .map(|arch| format!("architecture {arch}"))
        .into_iter()
        .chain(
            info.quantization_label(&model.path)
                .map(|quant| format!("quantisation {quant}")),
        )
        .chain(
            info.context_length
                .map(|context| format!("trained for {context} tokens of context")),
        )
        .collect();
    (!parts.is_empty()).then(|| format!("{}.", capitalise(&parts.join("; "))))
}

/// The lowercase words of `text`, each hyphen-separated part and the whole hyphenated word.
fn cue_words_of(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '-')
        .flat_map(|part| {
            let part = part.to_lowercase();
            let mut out: Vec<String> = part.split('-').map(str::to_string).collect();
            out.push(part);
            out
        })
        .filter(|word| !word.is_empty())
        .collect()
}

/// Words that suggest strengths: the id, names, tags and the model card's pipeline.
fn cue_words(model: &LocalModel, readme: &Readme) -> Vec<String> {
    let info = &model.info;
    let about = &info.about;
    std::iter::once(&model.id)
        .chain(
            [&info.name, &about.basename, &about.finetune, &model.repo]
                .into_iter()
                .flatten(),
        )
        .chain(about.tags.iter().chain(&readme.tags))
        .chain(readme.pipeline.iter())
        .flat_map(|text| cue_words_of(text))
        .collect()
}

/// What the model is likely good at, from the words of its name and metadata.
fn strengths_line(model: &LocalModel, readme: &Readme) -> Option<String> {
    let words = cue_words(model, readme);
    let found: Vec<&str> = STRENGTHS
        .iter()
        .filter(|(_, cues)| cues.iter().any(|cue| words.iter().any(|w| w == cue)))
        .map(|(strength, _)| *strength)
        .collect();
    let vision = model.mmproj.is_some() && !found.contains(&"reading images");
    let strengths: Vec<&str> = found
        .into_iter()
        .chain(vision.then_some("reading images"))
        .collect();
    (!strengths.is_empty()).then(|| {
        format!(
            "Likely good at (from its name and metadata): {}.",
            strengths.join(", ")
        )
    })
}

fn capitalise(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// `text` on one line, cut at [`SUMMARY_CHARS`] characters.
fn clip(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= SUMMARY_CHARS {
        return flat;
    }
    let cut: String = flat.chars().take(SUMMARY_CHARS).collect();
    format!("{}…", cut.trim_end())
}

/// What a Hugging Face model card says.
#[derive(Debug, Default, PartialEq, Eq)]
struct Readme {
    tags: Vec<String>,
    languages: Vec<String>,
    pipeline: Option<String>,
    base_model: Option<String>,
    license: Option<String>,
    /// The first paragraph of prose after the front matter.
    summary: Option<String>,
}

/// The model card in the model's folder, when it is a Hugging Face one (a `README.md` that
/// starts with front matter); other READMEs say nothing about this model in particular.
fn readme_of(model: &LocalModel) -> Readme {
    let dir = if model.path.is_dir() {
        Some(model.path.as_path())
    } else {
        model.path.parent()
    };
    dir.and_then(|dir| read_prefix(&dir.join("README.md")))
        .map(|text| parse_readme(&text))
        .unwrap_or_default()
}

fn read_prefix(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(README_BYTES).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Reads the front matter's top-level keys (a value on the key's line, or a list of `- item`
/// lines under it) and the first paragraph of prose after it.
fn parse_readme(text: &str) -> Readme {
    let mut readme = Readme::default();
    let text = text.trim_start_matches('\u{feff}');
    let Some(rest) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return readme;
    };
    let Some(end) = rest.find("\n---") else {
        return readme;
    };
    let (front, body) = (&rest[..end], &rest[end + 4..]);
    let mut key = String::new();
    for line in front.lines() {
        let unquote = |value: &str| value.trim().trim_matches(['"', '\'']).to_string();
        if let Some(item) = line.trim_start().strip_prefix("- ") {
            let item = unquote(item);
            if item.is_empty() {
                continue;
            }
            match key.as_str() {
                "tags" => readme.tags.push(item),
                "language" => readme.languages.push(item),
                "base_model" if readme.base_model.is_none() => readme.base_model = Some(item),
                _ => {}
            }
            continue;
        }
        if line.starts_with([' ', '\t']) {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        key = name.trim().to_string();
        let value = unquote(value);
        if value.is_empty() {
            continue;
        }
        let list = |value: &str| -> Vec<String> {
            value
                .trim_matches(['[', ']'])
                .split(',')
                .map(unquote)
                .filter(|item| !item.is_empty())
                .collect()
        };
        match key.as_str() {
            "pipeline_tag" => readme.pipeline = Some(value),
            "license" => readme.license = Some(value),
            "base_model" => readme.base_model = list(&value).into_iter().next(),
            "tags" => readme.tags = list(&value),
            "language" => readme.languages = list(&value),
            _ => {}
        }
    }
    readme.summary = body
        .split("\n\n")
        .map(str::trim)
        .find(|paragraph| {
            paragraph.chars().next().is_some_and(char::is_alphabetic)
                && !paragraph.starts_with(['#', '<', '!', '[', '|'])
        })
        .map(clip);
    readme
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::{About, GgufInfo};
    use std::path::PathBuf;

    fn model(id: &str, path: PathBuf) -> LocalModel {
        LocalModel {
            id: id.into(),
            path,
            parts: 1,
            size_bytes: 1,
            info: GgufInfo::default(),
            mmproj: None,
            format: Format::Gguf,
            repo: None,
        }
    }

    #[test]
    fn the_card_says_what_the_header_and_name_suggest() {
        let mut coder = model(
            "Qwen3-Coder-30B-A3B-Instruct-Q4_K_M",
            PathBuf::from("/nowhere/x.gguf"),
        );
        coder.info = GgufInfo {
            architecture: Some("qwen3moe".into()),
            name: Some("Qwen3 Coder 30B A3B Instruct".into()),
            context_length: Some(262_144),
            file_type: Some(15),
            about: About {
                size_label: Some("30B-A3B".into()),
                tags: vec!["text-generation".into()],
                license: Some("apache-2.0".into()),
                ..About::default()
            },
            ..GgufInfo::default()
        };
        coder.repo = Some("unsloth/Qwen3-Coder-30B-A3B-Instruct-GGUF".into());
        let card = metadata_card(&coder);
        assert!(
            card.starts_with("Qwen3 Coder 30B A3B Instruct, 30B-A3B parameters"),
            "{card}"
        );
        assert!(card.contains("Architecture qwen3moe"), "{card}");
        assert!(card.contains("trained for 262144 tokens"), "{card}");
        assert!(
            card.contains("Likely good at (from its name and metadata): coding, following instructions and chat."),
            "{card}"
        );
        assert!(card.contains("License: apache-2.0."), "{card}");

        let mut eyes = model("gemma-3-4b-it", PathBuf::from("/nowhere/g.gguf"));
        eyes.mmproj = Some(PathBuf::from("/nowhere/mmproj.gguf"));
        let card = metadata_card(&eyes);
        assert!(card.contains("reading images"), "{card}");
        assert!(card.contains("vision projector"), "{card}");

        assert_eq!(
            metadata_card(&model("x", PathBuf::from("/nowhere/x.gguf"))),
            ""
        );
    }

    #[test]
    fn a_hugging_face_model_card_beside_the_model_is_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("README.md"),
            "---\nlicense: mit\npipeline_tag: text-generation\nbase_model:\n- org/Base-7B\ntags:\n- writing\n- \"roleplay\"\nlanguage: [en, fr]\n---\n\n# Story Writer\n\n![badge](x)\n\nA model tuned for long-form fiction and essays.\nIt keeps a consistent voice.\n\nMore text.\n",
        )
        .unwrap();
        let writer = model("story-7b-q4", dir.path().join("story-7b-q4.gguf"));
        let card = metadata_card(&writer);
        assert!(card.contains("creative writing"), "{card}");
        assert!(card.contains("Tags: writing, roleplay."), "{card}");
        assert!(card.contains("Languages: en, fr."), "{card}");
        assert!(card.contains("Base model: org/Base-7B."), "{card}");
        assert!(card.contains("License: mit."), "{card}");
        assert!(
            card.contains(
                "A model tuned for long-form fiction and essays. It keeps a consistent voice."
            ),
            "{card}"
        );

        // A README without front matter is not a model card.
        std::fs::write(dir.path().join("README.md"), "# My models\n\nAll sorts.\n").unwrap();
        assert!(!metadata_card(&writer).contains("All sorts"));
    }

    #[test]
    fn repeated_tags_are_listed_once_in_the_order_first_seen() {
        let tags = ["b".to_string(), "a".to_string(), "b".to_string()];
        assert_eq!(unique(tags.iter()), ["b", "a"]);
        assert_eq!(
            list_line("Tags", &["b", "a"]).as_deref(),
            Some("Tags: b, a.")
        );
        assert_eq!(list_line("Tags", &[]), None);
    }

    #[test]
    fn cue_words_split_on_punctuation_and_keep_the_hyphenated_word() {
        assert_eq!(
            cue_words_of("Qwen2.5-Coder"),
            ["qwen2", "qwen2", "5", "coder", "5-coder"]
        );
    }
}

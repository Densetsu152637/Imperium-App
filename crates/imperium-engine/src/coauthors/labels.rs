//! Public labels are reconstructed from a family allowlist and a short numeric release.
//! No other part of an endpoint id can become public.
const FAMILIES: &[&str] = &[
    "Qwen",
    "Haiku",
    "Sonnet",
    "Opus",
    "Astra",
    "GPT",
    "Gemini",
    "Gemma",
    "Llama",
    "DeepSeek",
    "Grok",
    "Mistral",
    "Codestral",
    "Phi",
    "Claude",
    "Kimi",
    "GLM",
];

fn number(value: &str) -> bool {
    matches!(value.len(), 1..=2) && value.bytes().all(|b| b.is_ascii_digit())
}

fn release(value: &str, next: Option<&str>) -> Option<String> {
    let value = value.strip_prefix('v').unwrap_or(value);
    let (major, minor) = match value.split_once('.') {
        Some((major, minor)) if number(minor) => (major, Some(minor)),
        Some(_) => return None,
        None => (value, next.filter(|part| number(part))),
    };
    number(major).then(|| minor.map_or_else(|| major.to_owned(), |n| format!("{major}.{n}")))
}

pub(super) fn label(id: &str) -> Option<String> {
    if id.len() > 160
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" ._-/".contains(&b))
    {
        return None;
    }
    let id = id.to_ascii_lowercase();
    let name = match id.split_once('/') {
        Some((
            "anthropic" | "openai" | "qwen" | "google" | "meta-llama" | "deepseek-ai" | "imperium",
            name,
        )) if !name.contains('/') => name,
        Some(_) => return None,
        None => &id,
    };
    if name.contains("..") {
        return None;
    }
    let name = name.strip_suffix(".gguf").unwrap_or(name);
    let name = name.strip_prefix("claude-").unwrap_or(name);
    let parts: Vec<_> = name.split(['-', '_', ' ']).collect();
    let first = *parts.first()?;
    if let [major, minor, variant, ..] = parts.as_slice()
        && let Some(family) = ["Opus", "Sonnet", "Haiku"]
            .into_iter()
            .find(|v| v.eq_ignore_ascii_case(variant))
        && number(major)
        && number(minor)
        && id.contains("claude-")
    {
        return Some(format!("{family} {major}.{minor}"));
    }
    if let [major, variant, ..] = parts.as_slice()
        && let Some(family) = ["Opus", "Sonnet", "Haiku"]
            .into_iter()
            .find(|v| v.eq_ignore_ascii_case(variant))
        && let Some(version) = release(major, None)
        && id.contains("claude-")
    {
        return Some(format!("{family} {version}"));
    }
    let family = FAMILIES
        .iter()
        .find(|v| first.starts_with(&v.to_ascii_lowercase()))?;
    let tail = &first[family.len()..];
    let version = if tail.is_empty() {
        if parts.len() == 1 {
            return Some((*family).into());
        }
        release(parts[1], parts.get(2).copied())?
    } else {
        release(tail, parts.get(1).copied())?
    };
    Some(format!("{family} {version}"))
}

pub(super) fn trailer(name: &str) -> String {
    let slug = name.to_ascii_lowercase().replace(' ', "-");
    format!("Co-authored-by: {name} <{slug}@imperium.invalid>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_families_and_explicit_releases() {
        for (id, want) in [
            ("Qwen/Qwen4-32B-Instruct", "Qwen 4"),
            ("anthropic/claude-haiku-5-5-20261010", "Haiku 5.5"),
            ("claude-3-5-sonnet-20241022", "Sonnet 3.5"),
            ("Astra 6.3", "Astra 6.3"),
            ("gpt-5.4-mini", "GPT 5.4"),
            ("Qwen", "Qwen"),
            ("qwen4-32b-Q4_K_M.gguf", "Qwen 4"),
        ] {
            assert_eq!(label(id).as_deref(), Some(want), "{id}");
        }
        for id in [
            "../Qwen4",
            "/private/Qwen4",
            "C:\\secret\\Astra6",
            "token@private",
            "qwen4\nSigned-off-by: A",
            "sk-abcdef",
            "D:/models/qwen4.gguf",
            "https://token@host/gpt-4",
            "home/qwen4",
            "Astra-20250303",
        ] {
            assert_eq!(label(id), None, "{id}");
        }
    }
}

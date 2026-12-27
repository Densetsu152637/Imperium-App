use std::path::{Component, Path, PathBuf};

/// A `file:` URI for an absolute path.
#[must_use]
pub fn to_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.strip_prefix("//?/").unwrap_or(&text);
    let mut out = String::from("file://");
    if !text.starts_with('/') {
        out.push('/');
    }
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~:".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The path of a local `file:` URI. Other schemes and remote hosts give `None`.
#[must_use]
pub fn from_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    if !rest.starts_with('/') {
        return None;
    }
    let mut bytes = Vec::with_capacity(rest.len());
    let mut input = rest.bytes();
    while let Some(byte) = input.next() {
        if byte == b'%' {
            let hex = [input.next()?, input.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    let mut text = String::from_utf8(bytes).ok()?;
    // `/C:/x` is the Windows form.
    if text.as_bytes().get(2) == Some(&b':') {
        text.remove(0);
    }
    if text.starts_with("//") || text.contains('\0') {
        return None;
    }
    Some(PathBuf::from(text))
}

/// `path` resolved for comparison: its deepest existing part canonical, so a link cannot lead
/// out. `None` when it has a `..` component or is relative.
fn resolved(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    let mut rest = Vec::new();
    let mut base = path;
    loop {
        if let Ok(mut real) = base.canonicalize() {
            real.extend(rest.iter().rev());
            return Some(real);
        }
        rest.push(base.file_name()?.to_owned());
        base = base.parent()?;
    }
}

/// Whether `path` is `root` or inside it, following links.
#[must_use]
pub fn inside(root: &Path, path: &Path) -> bool {
    match (resolved(root), resolved(path)) {
        (Some(root), Some(path)) => path.starts_with(root),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_files_inside_the_folder_count() {
        let root = std::env::temp_dir();
        let file = root.join("a b.rs");
        assert_eq!(
            from_uri(&to_uri(&file)).map(|p| inside(&root, &p)),
            Some(true)
        );
        assert_eq!(from_uri("https://example.com/x"), None);
        assert_eq!(from_uri("file://host/share/x"), None);
        assert!(!inside(&root, &root.join("..").join("x")));
        assert!(!inside(&file, &root));
    }
}

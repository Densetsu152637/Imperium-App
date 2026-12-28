//! The walk of a writer task's work folder. It is a POSIX shell script that runs inside the
//! task's sandbox or container with the folder read-only, never in the daemon, so a link a command
//! left behind resolves inside the sandbox and the daemon opens no path of the work tree. Its
//! output is untrusted and read strictly here.

/// Lists every entry but `.git`: `kind`, path and mode or link target, each ending in NUL, then
/// `E`.
pub(super) const LIST: &str = r#"find . -name .git -prune -o ! -name . -exec sh -c '
for p do
  if [ -h "$p" ]; then printf "l\0%s\0%s\0" "$p" "$(readlink "$p")"
  elif [ -d "$p" ]; then :
  elif [ -f "$p" ]; then m=100644; [ -x "$p" ] && m=100755; printf "f\0%s\0%s\0" "$p" "$m"
  else printf "s\0%s\0-\0" "$p"
  fi
done' sh {} + && printf 'E\0'"#;

/// Takes pairs of path and blob id, and writes path, size and content of each file whose content
/// is another one, then an empty path.
pub(super) const READ: &str = r#"while [ $# -ge 2 ]; do
  p=$1 h=$2
  shift 2
  [ ! -h "$p" ] && [ -f "$p" ] || exit 3
  n=$(($(wc -c < "$p")))
  s=$( { printf 'blob %s\0' "$n"; cat "$p"; } | sha1sum) || exit 4
  [ "${s%% *}" = "$h" ] && continue
  printf '%s\0%s\0' "$p" "$n"
  head -c "$n" "$p"
done
printf '\0'"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Kind {
    /// A regular file, with whether it is executable.
    File(bool),
    Link(Vec<u8>),
}

const BAD: &str = "the walk of the folder gave a record that is not accepted";

/// A record's path without its `./`, if it is a name that may be committed.
fn path(record: &[u8]) -> Result<String, String> {
    let text = std::str::from_utf8(record).map_err(|_| BAD)?;
    let text = text.strip_prefix("./").ok_or(BAD)?;
    let good = !text.is_empty()
        && !text.chars().any(char::is_control)
        && text.split('/').all(|part| {
            !part.is_empty() && part != "." && part != ".." && !part.eq_ignore_ascii_case(".git")
        });
    if good {
        Ok(text.to_string())
    } else {
        Err(BAD.into())
    }
}

/// Reads the output of [`LIST`]. One bad record, or a missing end, refuses the whole walk.
pub(super) fn parse_list(out: &[u8]) -> Result<Vec<(String, Kind)>, String> {
    let body = out
        .strip_suffix(b"E\0")
        .ok_or("the list of files was cut off")?;
    if body.is_empty() {
        return Ok(Vec::new());
    }
    let body = body.strip_suffix(b"\0").ok_or(BAD)?;
    let fields: Vec<&[u8]> = body.split(|&b| b == 0).collect();
    if !fields.len().is_multiple_of(3) {
        return Err(BAD.into());
    }
    fields
        .chunks(3)
        .map(|record| {
            let name = path(record[1])?;
            let kind = match (record[0], record[2]) {
                (b"f", b"100644") => Kind::File(false),
                (b"f", b"100755") => Kind::File(true),
                (b"l", target) if !target.is_empty() => Kind::Link(target.to_vec()),
                (b"s", _) => return Err(format!("{name} is a FIFO, socket or device file")),
                _ => return Err(BAD.into()),
            };
            Ok((name, kind))
        })
        .collect()
}

/// Files by path, with their bytes.
type Files = Vec<(String, Vec<u8>)>;

/// Reads the output of [`READ`], or `None` when it was cut off.
pub(super) fn parse_read(mut out: &[u8]) -> Result<Option<Files>, String> {
    let mut files = Vec::new();
    loop {
        let Some(end) = out.iter().position(|&b| b == 0) else {
            return Ok(None);
        };
        if end == 0 {
            return if out.len() == 1 {
                Ok(Some(files))
            } else {
                Err(BAD.into())
            };
        }
        let name = path(&out[..end])?;
        out = &out[end + 1..];
        let Some(end) = out.iter().position(|&b| b == 0) else {
            return Ok(None);
        };
        let size: usize = std::str::from_utf8(&out[..end])
            .ok()
            .and_then(|size| size.parse().ok())
            .ok_or(BAD)?;
        out = &out[end + 1..];
        if size > out.len() {
            return Ok(None);
        }
        files.push((name, out[..size].to_vec()));
        out = &out[size..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_records_are_refused() {
        for record in [
            "f\0./a/../b\x00100644\0",
            "f\0./a\nb\x00100644\0",
            "f\0./a\tb\x00100644\0",
            "f\0\x00100644\0",
            "f\0./\x00100644\0",
            "f\0./.GIT/config\x00100644\0",
            "f\0/etc/passwd\x00100644\0",
            "f\0./a\x00160000\0",
            "f\0./a\0b\x00100644\0",
            "s\0./pipe\0-\0",
        ] {
            let out = [record.as_bytes(), b"E\0"].concat();
            assert!(parse_list(&out).is_err(), "{record:?}");
        }
        assert!(parse_list(b"f\0./a\x00100644\0").is_err(), "no end");
        assert_eq!(parse_list(b"E\0"), Ok(Vec::new()));
        assert_eq!(parse_read(b"./a\x003\0ab"), Ok(None));
        assert_eq!(
            parse_read(b"./a\x002\0ab\0"),
            Ok(Some(vec![("a".to_string(), b"ab".to_vec())]))
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_script_records_a_link_without_following_it_and_marks_a_fifo() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("canary"), "canary").unwrap();
        let work = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), work.path().join("out")).unwrap();
        std::fs::create_dir(work.path().join(".git")).unwrap();
        std::fs::write(work.path().join(".git/config"), "x").unwrap();
        std::fs::write(work.path().join("a b"), "x").unwrap();
        let list = || {
            std::process::Command::new("sh")
                .args(["-c", LIST])
                .current_dir(work.path())
                .output()
                .unwrap()
                .stdout
        };
        let listed = parse_list(&list()).unwrap();
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert!(
            listed
                .iter()
                .any(|(p, k)| p == "out" && matches!(k, Kind::Link(_)))
        );
        let made = std::process::Command::new("mkfifo")
            .arg(work.path().join("pipe"))
            .status();
        assert!(made.unwrap().success());
        assert!(parse_list(&list()).is_err());
    }
}

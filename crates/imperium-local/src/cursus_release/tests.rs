use super::*;
use sha2::{Digest, Sha256};
use std::io::Write;

const PLATFORM: &str = "test-x64";

fn sha(bytes: &[u8]) -> String {
    imperium_api::encoding::hex(&Sha256::digest(bytes))
}

/// A release of one `tar.gz` holding the server and a library beside it.
fn fixture(dir: &Path, tag: &str, body: &[u8]) -> (PinFile, Release, Vec<PathBuf>) {
    let name = "cursus-test.tar.gz";
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    for (path, content) in [
        (cursus_runtime::exe_name(), body),
        ("lib/builtins.bin", b"lib"),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, path, content).unwrap();
    }
    let bytes = tar.into_inner().unwrap().finish().unwrap();
    let archive = dir.join(name);
    File::create(&archive).unwrap().write_all(&bytes).unwrap();
    let pin = PinFile {
        release: Some(Pin {
            repository: "example/example".into(),
            tag: tag.into(),
            assets: vec![PinAsset {
                platform: PLATFORM.into(),
                name: name.into(),
                sha256: sha(&bytes),
                cuda: false,
            }],
        }),
        revoked: Vec::new(),
    };
    let release = serde_json::from_value(serde_json::json!({
        "tag_name": tag,
        "assets": [{"name": name, "url": "u", "digest": format!("sha256:{}", sha(&bytes))}],
    }))
    .unwrap();
    (pin, release, vec![archive])
}

fn install(data: &Path, source: &Path, tag: &str, body: &[u8]) -> Result<Installed, String> {
    let (pin, release, archives) = fixture(source, tag, body);
    place(
        data,
        &pin,
        PLATFORM,
        &release,
        &archives,
        1,
        Verdict::Unknown,
    )
}

#[test]
fn the_shipped_pin_names_no_release_so_everything_refuses() {
    assert!(pin_file().release.is_none());
    assert_eq!(pin_file().select(PLATFORM).unwrap_err(), NO_PIN);
}

#[test]
fn a_hash_that_differs_from_the_pin_or_github_is_refused_and_nothing_replaced() {
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    install(data.path(), source.path(), "v1", b"first").unwrap();
    let before = installed(data.path()).unwrap();

    let (mut pin, release, archives) = fixture(source.path(), "v2", b"second");
    pin.release.as_mut().unwrap().assets[0].sha256 = sha(b"other");
    let refused = place(
        data.path(),
        &pin,
        PLATFORM,
        &release,
        &archives,
        2,
        Verdict::Unknown,
    );
    assert!(refused.unwrap_err().contains("not the pinned one"));

    let (pin, mut release, archives) = fixture(source.path(), "v2", b"second");
    release.assets[0].digest = Some(format!("sha256:{}", sha(b"other")));
    assert!(
        place(
            data.path(),
            &pin,
            PLATFORM,
            &release,
            &archives,
            2,
            Verdict::Unknown
        )
        .is_err()
    );

    let (pin, release, archives) = fixture(source.path(), "v2", b"second");
    std::fs::write(&archives[0], b"swapped").unwrap();
    assert!(
        place(
            data.path(),
            &pin,
            PLATFORM,
            &release,
            &archives,
            2,
            Verdict::Unknown
        )
        .is_err()
    );

    assert_eq!(installed(data.path()).unwrap(), before);
    assert!(verify_with(data.path(), &[]).unwrap().is_some());
}

#[test]
fn a_revoked_release_is_neither_installed_nor_launched() {
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    install(data.path(), source.path(), "v1", b"server").unwrap();
    let revoked = vec!["v1".to_string()];
    assert!(
        verify_with(data.path(), &revoked)
            .err()
            .unwrap()
            .contains("withdrawn")
    );
    let (mut pin, ..) = fixture(source.path(), "v1", b"server");
    pin.revoked = revoked;
    assert!(pin.select(PLATFORM).unwrap_err().contains("withdrawn"));
}

#[test]
fn a_changed_missing_or_extra_file_is_refused_at_launch() {
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    for file in [cursus_runtime::exe_name(), "lib/builtins.bin"] {
        install(data.path(), source.path(), "v1", b"server").unwrap();
        std::fs::write(build_dir(data.path(), "v1").join(file), b"tampered").unwrap();
        assert!(
            verify_with(data.path(), &[])
                .err()
                .unwrap()
                .contains("changed")
        );
    }
    install(data.path(), source.path(), "v1", b"server").unwrap();
    std::fs::write(build_dir(data.path(), "v1").join("lib/extra.dll"), b"x").unwrap();
    assert!(
        verify_with(data.path(), &[])
            .err()
            .unwrap()
            .contains("added or missing")
    );
}

#[cfg(windows)]
#[test]
fn verified_files_cannot_be_replaced_while_held_and_can_after() {
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    install(data.path(), source.path(), "v1", b"server").unwrap();
    let library = build_dir(data.path(), "v1").join("lib/builtins.bin");
    let held = verify_with(data.path(), &[]).unwrap().unwrap();
    assert!(std::fs::write(&library, b"new").is_err());
    assert!(std::fs::remove_file(&library).is_err());
    drop(held);
    std::fs::write(&library, b"new").unwrap();
}

#[test]
fn a_new_pinned_release_waits_and_remove_takes_the_installed_one() {
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let current = install(data.path(), source.path(), "v1", b"server").unwrap();
    let (pin, ..) = fixture(source.path(), "v2", b"newer");
    assert_eq!(waiting(&pin, Some(&current), "ask").as_deref(), Some("v2"));
    assert_eq!(waiting(&pin, Some(&current), "off"), None);
    assert_eq!(installed(data.path()).unwrap().unwrap().tag, "v1");
    assert_eq!(remove(data.path()).unwrap().as_deref(), Some("v1"));
    assert!(verify_with(data.path(), &[]).unwrap().is_none());
}

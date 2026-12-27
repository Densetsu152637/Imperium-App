use super::*;

const HOST: &str = "https://speech.example.com/v1";

fn params(mode: VoiceConsentMode, origin: &str) -> VoiceConsentGrantParams {
    VoiceConsentGrantParams {
        endpoint: "cloud".into(),
        origin: origin.into(),
        kind: VoiceKind::Audio,
        mode,
    }
}

fn refused(data: &Path, base_url: &str, kind: VoiceKind) -> bool {
    match gate(data, "cloud", base_url, kind) {
        Ok(_) => false,
        Err(error) => {
            assert_eq!(error.code, codes::VOICE_CONSENT_REQUIRED);
            true
        }
    }
}

#[test]
fn a_host_without_consent_is_refused_and_this_machine_never_asks() {
    let data = tempfile::tempdir().unwrap();
    assert!(refused(data.path(), HOST, VoiceKind::Audio));
    assert!(refused(
        data.path(),
        "http://127.0.0.1.example.com/v1",
        VoiceKind::Audio
    ));
    for local in [
        "http://127.0.0.1:8080/v1",
        "http://[::1]:8080/v1",
        "http://localhost:1/v1",
    ] {
        assert!(!refused(data.path(), local, VoiceKind::Text), "{local}");
    }
}

#[test]
fn once_is_used_by_the_next_matching_request_only() {
    let data = tempfile::tempdir().unwrap();
    grant(data.path(), &params(VoiceConsentMode::Once, HOST)).unwrap();
    assert!(refused(data.path(), HOST, VoiceKind::Text));
    assert!(!refused(data.path(), HOST, VoiceKind::Audio));
    assert!(refused(data.path(), HOST, VoiceKind::Audio));
    assert!(list(data.path()).is_empty());
}

#[test]
fn always_holds_for_that_host_until_revoked() {
    let data = tempfile::tempdir().unwrap();
    grant(data.path(), &params(VoiceConsentMode::Always, HOST)).unwrap();
    assert!(!refused(data.path(), HOST, VoiceKind::Audio));
    assert!(!refused(data.path(), HOST, VoiceKind::Audio));
    // A changed host, port or scheme is another place.
    for moved in [
        "https://other.example.com/v1",
        "https://speech.example.com:8443/v1",
    ] {
        assert!(refused(data.path(), moved, VoiceKind::Audio), "{moved}");
    }
    assert_eq!(
        list(data.path())[0].origin,
        "https://speech.example.com:443"
    );
    let params = VoiceConsentRevokeParams {
        endpoint: "cloud".into(),
        origin: "https://speech.example.com:443".into(),
        kind: VoiceKind::Audio,
    };
    revoke(data.path(), &params).unwrap();
    assert!(refused(data.path(), HOST, VoiceKind::Audio));
}

#[test]
fn an_unreadable_record_is_no_consent() {
    let data = tempfile::tempdir().unwrap();
    std::fs::write(data.path().join(VOICE_CONSENT_FILE), "not json").unwrap();
    assert!(refused(data.path(), HOST, VoiceKind::Audio));
}

#[tokio::test]
async fn a_redirect_is_an_error_and_is_not_followed() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let served = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let _ = socket.read(&mut [0; 4096]).await;
        let answer = "HTTP/1.1 307 Temporary Redirect\r\nlocation: https://speech.example.com/\r\n\
                      content-length: 0\r\nconnection: close\r\n\r\n";
        socket.write_all(answer.as_bytes()).await.unwrap();
    });
    let data = tempfile::tempdir().unwrap();
    let media = imperium_media::Media {
        image: None,
        speech: None,
        video: None,
        transcription: Some(imperium_media::Service {
            base_url: base.clone(),
            api_key: None,
            model: "m".into(),
        }),
    };
    let http = gate(data.path(), "local", &base, VoiceKind::Audio).unwrap();
    let error = media
        .transcribe_bytes(&http, vec![0; 8], "speech.wav", None)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("redirect"), "{error}");
    served.await.unwrap();
}

#[tokio::test]
async fn hosted_transcription_sends_nothing_without_consent_or_once_back_on_local() {
    use base64::Engine;
    use imperium_config::{Config, Layer, Paths, Source};
    // Not a loopback address, so consent is needed; a request to it would reach this listener.
    let listener = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let configured = |transcription: &str| {
        let text = format!(
            "[voice]\ntranscription = \"{transcription}\"\n[endpoints.cloud]\n\
             base_url = \"http://0.0.0.0:{port}/v1\"\n[media.transcription]\n\
             endpoint = \"cloud\"\nmodel = \"m\"\n"
        );
        Config::from_layers([
            Layer::defaults(),
            Layer::new(Source::User("test".into()), text.parse().unwrap()),
        ])
        .settings()
        .unwrap()
    };
    for (transcription, hosted) in [("hosted", true), ("local", false)] {
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), configured(transcription), None);
        let recording = imperium_protocol::methods::VoiceTranscribeParams {
            audio: base64::engine::general_purpose::STANDARD.encode(b"abc"),
            mime: "audio/wav".into(),
            partial: None,
        };
        let error = crate::attachments::transcribe(state, recording)
            .await
            .unwrap_err();
        assert_eq!(error.code == codes::VOICE_CONSENT_REQUIRED, hosted);
        assert!(
            listener.accept().is_err(),
            "{transcription}: a request was sent"
        );
    }
}

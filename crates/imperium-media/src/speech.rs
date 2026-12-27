//! Speech generators behind one trait, like [`crate::ImageGenerator`]: the OpenAI-compatible
//! speech API here, and the daemon's media sidecar.

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use serde_json::json;

use crate::{MediaError, Service, TIMEOUT, authorized, refuse_redirect, service_error};

/// The spoken audio and the file extension of its format.
#[derive(Debug)]
pub struct Speech {
    pub bytes: Vec<u8>,
    pub extension: &'static str,
}

pub type SpeechFuture<'a> = Pin<Box<dyn Future<Output = Result<Speech, MediaError>> + Send + 'a>>;

pub type Mp3Future<'a> = Pin<Box<dyn Future<Output = Result<Vec<u8>, MediaError>> + Send + 'a>>;

/// Speaks text for `media_speak`.
pub trait SpeechGenerator: Send + Sync + fmt::Debug {
    /// The model recorded in each recording's provenance.
    fn model(&self) -> &str;
    /// The HTTP endpoint speech is sent to, for the consent gate; `None` on this computer.
    fn base_url(&self) -> Option<&str> {
        None
    }
    /// MP3 bytes at `speed`, for `voice.speak`'s hosted engine.
    fn mp3<'a>(
        &'a self,
        _http: &'a reqwest::Client,
        _text: &'a str,
        _voice: Option<&'a str>,
        _speed: f64,
    ) -> SpeechFuture<'a> {
        Box::pin(async { Err(MediaError::NotConfigured("speech")) })
    }
    /// The voice used when the call names none.
    fn default_voice(&self) -> &str;
    fn speak<'a>(
        &'a self,
        http: &'a reqwest::Client,
        text: &'a str,
        voice: &'a str,
    ) -> SpeechFuture<'a>;
    /// Speech as MP3 bytes at `speed`, for `voice.speak`. Only a speech service offers it.
    fn speak_mp3<'a>(
        &'a self,
        _http: &'a reqwest::Client,
        _text: &'a str,
        _voice: &'a str,
        _speed: f64,
    ) -> Mp3Future<'a> {
        Box::pin(async { Err(MediaError::NotConfigured("speech")) })
    }
}

/// `POST /audio/speech`.
#[derive(Debug)]
pub struct OpenAiSpeech {
    pub service: Service,
    pub voice: String,
}

impl SpeechGenerator for OpenAiSpeech {
    fn model(&self) -> &str {
        &self.service.model
    }

    fn default_voice(&self) -> &str {
        &self.voice
    }

    fn base_url(&self) -> Option<&str> {
        Some(&self.service.base_url)
    }

    fn mp3<'a>(
        &'a self,
        http: &'a reqwest::Client,
        text: &'a str,
        voice: Option<&'a str>,
        speed: f64,
    ) -> SpeechFuture<'a> {
        Box::pin(async move {
            let service = &self.service;
            let response = authorized(
                http.post(format!("{}/audio/speech", service.base_url)),
                service,
            )
            .json(&json!({
                "model": service.model, "input": text, "speed": speed,
                "voice": voice.unwrap_or(&self.voice), "response_format": "mp3",
            }))
            .timeout(TIMEOUT)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(service_error)?;
            let bytes = refuse_redirect(response)?
                .bytes()
                .await
                .map_err(service_error)?;
            Ok(Speech {
                bytes: bytes.to_vec(),
                extension: "mp3",
            })
        })
    }

    fn speak<'a>(
        &'a self,
        http: &'a reqwest::Client,
        text: &'a str,
        voice: &'a str,
    ) -> SpeechFuture<'a> {
        Box::pin(async move {
            let service = &self.service;
            let response = authorized(
                http.post(format!("{}/audio/speech", service.base_url)),
                service,
            )
            .json(&json!({"model": service.model, "input": text, "voice": voice, "response_format": "mp3"}))
            .timeout(TIMEOUT)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(service_error)?;
            let response = refuse_redirect(response)?;
            let bytes = response.bytes().await.map_err(service_error)?;
            Ok(Speech {
                bytes: bytes.to_vec(),
                extension: "mp3",
            })
        })
    }

    fn speak_mp3<'a>(
        &'a self,
        http: &'a reqwest::Client,
        text: &'a str,
        voice: &'a str,
        speed: f64,
    ) -> Mp3Future<'a> {
        Box::pin(async move {
            let service = &self.service;
            let response = authorized(
                http.post(format!("{}/audio/speech", service.base_url)),
                service,
            )
            .json(&json!({
                "model": service.model, "input": text, "speed": speed,
                "voice": voice, "response_format": "mp3",
            }))
            .timeout(TIMEOUT)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(service_error)?;
            let bytes = refuse_redirect(response)?
                .bytes()
                .await
                .map_err(service_error)?;
            Ok(bytes.to_vec())
        })
    }
}

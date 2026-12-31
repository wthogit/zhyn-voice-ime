use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use reqwest::multipart::{Form, Part};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::audio::AudioClip;

#[derive(Debug, Error)]
pub enum SttError {
    #[error("API key is missing; run `zhyn-voice-ime setup`")]
    MissingKey,
    #[error("invalid STT configuration: {0}")]
    Config(String),
    #[error("audio encoding failed: {0}")]
    Encoding(String),
    #[error("authentication failed: {0}")]
    Authentication(String),
    #[error("account credit exhausted: {0}")]
    PaymentRequired(String),
    #[error("rate limited by the STT provider: {0}")]
    RateLimited(String),
    #[error("network error talking to the STT provider: {0}")]
    Network(String),
    #[error("the STT request timed out after {0:?}")]
    Timeout(Duration),
    #[error("the STT provider returned an error ({status}): {message}")]
    Provider { status: u16, message: String },
    #[error(
        "the STT provider returned 404 (endpoint or model not found); check the profile's base_url and model: {0}"
    )]
    NotFound(String),
    #[error("invalid response from the STT provider: {0}")]
    InvalidResponse(String),
    #[error("the STT provider returned an empty transcript")]
    EmptyTranscript,
}

#[async_trait]
pub trait SttProvider: Send + Sync {
    async fn transcribe(&self, clip: &AudioClip) -> Result<String, SttError>;
}

pub struct OpenAiAudioJsonSttProvider {
    client: reqwest::Client,
    endpoint: String,
    model: String,
    language: Option<String>,
    api_key: String,
    timeout: Duration,
}

impl OpenAiAudioJsonSttProvider {
    pub fn new(
        api_key: String,
        base_url: &str,
        model: &str,
        language: &str,
        timeout_s: f64,
    ) -> Result<Self, SttError> {
        if api_key.trim().is_empty() {
            return Err(SttError::MissingKey);
        }
        let timeout = stt_timeout(timeout_s)?;
        let base_url = base_url.trim_end_matches('/');
        if base_url.is_empty() {
            return Err(SttError::Config(
                "STT base URL must not be empty".to_string(),
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|error| SttError::Network(error.to_string()))?;

        Ok(Self {
            client,
            endpoint: format!("{base_url}/audio/transcriptions"),
            model: model.to_string(),
            language: (!language.trim().is_empty()).then(|| language.trim().to_string()),
            api_key,
            timeout,
        })
    }
}

#[derive(Serialize)]
struct InputAudio {
    data: String,
    format: &'static str,
}

#[derive(Serialize)]
struct TranscriptionRequest<'a> {
    model: &'a str,
    input_audio: InputAudio,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<&'a str>,
}

#[derive(Deserialize)]
struct TranscriptionResponse {
    text: Option<String>,
}

#[async_trait]
impl SttProvider for OpenAiAudioJsonSttProvider {
    async fn transcribe(&self, clip: &AudioClip) -> Result<String, SttError> {
        let wav = clip
            .to_wav()
            .map_err(|error| SttError::Encoding(error.to_string()))?;
        let request = TranscriptionRequest {
            model: &self.model,
            input_audio: InputAudio {
                data: BASE64.encode(wav),
                format: "wav",
            },
            language: self.language.as_deref(),
        };

        let response = self
            .client
            .post(&self.endpoint)
            .bearer_auth(&self.api_key)
            .json(&request)
            .send()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    SttError::Timeout(self.timeout)
                } else {
                    SttError::Network(error.to_string())
                }
            })?;

        let status = response.status().as_u16();
        let body = response.text().await.map_err(|error| {
            if error.is_timeout() {
                SttError::Timeout(self.timeout)
            } else {
                SttError::Network(error.to_string())
            }
        })?;

        interpret_response(status, &body)
    }
}

pub struct OpenAiAudioMultipartSttProvider {
    client: reqwest::Client,
    endpoint: String,
    model: String,
    language: Option<String>,
    api_key: String,
    timeout: Duration,
}

impl OpenAiAudioMultipartSttProvider {
    pub fn new(
        api_key: String,
        base_url: &str,
        model: &str,
        language: &str,
        timeout_s: f64,
    ) -> Result<Self, SttError> {
        if api_key.trim().is_empty() {
            return Err(SttError::MissingKey);
        }
        let timeout = stt_timeout(timeout_s)?;
        let base_url = base_url.trim_end_matches('/');
        if base_url.is_empty() {
            return Err(SttError::Config(
                "STT base URL must not be empty".to_string(),
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|error| SttError::Network(error.to_string()))?;

        Ok(Self {
            client,
            endpoint: format!("{base_url}/audio/transcriptions"),
            model: model.to_string(),
            language: (!language.trim().is_empty()).then(|| language.trim().to_string()),
            api_key,
            timeout,
        })
    }
}

fn stt_timeout(timeout_s: f64) -> Result<Duration, SttError> {
    if !timeout_s.is_finite() || timeout_s <= 0.0 {
        return Err(SttError::Config(
            "STT timeout must be a positive finite number".to_string(),
        ));
    }
    Duration::try_from_secs_f64(timeout_s)
        .ok()
        .filter(|timeout| !timeout.is_zero())
        .ok_or_else(|| {
            SttError::Config(
                "STT timeout must be a positive finite number within the supported range"
                    .to_string(),
            )
        })
}

#[async_trait]
impl SttProvider for OpenAiAudioMultipartSttProvider {
    async fn transcribe(&self, clip: &AudioClip) -> Result<String, SttError> {
        let wav = clip
            .to_wav()
            .map_err(|error| SttError::Encoding(error.to_string()))?;
        let file = Part::bytes(wav)
            .file_name("audio.wav")
            .mime_str("audio/wav")
            .map_err(|error| {
                SttError::Encoding(format!("invalid audio upload MIME type: {error}"))
            })?;
        let mut form = Form::new()
            .part("file", file)
            .text("model", self.model.clone())
            .text("response_format", "json");
        if let Some(language) = &self.language {
            form = form.text("language", language.clone());
        }

        let response = self
            .client
            .post(&self.endpoint)
            .bearer_auth(&self.api_key)
            .multipart(form)
            .send()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    SttError::Timeout(self.timeout)
                } else {
                    SttError::Network(error.to_string())
                }
            })?;

        let status = response.status().as_u16();
        let body = response.text().await.map_err(|error| {
            if error.is_timeout() {
                SttError::Timeout(self.timeout)
            } else {
                SttError::Network(error.to_string())
            }
        })?;

        interpret_response(status, &body)
    }
}

fn interpret_response(status: u16, body: &str) -> Result<String, SttError> {
    if (200..300).contains(&status) {
        let response: TranscriptionResponse = serde_json::from_str(body)
            .map_err(|error| SttError::InvalidResponse(error.to_string()))?;
        let text = response.text.unwrap_or_default().trim().to_string();
        if text.is_empty() {
            return Err(SttError::EmptyTranscript);
        }
        return Ok(text);
    }

    let message = error_message(body);
    match status {
        401 | 403 => Err(SttError::Authentication(message)),
        402 => Err(SttError::PaymentRequired(message)),
        429 => Err(SttError::RateLimited(message)),
        404 => Err(SttError::NotFound(message)),
        _ => Err(SttError::Provider { status, message }),
    }
}

fn error_message(body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
        if let Some(message) = value
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(|message| message.as_str())
        {
            return message.to_string();
        }
    }
    body.chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    #[test]
    fn successful_response_is_trimmed() {
        let text = interpret_response(200, r#"{"text":"  hello  "}"#).unwrap();
        assert_eq!(text, "hello");
    }

    #[test]
    fn empty_transcript_is_rejected() {
        assert!(matches!(
            interpret_response(200, r#"{"text":"   "}"#),
            Err(SttError::EmptyTranscript)
        ));
    }

    #[test]
    fn provider_errors_are_classified() {
        let body = r#"{"error":{"message":"invalid key"}}"#;
        assert!(matches!(
            interpret_response(401, body),
            Err(SttError::Authentication(message)) if message == "invalid key"
        ));
        assert!(matches!(
            interpret_response(402, body),
            Err(SttError::PaymentRequired(_))
        ));
        assert!(matches!(
            interpret_response(429, body),
            Err(SttError::RateLimited(_))
        ));
        assert!(matches!(
            interpret_response(503, body),
            Err(SttError::Provider { status: 503, .. })
        ));
        assert!(matches!(
            interpret_response(404, body),
            Err(SttError::NotFound(_))
        ));
    }

    #[test]
    fn provider_rejects_unrepresentable_timeouts() {
        for timeout_s in [0.0, f64::NAN, f64::INFINITY, 1e308, f64::MIN_POSITIVE] {
            assert!(matches!(
                OpenAiAudioJsonSttProvider::new(
                    "test-key".to_string(),
                    "http://127.0.0.1:1/v1",
                    "test-model",
                    "",
                    timeout_s,
                ),
                Err(SttError::Config(_))
            ));
            assert!(matches!(
                OpenAiAudioMultipartSttProvider::new(
                    "test-key".to_string(),
                    "http://127.0.0.1:1/v1",
                    "test-model",
                    "",
                    timeout_s,
                ),
                Err(SttError::Config(_))
            ));
        }
    }

    #[tokio::test]
    async fn request_timeout_is_classified() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            let stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break Some(stream),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        if std::time::Instant::now() >= deadline {
                            break None;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break None,
                }
            };
            std::thread::sleep(Duration::from_millis(400));
            drop(stream);
        });

        let provider = OpenAiAudioJsonSttProvider::new(
            "test-key".to_string(),
            &format!("http://127.0.0.1:{}/v1", address.port()),
            "test-model",
            "",
            0.1,
        )
        .unwrap();
        let result = provider.transcribe(&AudioClip::new(vec![0; 160])).await;
        assert!(matches!(result, Err(SttError::Timeout(_))));
        server.join().unwrap();
    }

    #[tokio::test]
    async fn request_is_sent_to_the_expected_endpoint() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();

            let mut headers = String::new();
            let mut content_length = 0_usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.trim().eq_ignore_ascii_case("content-length") {
                        content_length = value.trim().parse().unwrap();
                    }
                }
                headers.push_str(&line);
            }
            let mut body = vec![0_u8; content_length];
            reader.read_exact(&mut body).unwrap();

            let response = r#"{"text":"hello world"}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response.len(),
                response
            )
            .unwrap();
            stream.flush().unwrap();
            (request_line, headers, String::from_utf8(body).unwrap())
        });

        let provider = OpenAiAudioJsonSttProvider::new(
            "test-key".to_string(),
            &format!("http://127.0.0.1:{}/api/v1", address.port()),
            "test-model",
            "",
            5.0,
        )
        .unwrap();
        let text = provider
            .transcribe(&AudioClip::new(vec![0; 160]))
            .await
            .unwrap();
        assert_eq!(text, "hello world");

        let (request_line, headers, body) = server.join().unwrap();
        assert!(
            request_line.starts_with("POST /api/v1/audio/transcriptions HTTP/1.1"),
            "unexpected request line: {request_line}"
        );
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("authorization: bearer test-key"),
            "unexpected headers: {headers}"
        );
        assert!(body.contains(r#""model":"test-model""#));
        assert!(body.contains(r#""format":"wav""#));
    }

    #[tokio::test]
    async fn multipart_request_contains_file_model_language_and_json_response_format() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();

            let mut headers = String::new();
            let mut content_length = 0_usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.trim().eq_ignore_ascii_case("content-length") {
                        content_length = value.trim().parse().unwrap();
                    }
                }
                headers.push_str(&line);
            }
            let mut body = vec![0_u8; content_length];
            reader.read_exact(&mut body).unwrap();

            let response = r#"{"text":"multipart transcript"}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response.len(),
                response
            )
            .unwrap();
            stream.flush().unwrap();
            (request_line, headers, body)
        });

        let provider = OpenAiAudioMultipartSttProvider::new(
            "test-key".to_string(),
            &format!("http://127.0.0.1:{}/v1", address.port()),
            "test-model",
            "yue",
            5.0,
        )
        .unwrap();
        let text = provider
            .transcribe(&AudioClip::new(vec![0; 160]))
            .await
            .unwrap();
        assert_eq!(text, "multipart transcript");

        let (request_line, headers, body) = server.join().unwrap();
        let body_text = String::from_utf8_lossy(&body);
        let lower_headers = headers.to_ascii_lowercase();
        assert!(
            request_line.starts_with("POST /v1/audio/transcriptions HTTP/1.1"),
            "unexpected request line: {request_line}"
        );
        assert!(
            lower_headers.contains("authorization: bearer test-key"),
            "unexpected headers: {headers}"
        );
        assert!(
            lower_headers.contains("content-type: multipart/form-data; boundary="),
            "unexpected headers: {headers}"
        );
        assert!(body_text.contains("name=\"file\"; filename=\"audio.wav\""));
        assert!(body_text.contains("Content-Type: audio/wav"));
        assert!(body_text.contains("name=\"model\""));
        assert!(body_text.contains("test-model"));
        assert!(body_text.contains("name=\"language\""));
        assert!(body_text.contains("yue"));
        assert!(body_text.contains("name=\"response_format\""));
        assert!(body_text.contains("json"));
        assert!(body.windows(4).any(|window| window == b"RIFF"));
        assert!(body.windows(4).any(|window| window == b"WAVE"));
    }
}

pub mod api;
pub mod azure;
pub mod gemini;
pub mod google;
pub mod web;

use crate::core::{Translation, TranslationRequest, fallback_target, same_language};
use async_trait::async_trait;
use reqwest::{Client, Response};
use serde::Deserialize;

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("Network request failed. Check your connection and try again.")]
    Network(reqwest::Error),
    #[error("The service took too long to answer. Try again or choose a faster model.")]
    Timeout,
    #[error("HTTP {status}: {message}")]
    Http { status: u16, message: String },
    #[error("Unexpected response from the service.")]
    InvalidResponse,
    #[error("Please wait {0} more seconds.")]
    Cooldown(u64),
    #[error("API key missing. Save one in Settings.")]
    MissingKey,
    #[error("Secure credential store unavailable: {0}")]
    Keyring(String),
    #[error("Write is not available with this service.")]
    Unsupported,
    #[error("The service blocked this text.")]
    Blocked,
    #[error("The model stopped before the end of the text. Use a shorter text or another model.")]
    CutOff,
}

#[async_trait]
pub trait TranslationProvider: Send + Sync {
    async fn translate(&self, request: &TranslationRequest) -> Result<Translation, ProviderError>;
    async fn write(&self, request: &TranslationRequest) -> Result<Translation, ProviderError>;
    /// Translates several texts with the languages of `request`, in order.
    /// Providers that can bundle texts into one request override this.
    async fn translate_many(
        &self,
        request: &TranslationRequest,
        texts: &[String],
    ) -> Result<Vec<String>, ProviderError> {
        let mut out = Vec::with_capacity(texts.len());
        for text in texts {
            let single = TranslationRequest {
                text: text.clone(),
                ..request.clone()
            };
            out.push(self.translate(&single).await?.text);
        }
        Ok(out)
    }
}

/// Translates, but never into the language the text is already in: that goes to another
/// language instead (see `fallback_target`). Returns the request that was used in the end.
pub async fn translate_to_other_language(
    provider: &dyn TranslationProvider,
    mut request: TranslationRequest,
    ui_language: &str,
) -> Result<(TranslationRequest, Translation), ProviderError> {
    if same_language(&request.source, &request.target) {
        request.source = "AUTO".into();
    }
    let mut result = provider.translate(&request).await?;
    // Unchanged: the text may not be in the chosen source language but in the target language.
    if request.source != "AUTO" && result.text.trim() == request.text.trim() {
        let automatic = TranslationRequest {
            source: "AUTO".into(),
            ..request.clone()
        };
        if let Ok(detected) = provider.translate(&automatic).await
            && same_language(&detected.detected_source, &request.target)
        {
            (request, result) = (automatic, detected);
        }
    }
    if request.source == "AUTO"
        && let Some(target) = fallback_target(&result.detected_source, &request.target, ui_language)
    {
        request.target = target.clone();
        result = provider.translate(&request).await?;
        result.target = target;
    }
    Ok((request, result))
}

impl From<reqwest::Error> for ProviderError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Network(error)
        }
    }
}

/// The provider for a service. The web backend lives in the app state with its session.
pub enum Service<'a> {
    Web(&'a web::WebProvider),
    Other(Box<dyn TranslationProvider>),
}
impl Service<'_> {
    pub fn new<'a>(
        mode: crate::core::config::ProviderMode,
        web: &'a web::WebProvider,
        client: &Client,
        config: &crate::core::config::Config,
    ) -> Service<'a> {
        use crate::core::config::ProviderMode::*;
        let client = client.clone();
        match mode {
            Web => Service::Web(web),
            Api => Service::Other(Box::new(api::ApiProvider::new(client))),
            Google => Service::Other(Box::new(google::GoogleProvider { client })),
            Gemini => Service::Other(Box::new(gemini::GeminiProvider {
                client,
                model: config.gemini_model.clone(),
            })),
            Azure => Service::Other(Box::new(azure::AzureProvider {
                client,
                region: config.azure_region.clone(),
            })),
        }
    }
    pub fn get(&self) -> &dyn TranslationProvider {
        match self {
            Self::Web(web) => *web,
            Self::Other(provider) => provider.as_ref(),
        }
    }
}

/// Groups of piece indices that fit one request each.
fn batches(pieces: &[&str], max_texts: usize, max_bytes: usize) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < pieces.len() {
        let (mut end, mut size) = (start, 0);
        while end < pieces.len()
            && end - start < max_texts
            && (end == start || size + pieces[end].len() <= max_bytes)
        {
            size += pieces[end].len();
            end += 1;
        }
        out.push(start..end);
        start = end;
    }
    out
}

/// The translated pieces put back together, each followed by its original whitespace.
fn join(split: &[Vec<(&str, &str)>], translated: Vec<String>) -> Vec<String> {
    let mut translated = translated.into_iter();
    split
        .iter()
        .map(|parts| {
            parts
                .iter()
                .map(|(_, gap)| translated.next().unwrap_or_default() + gap)
                .collect()
        })
        .collect()
}

pub fn client(web: bool) -> Result<Client, ProviderError> {
    // reqwest is built without a TLS provider of its own; one provider for the whole app.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    Ok(Client::builder()
        .https_only(true)
        .cookie_store(web)
        .user_agent(concat!("OpenTranslate/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

/// The key saved under `name` in the credential store.
pub async fn read_key(name: &'static str) -> Result<String, ProviderError> {
    let key = tokio::task::spawn_blocking(move || {
        crate::core::config::key_entry(name)
            .map_err(|e| ProviderError::Keyring(e.to_string()))?
            .get_password()
            .map_err(|e| match e {
                keyring_core::Error::NoEntry => ProviderError::MissingKey,
                other => ProviderError::Keyring(other.to_string()),
            })
    })
    .await
    .map_err(|_| ProviderError::MissingKey)??;
    if key.trim().is_empty() {
        return Err(ProviderError::MissingKey);
    }
    Ok(key.trim().to_owned())
}

/// Sends the request, and once more after a short pause when the service is briefly
/// overloaded or failing (500, 502, 503, 504), as Google advises.
pub async fn send_retrying(request: reqwest::RequestBuilder) -> Result<Response, ProviderError> {
    send_retrying_after(request, std::time::Duration::from_secs(2)).await
}
async fn send_retrying_after(
    request: reqwest::RequestBuilder,
    pause: std::time::Duration,
) -> Result<Response, ProviderError> {
    let again = request.try_clone();
    let response = request.send().await?;
    let status = response.status().as_u16();
    match again {
        Some(again) if matches!(status, 500 | 502 | 503 | 504) => {
            if std::env::var_os("OPEN_TRANSLATE_DEBUG").is_some() {
                eprintln!("[open-translate] HTTP {status}: retrying once");
            }
            tokio::time::sleep(pause).await;
            Ok(again.send().await?)
        }
        _ => Ok(response),
    }
}

/// The body of a successful response, at most 1 MiB. A failed request becomes an error
/// with a fixed message for its status (`message` may name a better one), never with
/// text from the server.
pub async fn body(
    mut response: Response,
    message: impl Fn(u16, &[u8]) -> Option<&'static str>,
) -> Result<Vec<u8>, ProviderError> {
    let status = response.status().as_u16();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > 1_048_576 {
            return Err(ProviderError::InvalidResponse);
        }
        bytes.extend_from_slice(&chunk);
    }
    // Opt-in diagnosis from a terminal; responses never contain the key.
    if std::env::var_os("OPEN_TRANSLATE_DEBUG").is_some() {
        eprintln!(
            "[open-translate] HTTP {status}: {}",
            String::from_utf8_lossy(&bytes[..bytes.len().min(4_000)])
        );
    }
    if !(200..300).contains(&status) {
        return Err(ProviderError::Http {
            status,
            message: message(status, &bytes)
                .unwrap_or_else(|| status_message(status))
                .into(),
        });
    }
    Ok(bytes)
}

pub fn status_message(status: u16) -> &'static str {
    match status {
        400 => "Request rejected. Check the language and text.",
        401 | 403 => "Access denied. Check your API key or try again later.",
        413 => "Text too long.",
        429 => "Too many requests. Please try again later.",
        451 => "Service unavailable in this region.",
        456 => "Text processing quota exhausted.",
        500..=599 => "Service temporarily unavailable.",
        _ => "The service rejected the request.",
    }
}

#[derive(Deserialize)]
pub struct TranslateResponse {
    pub translations: Vec<TranslatedText>,
}
#[derive(Deserialize)]
pub struct WriteResponse {
    pub improvements: Vec<TranslatedText>,
}
#[derive(Deserialize)]
pub struct TranslatedText {
    pub text: String,
    pub detected_source_language: String,
}

pub async fn decode(response: Response) -> Result<Translation, ProviderError> {
    decode_result(response, false).await
}
pub async fn decode_write(response: Response) -> Result<Translation, ProviderError> {
    decode_result(response, true).await
}
async fn decode_result(response: Response, write: bool) -> Result<Translation, ProviderError> {
    let item = decode_items(response, write)
        .await?
        .into_iter()
        .next()
        .ok_or(ProviderError::InvalidResponse)?;
    Ok(Translation {
        text: item.text,
        detected_source: item.detected_source_language,
        target: String::new(),
    })
}
/// All translations of a request that sent several texts, in order.
pub async fn decode_many(
    response: Response,
    expected: usize,
) -> Result<Vec<String>, ProviderError> {
    let items = decode_items(response, false).await?;
    if items.len() != expected {
        return Err(ProviderError::InvalidResponse);
    }
    Ok(items.into_iter().map(|item| item.text).collect())
}
async fn decode_items(
    response: Response,
    write: bool,
) -> Result<Vec<TranslatedText>, ProviderError> {
    let bytes = body(response, |_, _| None).await?;
    let items = if write {
        serde_json::from_slice::<WriteResponse>(&bytes)
            .map_err(|_| ProviderError::InvalidResponse)?
            .improvements
    } else {
        serde_json::from_slice::<TranslateResponse>(&bytes)
            .map_err(|_| ProviderError::InvalidResponse)?
            .translations
    };
    Ok(items)
}

#[cfg(test)]
mod other_language_tests {
    use super::*;
    /// Knows "Hallo" (DE) and "Hello" (EN) and trusts a given source language, like DeepL.
    #[derive(Default)]
    struct TwoWords(std::sync::Mutex<Vec<String>>);
    #[async_trait]
    impl TranslationProvider for TwoWords {
        async fn translate(&self, r: &TranslationRequest) -> Result<Translation, ProviderError> {
            self.0
                .lock()
                .unwrap()
                .push(format!("{}-{}", r.source, r.target));
            let actual = if r.text == "Hallo" { "DE" } else { "EN" };
            let source = if r.source == "AUTO" {
                actual
            } else {
                r.source.as_str()
            };
            let text = match r.target.as_str() {
                _ if source != actual => r.text.as_str(),
                "DE" => "Hallo",
                "FR" => "Salut",
                _ => "Hello",
            };
            Ok(Translation {
                text: text.into(),
                detected_source: source.into(),
                target: String::new(),
            })
        }
        async fn write(&self, _: &TranslationRequest) -> Result<Translation, ProviderError> {
            Err(ProviderError::Unsupported)
        }
    }
    #[tokio::test]
    async fn no_text_is_translated_into_its_own_language() {
        for (text, source, target, expected, requests) in [
            ("Hallo", "AUTO", "EN", "Hello", "AUTO-EN"),
            ("Hallo", "AUTO", "FR", "Salut", "AUTO-FR"),
            ("Hallo", "AUTO", "DE", "Hello", "AUTO-DE AUTO-EN"),
            ("Hello", "AUTO", "EN", "Hallo", "AUTO-EN AUTO-DE"),
            // Saved by the swap button of older versions.
            ("Hallo", "DE", "DE", "Hello", "AUTO-DE AUTO-EN"),
            ("Hello", "DE", "DE", "Hallo", "AUTO-DE"),
            // The text is not in the chosen source language.
            ("Hello", "DE", "EN", "Hallo", "DE-EN AUTO-EN AUTO-DE"),
            ("Hallo", "DE", "EN", "Hello", "DE-EN"),
        ] {
            let provider = TwoWords::default();
            let request = TranslationRequest {
                text: text.into(),
                source: source.into(),
                target: target.into(),
                style: Default::default(),
            };
            let (used, result) = translate_to_other_language(&provider, request, "de")
                .await
                .unwrap();
            assert_eq!(result.text, expected, "{text} {source}-{target}");
            assert_eq!(provider.0.lock().unwrap().join(" "), requests);
            if !result.target.is_empty() {
                assert_eq!(result.target, used.target);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A local server answering each connection with the next status in `statuses`.
    pub(super) fn server(
        statuses: &'static [u16],
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = seen.clone();
        std::thread::spawn(move || {
            for (stream, status) in listener.incoming().zip(statuses) {
                let mut stream = stream.unwrap();
                let mut buf = [0; 4096];
                let _ = stream.read(&mut buf);
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                );
            }
        });
        (url, seen)
    }
    #[tokio::test]
    async fn a_slow_answer_is_a_timeout_not_a_network_failure() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        // Accepts and never answers.
        std::thread::spawn(move || {
            let _held: Vec<_> = listener.incoming().take(1).collect();
            std::thread::sleep(std::time::Duration::from_secs(2));
        });
        let error = reqwest::Client::new()
            .get(url)
            .timeout(std::time::Duration::from_millis(200))
            .send()
            .await
            .map_err(ProviderError::from)
            .unwrap_err();
        assert!(matches!(error, ProviderError::Timeout), "{error}");
    }
    #[tokio::test]
    async fn overloaded_services_are_asked_once_more() {
        let pause = std::time::Duration::from_millis(10);
        let send = |url: &str| {
            send_retrying_after(
                reqwest::Client::new()
                    .post(url)
                    .json(&serde_json::json!({"q": 1})),
                pause,
            )
        };
        let ordinal = std::sync::atomic::Ordering::SeqCst;
        let (url, seen) = server(&[503, 200]);
        assert_eq!(send(&url).await.unwrap().status(), 200);
        assert_eq!(seen.load(ordinal), 2);
        // Only once, and never for errors a retry cannot fix.
        let (url, seen) = server(&[503, 503, 200]);
        assert_eq!(send(&url).await.unwrap().status(), 503);
        assert_eq!(seen.load(ordinal), 2);
        let (url, seen) = server(&[429, 200]);
        assert_eq!(send(&url).await.unwrap().status(), 429);
        assert_eq!(seen.load(ordinal), 1);
    }
    use std::io::{Read, Write};

    async fn response(status: u16, body: String) -> Response {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let _ = socket.read(&mut request);
            write!(
                socket,
                "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        Client::new()
            .get(format!("http://{addr}"))
            .send()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn parses_unicode_and_rejects_empty_or_malformed_responses() {
        let r = response(
            200,
            r#"{"translations":[{"text":"Hallo 🌍","detected_source_language":"en"}]}"#.into(),
        )
        .await;
        assert_eq!(decode(r).await.unwrap().text, "Hallo 🌍");
        for body in [
            "<html>challenge</html>",
            r#"{"translations":[]}"#,
            r#"{"translations":[{"text":"missing language"}]}"#,
        ] {
            assert!(matches!(
                decode(response(200, body.into()).await).await,
                Err(ProviderError::InvalidResponse)
            ));
        }
    }

    #[tokio::test]
    async fn write_decodes_improvements_and_rejects_translation_envelope() {
        let r = response(200, r#"{"improvements":[{"text":"Das ist eine gute Idee.","detected_source_language":"de"}]}"#.into()).await;
        assert_eq!(
            decode_write(r).await.unwrap().text,
            "Das ist eine gute Idee."
        );
        for body in [
            r#"{"improvements":[]}"#,
            r#"{"translations":[{"text":"Wrong mode","detected_source_language":"de"}]}"#,
        ] {
            assert!(matches!(
                decode_write(response(200, body.into()).await).await,
                Err(ProviderError::InvalidResponse)
            ));
        }
    }

    #[tokio::test]
    async fn limits_responses_and_does_not_expose_server_secrets() {
        assert!(matches!(
            decode(response(200, "x".repeat(1_048_577)).await).await,
            Err(ProviderError::InvalidResponse)
        ));
        for status in [403, 429, 451, 456, 503] {
            let err = decode(response(status, "secret-server-token".into()).await)
                .await
                .unwrap_err();
            assert!(matches!(err, ProviderError::Http { status: s, .. } if s == status));
            assert!(!err.to_string().contains("secret-server-token"));
        }
    }
}

//! Azure Translator, text translation API 2026-06-06, with a resource key.
use super::{ProviderError, TranslationProvider, batches, body, join, read_key, send_retrying};
use super::{google::deepl_code, web::chunks};
use crate::core::{Translation, TranslationRequest, config::ProviderMode};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

const PIECE: usize = 5_000;
/// A request takes up to 1,000 texts and 50,000 characters. Smaller ones fit the free
/// tier's share of about 33,300 characters a minute.
const MAX_TEXTS: usize = 1_000;
const MAX_BYTES: usize = 25_000;

pub struct AzureProvider {
    pub client: reqwest::Client,
    /// The region of the resource, empty for a global one (`Config::validate`).
    pub region: String,
}

/// Azure's code for a DeepL language code.
fn azure_code(code: &str) -> String {
    match code {
        "EN-GB" | "EN-US" => "en".into(),
        "PT-BR" => "pt".into(),
        "ZH" => "zh-Hans".into(),
        other => other.to_ascii_lowercase(),
    }
}

/// The endpoint: for a European resource the one that processes texts only in France
/// Central or West Europe. The global one takes the closest datacenter. Swiss resources
/// are not served by the European endpoint.
fn url(region: &str) -> &'static str {
    const EUROPE: [&str; 13] = [
        "westeurope",
        "northeurope",
        "francecentral",
        "francesouth",
        "germanywestcentral",
        "germanynorth",
        "swedencentral",
        "norwayeast",
        "italynorth",
        "polandcentral",
        "spaincentral",
        "uksouth",
        "ukwest",
    ];
    if EUROPE.contains(&region) {
        "https://api-eur.cognitive.microsofttranslator.com/translate?api-version=2026-06-06"
    } else {
        "https://api.cognitive.microsofttranslator.com/translate?api-version=2026-06-06"
    }
}

fn payload(request: &TranslationRequest, texts: &[&str]) -> Value {
    let inputs: Vec<Value> = texts
        .iter()
        .map(|text| {
            let mut input = json!({
                "text": text,
                "targets": [{"language": azure_code(&request.target)}],
            });
            if request.source != "AUTO" {
                input["language"] = json!(azure_code(&request.source));
            }
            input
        })
        .collect();
    json!({ "inputs": inputs })
}

fn azure_error(status: u16, body: &[u8]) -> Option<&'static str> {
    if String::from_utf8_lossy(body).contains("403001") {
        Some("Quota exhausted. Please try again later.")
    } else if status == 401 {
        Some("Access denied. Check the Azure key and region in Settings.")
    } else {
        None
    }
}

#[derive(Deserialize)]
struct Envelope {
    value: Vec<Item>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    detected_language: Option<Detected>,
    translations: Vec<Translated>,
}
#[derive(Deserialize)]
struct Detected {
    language: String,
}
#[derive(Deserialize)]
struct Translated {
    text: String,
}

/// The translations of a response in order, with the language detected in the first text.
fn decode(bytes: &[u8], expected: usize) -> Result<(Vec<String>, String), ProviderError> {
    let items = serde_json::from_slice::<Envelope>(bytes)
        .map_err(|_| ProviderError::InvalidResponse)?
        .value;
    if items.len() != expected {
        return Err(ProviderError::InvalidResponse);
    }
    let detected = items
        .first()
        .and_then(|item| item.detected_language.as_ref())
        .map(|d| deepl_code(&d.language))
        .unwrap_or_default();
    let texts = items
        .into_iter()
        .map(|item| item.translations.into_iter().next().map(|t| t.text))
        .collect::<Option<_>>()
        .ok_or(ProviderError::InvalidResponse)?;
    Ok((texts, detected))
}

/// Sends the request; while the service reports its rate limit (429), waits `pause` and
/// asks again, at most `waits` times.
async fn send_waiting(
    request: reqwest::RequestBuilder,
    waits: usize,
    pause: std::time::Duration,
) -> Result<reqwest::Response, ProviderError> {
    for _ in 0..waits {
        let Some(again) = request.try_clone() else {
            break;
        };
        let response = send_retrying(again).await?;
        if response.status().as_u16() != 429 {
            return Ok(response);
        }
        tokio::time::sleep(pause).await;
    }
    send_retrying(request).await
}

impl AzureProvider {
    /// Translates `texts` in order and returns the language detected in the first one.
    async fn run(
        &self,
        request: &TranslationRequest,
        texts: &[String],
        waits: usize,
    ) -> Result<(Vec<String>, String), ProviderError> {
        let key = read_key(ProviderMode::Azure.key_name().unwrap_or_default()).await?;
        let split: Vec<Vec<(&str, &str)>> = texts.iter().map(|t| chunks(t, PIECE)).collect();
        let pieces: Vec<&str> = split.iter().flatten().map(|(piece, _)| *piece).collect();
        let mut translated = Vec::with_capacity(pieces.len());
        let mut detected = String::new();
        for range in batches(&pieces, MAX_TEXTS, MAX_BYTES) {
            let mut post = self
                .client
                .post(url(&self.region))
                .header("Ocp-Apim-Subscription-Key", &key)
                .json(&payload(request, &pieces[range.clone()]));
            if !self.region.is_empty() {
                post = post.header("Ocp-Apim-Subscription-Region", &self.region);
            }
            let response = send_waiting(post, waits, std::time::Duration::from_secs(20)).await?;
            let bytes = body(response, azure_error).await?;
            let (texts, language) = decode(&bytes, range.len())?;
            if detected.is_empty() {
                detected = language;
            }
            translated.extend(texts);
        }
        Ok((join(&split, translated), detected))
    }
}

#[async_trait]
impl TranslationProvider for AzureProvider {
    async fn translate(&self, request: &TranslationRequest) -> Result<Translation, ProviderError> {
        let (mut texts, detected_source) = self
            .run(request, std::slice::from_ref(&request.text), 0)
            .await?;
        Ok(Translation {
            text: texts.pop().ok_or(ProviderError::InvalidResponse)?,
            detected_source,
            target: String::new(),
        })
    }
    async fn write(&self, _: &TranslationRequest) -> Result<Translation, ProviderError> {
        Err(ProviderError::Unsupported)
    }
    /// Documents wait up to two minutes for the free tier's rate limit instead of failing.
    async fn translate_many(
        &self,
        request: &TranslationRequest,
        texts: &[String],
    ) -> Result<Vec<String>, ProviderError> {
        Ok(self.run(request, texts, 6).await?.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::WritingStyle;
    fn request(source: &str, target: &str) -> TranslationRequest {
        TranslationRequest {
            text: String::new(),
            source: source.into(),
            target: target.into(),
            style: WritingStyle::Default,
        }
    }
    #[test]
    fn requests_name_the_languages_and_leave_out_automatic_detection() {
        assert_eq!(
            payload(&request("AUTO", "ZH"), &["a", "b"]),
            json!({"inputs": [
                {"text": "a", "targets": [{"language": "zh-Hans"}]},
                {"text": "b", "targets": [{"language": "zh-Hans"}]},
            ]})
        );
        assert_eq!(
            payload(&request("PT-PT", "EN-GB"), &["a"]),
            json!({"inputs": [{"text": "a", "language": "pt-pt", "targets": [{"language": "en"}]}]})
        );
        assert_eq!(
            (azure_code("NB"), azure_code("PT-BR")),
            ("nb".into(), "pt".into())
        );
    }
    #[test]
    fn european_resources_use_the_european_endpoint() {
        assert!(url("westeurope").starts_with("https://api-eur."));
        for region in ["", "eastus", "switzerlandnorth"] {
            assert!(url(region).starts_with("https://api.cognitive."));
        }
    }
    #[test]
    fn responses_keep_order_and_report_the_detected_language() {
        let body = br#"{"value":[{"detectedLanguage":{"language":"zh-Hans","score":1},"translations":[{"text":"eins","language":"de","sourceCharacters":3}]},{"translations":[{"text":"zwei"}]}]}"#;
        let (texts, detected) = decode(body, 2).unwrap();
        assert_eq!(texts, ["eins", "zwei"]);
        assert_eq!(detected, "ZH");
        assert!(decode(body, 3).is_err());
        assert!(decode(br#"{"value":[{"translations":[]}]}"#, 1).is_err());
        assert!(decode(b"[]", 0).is_err());
    }
    #[test]
    fn errors_name_quota_and_credentials() {
        let quota = br#"{"error":{"code":403001,"message":"secret"}}"#;
        assert_eq!(
            azure_error(403, quota),
            Some("Quota exhausted. Please try again later.")
        );
        assert!(azure_error(401, b"").unwrap().contains("region"));
        assert_eq!(azure_error(429, b""), None);
    }
    #[tokio::test]
    async fn documents_wait_for_the_rate_limit() {
        let pause = std::time::Duration::from_millis(10);
        let (url, seen) = super::super::tests::server(&[429, 429, 200]);
        let post = || reqwest::Client::new().post(&url).body("{}");
        assert_eq!(send_waiting(post(), 6, pause).await.unwrap().status(), 200);
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 3);
        let (url, _) = super::super::tests::server(&[429, 429]);
        let post = reqwest::Client::new().post(&url).body("{}");
        assert_eq!(send_waiting(post, 1, pause).await.unwrap().status(), 429);
    }
}

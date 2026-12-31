/// Adapter capabilities that are shared by the CLI and the engine runtime.
///
/// An adapter is the request protocol/platform integration. A profile's
/// provider is a user-facing name for the serving platform, and its model
/// identifies the speech-to-text model. Request/response handling and
/// adapter-specific language translation live with the corresponding STT
/// adapter. This module holds only the facts needed before a request is made.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanguageSupport {
    /// The adapter can auto-detect and optionally accepts a language hint.
    AutoOrHint,
    /// The adapter/model is single-language and requires this code.
    Fixed(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdapterInfo {
    pub id: &'static str,
    pub label: &'static str,
    /// Suggested provider label for a new profile. A protocol adapter may have
    /// no provider-specific suggestion.
    pub default_provider: Option<&'static str>,
    pub default_base_url: Option<&'static str>,
    pub default_model: Option<&'static str>,
    pub default_credential: Option<&'static str>,
    pub language_support: LanguageSupport,
    pub requires_credential: bool,
}

pub const OPENAI_AUDIO_JSON_ID: &str = "openai_audio_json";
pub const OPENAI_AUDIO_MULTIPART_ID: &str = "openai_audio_multipart";

/// Legacy provider/adapter IDs for the JSON adapter. They remain accepted as
/// aliases so existing profile files continue to work.
pub const LEGACY_OPENROUTER_ID: &str = "openrouter";
pub const LEGACY_QWEN3_FLASH_ID: &str = "qwen3_flash";

pub const ADAPTERS: &[AdapterInfo] = &[
    AdapterInfo {
        id: OPENAI_AUDIO_JSON_ID,
        label: "OpenAI-style audio (JSON)",
        default_provider: Some("OpenRouter"),
        default_base_url: Some("https://openrouter.ai/api/v1"),
        default_model: Some("qwen/qwen3-asr-1.7b"),
        // Keep the historical initial credential ID so existing OpenRouter
        // tokens remain usable. Credential IDs are independent of adapters.
        default_credential: Some("qwen3_flash"),
        language_support: LanguageSupport::AutoOrHint,
        requires_credential: true,
    },
    AdapterInfo {
        id: OPENAI_AUDIO_MULTIPART_ID,
        label: "OpenAI-compatible transcription (multipart)",
        // This is a protocol adapter, not a provider preset. The user supplies
        // the provider label, endpoint, model, and token.
        default_provider: None,
        default_base_url: None,
        default_model: None,
        default_credential: None,
        language_support: LanguageSupport::AutoOrHint,
        requires_credential: true,
    },
];

/// Return the canonical adapter ID for a legacy alias.
pub fn canonical_id(id: &str) -> &str {
    match id {
        LEGACY_OPENROUTER_ID | LEGACY_QWEN3_FLASH_ID => OPENAI_AUDIO_JSON_ID,
        _ => id,
    }
}

pub fn find_adapter(id: &str) -> Option<&'static AdapterInfo> {
    let id = canonical_id(id);
    ADAPTERS.iter().find(|adapter| adapter.id == id)
}

pub fn default_adapter() -> &'static AdapterInfo {
    &ADAPTERS[0]
}

/// Canonicalize a requested recognition language.
///
/// An empty value and the literal `auto` both mean automatic detection /
/// adapter default. Non-auto codes are stored lower-case; adapters are
/// responsible for translating canonical codes into API-specific values.
pub fn normalize_language(language: &str) -> String {
    let language = language.trim();
    if language.is_empty() || language.eq_ignore_ascii_case("auto") {
        String::new()
    } else {
        language.to_ascii_lowercase()
    }
}

pub fn validate_language(adapter: &AdapterInfo, language: &str) -> Result<(), String> {
    let language = normalize_language(language);
    match adapter.language_support {
        LanguageSupport::AutoOrHint => {
            if language.is_empty() {
                return Ok(());
            }
            if !is_plausible_language_code(&language) {
                return Err(format!(
                    "language {language:?} is not a valid language code for adapter {:?}; \
                     use auto or a code such as \"yue\"",
                    adapter.id
                ));
            }
            Ok(())
        }
        LanguageSupport::Fixed(required) => {
            if language == required {
                Ok(())
            } else {
                Err(format!(
                    "adapter {:?} requires language {required:?}, not {language:?}",
                    adapter.id
                ))
            }
        }
    }
}

fn is_plausible_language_code(language: &str) -> bool {
    let bytes = language.as_bytes();
    (2..=16).contains(&bytes.len())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_descriptor_has_expected_defaults() {
        let adapter = find_adapter(OPENAI_AUDIO_JSON_ID).expect("json adapter registered");
        assert_eq!(adapter.id, "openai_audio_json");
        assert_eq!(adapter.label, "OpenAI-style audio (JSON)");
        assert_eq!(adapter.default_provider, Some("OpenRouter"));
        assert_eq!(
            adapter.default_base_url,
            Some("https://openrouter.ai/api/v1")
        );
        assert_eq!(adapter.default_model, Some("qwen/qwen3-asr-1.7b"));
        assert_eq!(adapter.default_credential, Some("qwen3_flash"));
        assert_eq!(adapter.language_support, LanguageSupport::AutoOrHint);
        assert!(adapter.requires_credential);
        assert!(find_adapter("not-an-adapter").is_none());
    }

    #[test]
    fn legacy_adapter_ids_are_aliases_for_the_json_adapter() {
        for alias in [LEGACY_OPENROUTER_ID, LEGACY_QWEN3_FLASH_ID] {
            let adapter = find_adapter(alias).expect("legacy alias resolves");
            assert_eq!(adapter.id, OPENAI_AUDIO_JSON_ID);
            assert_eq!(canonical_id(alias), OPENAI_AUDIO_JSON_ID);
        }
        assert_eq!(canonical_id(OPENAI_AUDIO_JSON_ID), OPENAI_AUDIO_JSON_ID);
        assert_eq!(canonical_id("another-provider"), "another-provider");
    }

    #[test]
    fn multipart_descriptor_has_no_provider_preset() {
        let adapter =
            find_adapter(OPENAI_AUDIO_MULTIPART_ID).expect("multipart adapter registered");
        assert_eq!(adapter.id, "openai_audio_multipart");
        assert_eq!(adapter.label, "OpenAI-compatible transcription (multipart)");
        assert_eq!(adapter.default_provider, None);
        assert_eq!(adapter.default_base_url, None);
        assert_eq!(adapter.default_model, None);
        assert_eq!(adapter.default_credential, None);
        assert_eq!(adapter.language_support, LanguageSupport::AutoOrHint);
        assert!(adapter.requires_credential);
    }

    #[test]
    fn json_adapter_accepts_auto_and_language_hints() {
        let adapter = find_adapter(OPENAI_AUDIO_JSON_ID).unwrap();
        assert!(validate_language(adapter, "").is_ok());
        assert!(validate_language(adapter, "auto").is_ok());
        assert!(validate_language(adapter, "yue").is_ok());
        assert!(validate_language(adapter, "zh-HK").is_ok());
        assert!(validate_language(adapter, "not a language").is_err());
    }

    #[test]
    fn fixed_language_adapter_rejects_auto_and_other_codes() {
        let adapter = AdapterInfo {
            id: "single-language-test",
            label: "Test provider",
            default_provider: Some("Test provider"),
            default_base_url: Some("http://localhost"),
            default_model: Some("test"),
            default_credential: Some("test"),
            language_support: LanguageSupport::Fixed("ja"),
            requires_credential: false,
        };
        assert!(validate_language(&adapter, "ja").is_ok());
        assert!(validate_language(&adapter, "en").is_err());
        assert!(validate_language(&adapter, "auto").is_err());
    }

    #[test]
    fn normalize_language_handles_auto_and_case() {
        assert_eq!(normalize_language(""), "");
        assert_eq!(normalize_language("  AUTO "), "");
        assert_eq!(normalize_language("Yue"), "yue");
    }
}

# OpenRouter STT models for Zhyn Voice

- **Applies to:** 0.9.2
- **Research date:** 2026-12-30
- **Scope:** OpenRouter's dedicated Speech-to-Text endpoint
  (`POST /api/v1/audio/transcriptions`). Text-to-speech models and general
  audio-chat models use different endpoints and are not covered here.

OpenRouter's dedicated endpoint is a unified API: one OpenRouter key and one
request shape can select many transcription models. At the research date its
public STT catalog listed 40 models served through 20 provider integrations.
The existing Qwen3 ASR 1.7B profile and Microsoft MAI-Transcribe 2.5 have been
confirmed working with this IME. The other models below are candidates chosen
from OpenRouter's catalog and provider documentation; test them before relying
on them. This research snapshot was originally built from published
documentation, not live API trials.

## Bottom line

- The lowest-risk extra test is `qwen/qwen3-asr-0.6b`: the same Qwen3 ASR
  family, the same 30 languages (including Japanese) and 22 Chinese dialects
  (including Cantonese), at about 38% of the current per-second price.
- For a different vendor, start with Microsoft MAI-Transcribe 2.5 (65
  languages including Cantonese, automatic language detection and code
  switching), OpenAI GPT Transcribe (newer OpenAI transcription model), and
  ElevenLabs Scribe v3 (90+ languages including Cantonese).
- Whisper Large V3 Turbo is the broad open-weight baseline and is very cheap,
  but pin `language=yue` for Cantonese. Its Cantonese output is less reliable
  when it is allowed to treat the speech as generic Chinese.
- Do not assume every upstream service handles language hints the same way. Deepgram
  needs its multilingual mode for automatic detection, Google Chirp 3 uses
  BCP-47 locales, and some models ignore or reject a hint. The current app
  sends one language string and does not provide per-provider language
  translation.
- All of these models are OpenRouter models. A profile's **provider** is only a
  user-chosen display name for the serving platform; it defaults to
  `OpenRouter`. The request adapter is a separate field; the OpenRouter-style
  JSON adapter is `openai_audio_json` and is the default. To try another model now, keep
  the adapter and change the profile's **Model** field; see the next section.
  Existing profiles from before 0.6.0 had no adapter field and are migrated to
  provider name `OpenRouter` and adapter `openai_audio_json`. The old adapter ID
  `openrouter` remains accepted as an alias. The default credential ID remains
  `qwen3_flash`.

## How the current app calls OpenRouter

The default `openai_audio_json` request adapter posts to
`<base_url>/audio/transcriptions` with:

- a JSON body containing `model`, `input_audio` (`data` as base64 and
  `format: "wav"`), and an optional `language`;
- a 16 kHz mono WAV recording up to the configured capture limit (default 120
  seconds, maximum 600 seconds);
- a default request timeout of 30 seconds.

It reads the default JSON response's `text` field. It does not send `prompt`,
`temperature`, `response_format`, `keyterms`, `diarize`, or provider-specific
`provider.options`.

OpenRouter's STT endpoint accepts that JSON shape for the STT catalog and
supports WAV. The default 120-second recording is well below the 25 MB
multipart/base64 limit for ordinary providers. OpenRouter documents a
60-second upstream processing timeout, so a slower model or a long recording
may need a larger profile `timeout_s`. A few models may need provider-specific
language values or options; those are called out below.

The app implements this JSON adapter and the generic
`openai_audio_multipart` adapter for other OpenAI-compatible multipart
services; see
[`OPENAI-COMPATIBLE-STT.md`](OPENAI-COMPATIBLE-STT.md). Changing a profile's
model does not change its provider name or adapter. Model-specific behavior (such as dialect
normalization or transliteration) still varies by model; see the notes in
this guide.

A provider name is a label, not a routing choice. For example, labeling a
profile `Microsoft` while keeping the OpenRouter base URL and adapter still
sends requests through OpenRouter. Direct Official Qwen or Microsoft API
support would require adding a request adapter for that API.

## Trying another model today

OpenRouter models can share one API token. Add as many named tokens as needed
in the **API Tokens** section; your existing OpenRouter credential ID, for
example `qwen3_flash`, remains available.

In the Preferences window:

1. Open **Add** under Profiles.
2. Leave the request adapter at **OpenAI-style audio (JSON)**.
3. Leave the provider name as **OpenRouter**, or enter your own descriptive
   name for the serving platform.
4. Leave the base URL at `https://openrouter.ai/api/v1`.
5. Replace the **Model ID** value with the model ID from the tables below.
6. Set the **Language** value to `auto` or one of the hints below.
7. Choose an existing API token, for example `qwen3_flash`, or add a new token
   in the **API Tokens** section first.
8. Save, select **Use**, and use **Restart IBus** (or run `ibus restart`).

The provider name is stored with the profile as a label. The model ID saved in
the profile is what is sent through the OpenRouter-style JSON adapter.

From the CLI, using the credential ID shown by `zhyn-voice-ime profile list`:

```bash
zhyn-voice-ime profile add qwen-fast \
  --provider OpenRouter \
  --model qwen/qwen3-asr-0.6b \
  --language yue \
  --credential qwen3_flash

zhyn-voice-ime profile add whisper-turbo \
  --provider OpenRouter \
  --model openai/whisper-large-v3-turbo \
  --language yue \
  --credential qwen3_flash

zhyn-voice-ime profile add mai-25 \
  --provider OpenRouter \
  --model microsoft/mai-transcribe-2.5 \
  --language auto \
  --credential qwen3_flash

zhyn-voice-ime profile use qwen-fast
ibus restart
```

Before activating a profile, you can verify it with
`zhyn-voice-ime profile test qwen-fast`. The test sends the built-in test
utterance and may incur a provider request; it does not commit text.

Replace `qwen3_flash` in the credential option with your own OpenRouter
credential ID if it differs. Only one profile can be active at a time, and
switching the active profile requires an IBus restart.

For a useful comparison, speak the same short set of phrases for each model.
For Cantonese, check whether the output uses colloquial written Cantonese
(for example 嘅, 咗, 唔) or Standard Written Chinese, and also try a mixed
Cantonese/English sentence. Watch for rejected language hints, total wait
time, and whether the preedit cue appears while waiting.

## Shortlist

Rates were taken from OpenRouter's per-model pages on 2026-12-30. For models
with several provider endpoints, "from" is the cheapest published endpoint;
OpenRouter may route a request to a different endpoint. Final charges are in
the response's `usage.cost`. Re-check the live model page before choosing
based on price.

The current default, Qwen3 ASR 1.7B, costs about **$0.000008/second**
(roughly $0.00048/minute) and supports 30 languages (including Japanese) plus
22 Chinese dialects (including Cantonese). It remains the baseline.

| Model | Cantonese hint | Coverage | Published rate | Why try it |
| --- | --- | --- | --- | --- |
| [`qwen/qwen3-asr-0.6b`](https://openrouter.ai/qwen/qwen3-asr-0.6b) | `yue` (or auto) | 30 languages + 22 Chinese dialects; Qwen lists Cantonese (Hong Kong and Guangdong accents) and Japanese | $0.000003/s | Cheapest/fastest model in the same family as the verified default; the easiest extra profile to test. |
| [`openai/whisper-large-v3-turbo`](https://openrouter.ai/openai/whisper-large-v3-turbo) | `yue` | 99+ languages; Whisper has a dedicated `yue` token; Japanese | from $0.000003/s | Broad, well-known open-weight baseline. Use `yue` for Cantonese; the IME cannot send a prompt. |
| [`microsoft/mai-transcribe-2.5`](https://openrouter.ai/microsoft/mai-transcribe-2.5) | `auto` (or `yue`) | 65 languages including Cantonese and Japanese; automatic language identification and code switching | $0.10/hour | Very cheap multilingual model with strong code-switching support; a strong cross-vendor test. |
| [`openai/gpt-transcribe`](https://openrouter.ai/openai/gpt-transcribe) | `yue` (or `zh-hk`) | OpenAI documents `yue`, `zh-hk`, and other language-code formats; multilingual | $0.000075/s | Newer high-accuracy OpenAI transcription model. The IME cannot pass its context or keyword controls. |
| [`elevenlabs/scribe-v3`](https://openrouter.ai/elevenlabs/scribe-v3) | `yue` | 90+ languages including Cantonese and Japanese | from $0.000056/s | High-quality batch-oriented model; useful for comparing a premium vendor against Qwen/Whisper. |
| [`mistralai/voxtral-mini-transcribe-3-1`](https://openrouter.ai/mistralai/voxtral-mini-transcribe-3-1) | `yue` | 54 languages including Cantonese (added in 3.1) and Japanese | $0.0000583/s | Very new low-cost multilingual model with diarization (the IME does not request diarization). |
| [`assemblyai/universal-3-6-pro`](https://openrouter.ai/assemblyai/universal-3-6-pro) | `yue` | 34 sync-API language codes including Cantonese and Japanese | from $0.000083/s | Conversational-accuracy-focused model; the provider can accept multiple language codes, but the IME sends only one string. |
| [`deepgram/nova-3`](https://openrouter.ai/deepgram/nova-3) | `multi` | 55 languages in multilingual mode, including Cantonese (provider code `zh-HK`) and Japanese; defaults to English unless configured | from $0.000072/s | Fast provider; Cantonese requires the multilingual mode or a provider-native language code. The app lowercases codes and does not map `zh-HK`. |
| [`google/chirp-3`](https://openrouter.ai/google/chirp-3) | auto | 24 generally available + 77+ preview languages; Cantonese is a preview locale (`yue-Hant-HK`) | $0.000267/s | Google accuracy; more expensive. Its BCP-47 Cantonese locale is not in the app's ISO-639-1 examples, so start with auto. |

The provider name defaults to **OpenRouter** for every row; the model ID in the
profile is the field that selects the STT model. The provider name can be
edited independently as a label.

MAI-Transcribe 2.5 was confirmed working with the installed IME.

For comparison, the current Qwen3 ASR 1.7B at $0.000008/s is still cheaper
than almost all non-open-model options. Price is unlikely to be the deciding
factor for short dictation; language accuracy and latency matter more.

## Language hints and dialect behavior

OpenRouter's documented request field is a single optional `language` string.
The app stores language codes lower-case and passes the stored value through;
it does not validate them against a model's supported languages. A failed
hint can surface as a provider 400 error, or the provider may ignore it and
mis-recognize the speech.

Cantonese is a particular problem for a single generic language field: the
common code `yue` is ISO-639-3 rather than ISO-639-1, and provider-native codes
include `zh-HK` (Deepgram) and `yue-Hant-HK` (Google Chirp 3). Several supported
models accept `yue` through OpenRouter despite the documentation's ISO-639-1
examples; other models may require their native code.

- **Qwen3 ASR (0.6B and 1.7B):** use `yue` for Cantonese or `auto`. The Qwen3
  model card explicitly lists Cantonese, including Hong Kong and Guangdong
  accents, among its 22 Chinese dialects, alongside Japanese.
- **Whisper Large V3 / Turbo:** use `yue` for Cantonese. Whisper's tokenizer
  includes a `yue` language token. Without pinning it, Cantonese can be
  absorbed into generic Chinese handling and may come out as Standard Written
  Chinese. A prompt could help but the current IME does not send one.
- **OpenAI GPT Transcribe:** use `yue` (or `zh-hk`). OpenAI documents ISO-639-3
  codes such as `yue` and `cmn`, plus region-qualified Chinese codes such as
  `zh-hk`, for language hints. OpenRouter exposes this through its single
  `language` field.
- **OpenAI GPT-4o Transcribe / GPT-4o Mini Transcribe:** `yue` is reported to
  work, but OpenAI's published language support does not clearly distinguish
  Cantonese from Chinese. Treat these as "test and compare" rather than a
  guaranteed Cantonese path.
- **Microsoft MAI-Transcribe 2.5:** `auto` is the default and supports
  multilingual recordings and code switching; `yue` selects Cantonese.
- **ElevenLabs Scribe v3:** use `yue`; Cantonese and Japanese are both listed.
- **Mistral Voxtral 3.1:** use `yue`; Cantonese was added in 3.1 and Japanese
  is in the 54-language set.
- **AssemblyAI Universal-3.6 Pro:** use `yue`. The provider's sync API can
  accept several language codes, but the IME sends a single language string.
- **Deepgram Nova-3:** its own API defaults to English and uses `multi` for
  its 55-language automatic mode; provider-native Cantonese is `zh-HK`. The
  current app lower-cases codes, so `zh-HK` would be sent as `zh-hk`. Start
  with `multi` and check the result.
- **Google Chirp 3:** Cantonese is a preview locale (`yue-Hant-HK`, BCP-47).
  The app lower-cases input and does not translate a generic `yue` request
  into that locale, so use `auto` first.
- **Qwen-Audio-3.1-ASR Flash:** it recognizes Chinese dialects, but its
  provider API has a `keepDialect` option. The provider's default can
  normalize dialect speech toward Mandarin; the IME does not send
  provider-specific options. Use Qwen3 ASR when colloquial Cantonese output
  matters until per-provider options are supported.
- **Cohere Transcribe 2 / Nano:** the documented 14 languages include
  Mandarin but not Cantonese, so these are not good Cantonese candidates.

If auto-detection produces the wrong language, try the provider's explicit
code. If the provider still rejects or ignores the hint, that is a signal
that the IME needs a provider-specific language adapter rather than more
profile guessing.

## Other notable options

- **OpenAI GPT-4o Transcribe / GPT-4o Mini Transcribe** (`$2.50/M` input and
  `$10/M` output tokens; `$1.25/M` input and `$5/M` output tokens). These are
  token-billed and can be compared with GPT Transcribe, but Cantonese support
  is not as explicitly documented.
- **OpenAI Whisper Large V3** is also available (from $0.000008/s) if Turbo is
  not accurate enough.
- **Qwen-Audio-3.1-ASR Flash** (token-billed; $0.15/M input and $0.47/M output)
  is a newer Alibaba model with dialect recognition, subject to the
  `keepDialect` caveat above. Its `-filetrans` variant is an asynchronous
  long-recording job and is not a good fit for short IME dictation.
- **Google Gemini 3.5 Transcribe** ($2/M input and $12/M output tokens) and
  **Microsoft Azure LLM Speech** ($0.36/hour, 100+ languages) are other
  provider options in the catalog. Their language support was not assessed
  for this IME.
- **StepFun StepAudio 3 ASR Max** (from $0.000167/s) supports Chinese dialects
  as well as English, Japanese, Korean, French, and Spanish according to its
  vendor documentation; its language-hint behavior through OpenRouter needs
  verification.
- **Fish Audio Transcribe 2 Pro** has a free variant
  (`fish-audio/transcribe-2-pro:free`) in the broader Models API. It was not
  in the public STT catalog snapshot used for this guide. Treat it as an
  experimental, rate-limited option and check OpenRouter's data-handling
  terms before using it with real speech.

## Catalog discovery

The currently published public STT catalog and per-model parameters are
available at:

- <https://openrouter.ai/api/v1/audio/transcriptions/models>
- <https://openrouter.ai/models?output_modalities=transcription>

For a quick text listing of model IDs and providers:

```bash
curl -fsS https://openrouter.ai/api/v1/audio/transcriptions/models \
  | jq -r '.data[] | [.id, (.endpoints | map(.provider_name) | unique | join(", "))] | @tsv'
```

The dedicated catalog omits private models and BYOK-only endpoints. Some
free or batch variants (for example `fish-audio/transcribe-2-pro:free` and the
Mistral `:batch` variants) appear in the broader Models API but are not in the
public STT catalog.

## Sources

- [OpenRouter Speech-to-Text API](https://openrouter.ai/docs/guides/overview/multimodal/stt)
- [OpenRouter STT model catalog](https://openrouter.ai/api/v1/audio/transcriptions/models)
- [OpenRouter Audio APIs announcement](https://openrouter.ai/blog/announcements/announcing-audio-apis/)
- [Qwen3-ASR-1.7B model card](https://huggingface.co/Qwen/Qwen3-ASR-1.7B)
- [Alibaba Cloud speech-to-text overview](https://www.alibabacloud.com/help/en/model-studio/asr-model)
- [Alibaba Cloud Qwen-Audio-ASR SDK reference](https://docs.qwencloud.com/api-reference/speech-recognition/qwen-audio-asr/php-sdk)
- [OpenAI speech-to-text guide](https://developers.openai.com/api/docs/guides/speech-to-text)
- [OpenAI Whisper tokenizer source](https://github.com/openai/whisper/blob/main/whisper/tokenizer.py)
- [OpenWhispr Cantonese `yue` report](https://github.com/OpenWhispr/openwhispr/pull/2944)
- [ElevenLabs transcription documentation](https://elevenlabs.io/docs/overview/capabilities/speech-to-text)
- [Microsoft MAI-Transcribe documentation](https://learn.microsoft.com/en-us/azure/ai-services/speech-service/mai-transcribe)
- [Google Chirp 3 documentation](https://docs.cloud.google.com/speech-to-text/docs/models/chirp-3)
- [Deepgram Nova-3 language prompting](https://developers.deepgram.com/docs/nova-3-language-prompting)
- [Mistral Voxtral 3.1 release notes](https://docs.mistral.ai/resources/release-notes/2026-12-21-voxtral-3-1-audio-family)
- [Mistral transcription language list](https://docs.mistral.ai/studio/audio/specs-and-limits/languages)
- [AssemblyAI language selection](https://www.assemblyai.com/docs/sync-stt/language-selection)
- [Cohere Transcribe 2 release notes](https://docs.cohere.com/changelog/transcribe-2)
- [StepFun StepAudio 3 ASR documentation](https://platform.stepfun.com/docs/zh/guides/models/stepaudio-3-asr)
- [Fish Audio Transcribe 2 Pro (free) on OpenRouter](https://openrouter.ai/fish-audio/transcribe-2-pro:free)

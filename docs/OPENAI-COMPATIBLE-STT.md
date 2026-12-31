# OpenAI-compatible multipart transcription

**Applies to:** 0.9.2

## 1. What this adapter is for

`openai_audio_multipart` implements the classic OpenAI `/audio/transcriptions`
contract:

```text
POST {base_url}/audio/transcriptions
Authorization: Bearer <token>
Content-Type: multipart/form-data

file=<WAV bytes>, filename=audio.wav, Content-Type=audio/wav
model=<model id>
language=<optional language code>
response_format=json
```

It is a protocol adapter, not a provider preset. The profile's provider name is
still a free-form label. OpenAI and other services that implement the same
multipart contract can use this adapter with different provider names, base
URLs, models, and API tokens.

The other implemented adapter, `openai_audio_json`, is the default. It speaks
OpenRouter's JSON shape with base64-encoded audio in `input_audio`. Use
`openai_audio_multipart` only for services that accept the multipart form above.

## 2. Required profile values

| Field | Example for a compatible service |
|---|---|
| Adapter | `openai_audio_multipart` |
| Provider name | `Example STT` (any descriptive label) |
| Base URL | `https://api.example.com/v1` |
| Model ID | `transcription-model` |
| Language | `auto` or a language code |
| API token | your service's API key |

Do not include `/audio/transcriptions` in the Base URL; the adapter appends that
path. Include the API version prefix expected by your service, for example
`/v1`.
The table's `api.example.com` URL and `transcription-model` name are
placeholders; use your provider's actual values.

## 3. Command-line setup

Store the token in GNOME Keyring:

```bash
zhyn-voice-ime credential set example-stt
```

Create and activate the profile:

```bash
zhyn-voice-ime profile add example \
  --adapter openai_audio_multipart \
  --provider "Example STT" \
  --base-url https://api.example.com/v1 \
  --model transcription-model \
  --language auto \
  --credential example-stt
zhyn-voice-ime profile use example
```

Verify the new profile with `zhyn-voice-ime profile test example` (or the
Preferences **Test** button). This sends the built-in test utterance and
reports the transcript or the provider error without inserting text; the
request may incur usage charges.

The interactive `profile add` wizard also asks for the adapter first.

## 4. Preferences setup

1. Add the API token under **API Tokens** if it is not stored yet.
2. Open **Add** under Profiles.
3. Select **OpenAI-compatible transcription (multipart)** as the request
   adapter.
4. Enter the provider name, Base URL, and Model ID.
5. Choose the API token and set the language.
6. Save and select **Use**, then **Restart IBus**.
   The profile's **Test** button can verify the configuration before dictation;
   it performs one billed/usage-counted request.

The multipart adapter has no built-in provider, endpoint, model, or credential
defaults. Those values must be supplied explicitly.

## 5. Request and response details

- The audio is a 16 kHz mono signed 16-bit WAV recording, up to the configured
  capture limit (default 120 seconds, maximum 600 seconds).
- The adapter sends the WAV as the multipart `file` part and sends `model`,
  optional `language`, and `response_format=json`.
- Authentication is the same Bearer token used by the other adapter.
- Only the JSON `text` field is used. Extra metadata returned by a provider
  (for example language detection, duration, or word timestamps) is ignored.
- If the profile language is empty or `auto`, the `language` form field is
  omitted.
- The adapter currently has no streaming or verbose-response support.

## 6. Compatibility notes

Probe the provider with its documented multipart request before assuming it is
compatible. In particular, a service that advertises an OpenRouter-compatible
route may still expect a different audio encoding or model namespace.

Different providers may return extra metadata or accept different model or
language identifiers. Check the provider's documentation if a request is
rejected.

## 7. References

- [OpenAI speech-to-text documentation](https://platform.openai.com/docs/guides/speech-to-text)

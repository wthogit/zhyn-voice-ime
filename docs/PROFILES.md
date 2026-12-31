# Profiles and API tokens

Zhyn Voice can use more than one speech-to-text service. A **profile** stores
the settings for one service; only one profile is active at a time. Profiles
can share a named **API token** stored in GNOME Keyring.

## Profile fields

Each profile contains:

- **Profile name** — an identifier using letters, digits, `.`, `_`, and `-`.
- **Request adapter** — the API protocol:
  - `openai_audio_json` — OpenRouter-style JSON with base64 audio
  - `openai_audio_multipart` — OpenAI-compatible multipart file upload
- **Provider name** — a user-chosen display label for the service.
- **Base URL** — the API endpoint; the adapter appends
  `/audio/transcriptions`.
- **Model ID** — the speech-to-text model within that service.
- **Language** — `auto` (the default) or a code such as `en`, `zh`, `yue`,
  or `ja`.
- **Credential ID** — the name of an API token in GNOME Keyring.
- **Timeout** — the request timeout in seconds.

The provider name is only a label. The request adapter, base URL, and model
control where requests are sent.

Base URLs must use HTTPS. Plain HTTP is accepted only for loopback addresses
(`localhost`, `127.0.0.1`, and `::1`). Timeouts must be positive finite
values that can be represented as a Rust `Duration`.

## Default profile

The default profile is:

| Field | Value |
|---|---|
| Name | `default` |
| Adapter | `openai_audio_json` |
| Provider label | `OpenRouter` |
| Base URL | `https://openrouter.ai/api/v1` |
| Model | `qwen/qwen3-asr-1.7b` |
| Language | automatic |
| Credential ID | `qwen3_flash` |
| Timeout | 30 seconds |

An older flat `[stt]` configuration is accepted and converted to the profile
format the next time the configuration is saved.

## API tokens

Credentials are stored in the GNOME Secret Service (GNOME Keyring) under the
service name `zhyn-voice-ime`. A credential ID is a name, not the token value.
Several profiles can refer to the same credential ID.

Store or replace a token with a hidden prompt:

```bash
zhyn-voice-ime credential set example-stt
```

The token can also be piped on standard input:

```bash
printf '%s\n' "$TOKEN" | zhyn-voice-ime credential set example-stt
```

Tokens are never accepted as command-line arguments and are never printed by
the CLI or Preferences. A profile cannot be removed while it is active, and a
credential cannot be removed while any profile refers to it.

Preferences shows all app credentials, including unused ones. Unused tokens
can be removed there or with:

```bash
zhyn-voice-ime credential remove unused-token-name
```

`ZHYN_VOICE_API_KEY` can override the keyring lookup for automation. If it is
set, it takes precedence for every profile and the
OpenRouter quick-start prompt is hidden.

## Command-line reference

```text
zhyn-voice-ime profile list [--json]
zhyn-voice-ime profile show [NAME]
zhyn-voice-ime profile add NAME [OPTIONS]
zhyn-voice-ime profile edit NAME [OPTIONS]
zhyn-voice-ime profile use NAME
zhyn-voice-ime profile remove NAME
zhyn-voice-ime profile test [NAME] [--json]
zhyn-voice-ime credential set ID
zhyn-voice-ime credential remove ID
```

Profile options are:

```text
--adapter ID
--provider NAME
--base-url URL
--model MODEL
--language CODE
--credential ID
--timeout-s SECONDS
```

If no profile options are supplied and standard input is a terminal,
`profile add` and `profile edit` run an interactive wizard. An interactive
add prompts for the adapter first.

`profile show` without a name shows the active profile. `profile use` changes
the active profile but does not restart IBus; run `ibus restart` or use the
Preferences **Restart IBus** button.

### Examples

Add an OpenRouter model:

```bash
zhyn-voice-ime profile add qwen-fast \
  --provider OpenRouter \
  --model qwen/qwen3-asr-0.6b \
  --language auto \
  --credential qwen3_flash \
  --timeout-s 30
```

Add a multipart profile for an OpenAI-compatible service:

```bash
zhyn-voice-ime credential set example-stt
zhyn-voice-ime profile add example \
  --adapter openai_audio_multipart \
  --provider "Example STT" \
  --base-url https://api.example.com/v1 \
  --model transcription-model \
  --language auto \
  --credential example-stt
zhyn-voice-ime profile use example
ibus restart
```

The `openai_audio_multipart` adapter has no built-in provider, base URL,
model, or credential defaults. Supply all of them explicitly.
The `Example STT` label, `api.example.com` URL, and `transcription-model`
name above are placeholders; use your provider's values.

For a locally hosted OpenAI-compatible service:

```bash
zhyn-voice-ime profile add local \
  --provider "Local STT" \
  --base-url http://127.0.0.1:8000/v1 \
  --model local-model \
  --language auto \
  --credential local
```

Use `http://127.0.0.1:<port>/...` or `http://localhost:<port>/...` for a
loopback server. For a remote server, use HTTPS.

## Testing a profile

```bash
zhyn-voice-ime profile test example
```

The command sends the built-in English test utterance
“This is a test message 12345.” through the named or active profile and
prints the returned transcript and elapsed time. It makes one real provider
request that may incur usage charges. It does not activate the profile or
insert text.

To machine-read the result:

```bash
zhyn-voice-ime profile test example --json
```

The JSON output includes the profile name, provider, adapter, model, language,
credential ID, API-key source, elapsed milliseconds, and transcript. The
token itself is never included.

If the provider returns HTTP 404, check the Base URL and Model ID. A timeout
means the provider did not answer within the profile's timeout.

## Preferences window

Open **Settings → Keyboard → Input Sources → Zhyn Voice → Preferences**, the
IBus Preferences action, or run:

```bash
zhyn-voice-ime-settings
```

The Profiles page can add, edit, test, activate, and remove profiles. Each
profile row shows its provider, adapter, model, language, credential ID, and
timeout. Changes are written through the CLI.

When the active profile is an OpenRouter JSON profile with no stored token,
the page shows an **OpenRouter quick start** asking only for an OpenRouter API
key. The API Tokens section can create named tokens, replace a token, and
remove unused tokens.

After changing profiles, tokens, or other settings, use **Restart IBus** so
the engine reloads them.

## Configuration file

The file is stored at:

```text
$XDG_CONFIG_HOME/zhyn-voice-ime/config.toml
```

The default location is `~/.config/zhyn-voice-ime/config.toml`.

```toml
[stt]
active_profile = "default"

[stt.profiles.default]
provider = "OpenRouter"
adapter = "openai_audio_json"
base_url = "https://openrouter.ai/api/v1"
model = "qwen/qwen3-asr-1.7b"
language = ""
credential = "qwen3_flash"
timeout_s = 30.0
```

An empty language value has the same meaning as `auto`. New profiles should
normally be created with the CLI or Preferences rather than edited by hand.

See [OpenRouter STT models](OPENROUTER-STT-MODELS.md) and
[OpenAI-compatible multipart services](OPENAI-COMPATIBLE-STT.md) for adapter
and model-specific configuration.

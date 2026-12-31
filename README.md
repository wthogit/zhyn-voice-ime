# Zhyn Voice IME

Zhyn Voice is a cloud-backed voice input method for GNOME. Add **Zhyn Voice**
as an IBus input source, hold the trigger key while speaking, and release it
to insert the transcribed text at the cursor.

It supports OpenRouter-style JSON transcription and OpenAI-compatible
multipart transcription, multiple named profiles and API tokens, microphone
selection, speech-detection thresholds, inline transcription progress, and
optional diagnostics.

Current public release: [v0.9.2](https://github.com/wthogit/zhyn-voice-ime/releases/tag/v0.9.2).

## Requirements

- Debian 13 (trixie) with GNOME 48 on Wayland and IBus 1.5
- A supported cloud speech-to-text endpoint and API token
- The Debian package installs the required runtime and Python GTK/Adwaita
  dependencies

The default profile uses OpenRouter's JSON transcription API with the Qwen3
ASR 1.7B model. An OpenAI-compatible multipart service can be configured as
another profile. A locally hosted server that implements one of those API
contracts can also be used.

## Install

### Debian package

Download the latest `.deb` from the
[GitHub Releases page](https://github.com/wthogit/zhyn-voice-ime/releases),
then install it and refresh IBus:

```bash
sudo apt install ./zhyn-voice-ime_0.9.2-1_amd64.deb
ibus write-cache
ibus restart
```

Verify the package download with the release's `SHA256SUMS` file if you want:

```bash
sha256sum -c SHA256SUMS
```

The package registers the IBus component system-wide. The running user IBus
daemon still needs the `ibus restart` command above.

### Build from source

Rebuilding requires Rust 1.87+, the system packages `libpulse-dev`,
`libdbus-1-dev`, and `pkg-config`, and `dpkg-deb` (from the `dpkg` package) for
packaging. Running the Preferences window also needs `python3-gi`,
`gir1.2-gtk-4.0`, `gir1.2-adw-1`, and `librsvg2-common`.

```bash
cargo build --release --locked
./scripts/build-deb.sh
sudo apt install ./dist/zhyn-voice-ime_0.9.2-1_amd64.deb
```

The source tree contains the application, Preferences window, IBus component,
and Debian packaging.

## First-time setup

1. Add **Zhyn Voice** under **Settings → Keyboard → Input Sources**.
2. Store an API token for the active profile:

   ```bash
   zhyn-voice-ime setup
   ```

   The command prompts without echoing the token and stores it in GNOME
   Keyring under the profile's credential ID. The default OpenRouter profile
   uses the `qwen3_flash` credential ID.

   Alternatively, open Preferences. When the active profile is an OpenRouter
   JSON profile with no stored token, the **OpenRouter quick start** group
   asks only for the API key.

3. Verify the setup:

   ```bash
   zhyn-voice-ime doctor
   ```

4. Select **Zhyn Voice** with GNOME's input-source switcher (usually
   Super+Space).

The Preferences window can be opened from GNOME Settings or by running
`zhyn-voice-ime-settings`. It can manage profiles, API tokens, audio devices,
trigger and feedback settings, and diagnostics.

## Usage

- **Hold-to-talk:** hold F9 while speaking, then release. The recording is
  silence-trimmed, sent to the active profile, and inserted at the cursor.
- **Toggle mode:** press F9 to start and press it again to stop.
- **Cancel:** press Escape while recording or while a request is pending.
- **Trigger key:** F1–F12 can be configured; the default is F9.
- While another input source is active, zhyn-voice does not receive key
  events. Switch to **Zhyn Voice** before dictating.
- When a request takes longer than 250 ms, the focused text field shows an
  inline `Transcribing…` indicator. It is cleared before the final transcript
  is inserted.
- The maximum recording length is configurable; the default is 120 seconds
  (maximum 600 seconds).

The app inserts text through IBus (`commit_text`); it does not use clipboard
replacement or simulated keypresses.

## Profiles and API tokens

Profiles and tokens can be managed from the CLI or Preferences:

```bash
zhyn-voice-ime profile list
zhyn-voice-ime credential set example-stt
zhyn-voice-ime profile add example \
  --adapter openai_audio_multipart \
  --provider "Example STT" \
  --base-url https://api.example.com/v1 \
  --model transcription-model \
  --language auto \
  --credential example-stt
zhyn-voice-ime profile use example
zhyn-voice-ime profile test example
```

The `Example STT` provider label, `api.example.com` URL, and
`transcription-model` name are placeholders; replace them with your provider's
values.

Only one profile is active at a time. Changing the active profile, API
tokens, trigger, audio, feedback, or diagnostic settings requires restarting
IBus. Use the **Restart IBus** action in Preferences or run `ibus restart`.

API tokens are stored as named credentials in GNOME Keyring. Several profiles
can share one credential. Secret values are never displayed by the CLI or
Preferences.

Base URLs must use HTTPS, except for loopback test endpoints (`localhost`,
`127.0.0.1`, or `::1`). Profile timeouts must be positive finite values.
`profile test` sends the built-in English test utterance
“This is a test message 12345.” and makes one real provider request that may
incur usage charges; it never inserts text.

See [Profiles and API tokens](docs/PROFILES.md) for the full command-line and
Preferences reference.

### Model and provider guides

- [OpenRouter STT models](docs/OPENROUTER-STT-MODELS.md)
- [OpenAI-compatible multipart services](docs/OPENAI-COMPATIBLE-STT.md)

## Audio and microphone

The **Audio** group in Preferences lists non-monitor PulseAudio/PipeWire
microphones and sets the silence threshold, minimum speech duration, and
maximum recording length. The same settings are available through the CLI.

- An empty microphone selection means **System default**.
- Changes take effect after **Restart IBus**.
- Each recording logs both the configured microphone and the effective device
  name/description at Info or Debug log level.
- The microphone list is refreshed when Preferences opens or reloads. A
  microphone connected while the window is open may require reopening
  Preferences.
- Silence threshold, minimum speech, and maximum recording settings are
  validated before they are saved.

## Diagnostics

The engine log is written to:

```text
$XDG_STATE_HOME/zhyn-voice-ime/engine.log
```

It rotates at 1 MiB and keeps one previous file (`engine.log.1`). Preferences
shows the log and debug-audio locations and sizes and offers Clear actions.
Equivalent CLI commands:

```bash
zhyn-voice-ime logs show
zhyn-voice-ime logs clear
zhyn-voice-ime logs clear --audio
zhyn-voice-ime logs clear --all
```

Log levels are **Errors only**, **Info** (default), and **Debug**. Captured
WAV files and transcript text logging are separate, off-by-default options.
They can contain sensitive speech and should only be enabled for
troubleshooting.

## Privacy

- The microphone is not opened until you trigger recording.
- Audio is uploaded to the endpoint configured in the active profile only
  after recording stops. Cancellation discards buffered audio and ignores
  late responses.
- API keys are stored in GNOME Keyring and are not printed in logs.
- HTTPS is required for non-loopback endpoints.
- No telemetry, analytics, or remote logging is included.
- Debug audio and transcript logging are opt-in and stored under your user
  state directory.

## Troubleshooting

- **`API key is missing` or authentication failed:** run
  `zhyn-voice-ime setup`, check `zhyn-voice-ime doctor`, then restart IBus.
- **HTTP 404:** check the profile's Base URL and Model ID.
- **No speech detected:** move closer to the microphone, raise the input
  volume, or lower the silence threshold.
- **A profile change has no effect:** click **Save** and then **Restart IBus**.
- **The microphone selected in Preferences is not used:** ensure the selection
  was saved and IBus restarted; inspect `audio_source=` and the
  `audio capture starting` line in the engine log.
- **`zhyn-voice` is missing from GNOME input sources:** run `ibus write-cache`
  and `ibus restart`; if necessary, log out and back in.
- **A slow profile times out:** increase its Timeout value in Profile settings.

## Uninstall

```bash
sudo apt remove zhyn-voice-ime
```

Configuration and logs remain under your home directory, and stored API tokens
remain in GNOME Keyring. Remove those separately if desired.

## License

Zhyn Voice is released under the [MIT License](LICENSE).

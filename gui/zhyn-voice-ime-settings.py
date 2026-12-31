#!/usr/bin/env python3
"""Zhyn Voice Preferences.

The graphical front end is deliberately thin: profile and credential rules
remain in the Rust CLI, and this app reads JSON state and invokes the same
commands. Tokens are passed to the CLI through stdin and are never displayed.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import threading
from typing import Any

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gdk, Gio, GLib, Gtk  # noqa: E402

APP_ID = "org.zhynai.VoiceIme.Settings"
APP_NAME = "Zhyn Voice Preferences"
CLI_ENV = "ZHYN_VOICE_CLI"
SCHEMA_VERSION = 5
ADWAITA_ICON_THEME = "Adwaita"
REQUIRED_ICON_NAMES = (
    "document-edit-symbolic",
    "audio-input-microphone-symbolic",
    "user-trash-symbolic",
    "view-reveal-symbolic",
    "dialog-information-symbolic",
)

FEEDBACK_ROWS = (
    (
        "preedit_progress",
        "Inline transcription progress",
        "Show “Transcribing…” at the cursor while a slow STT request is pending.",
    ),
    (
        "sounds",
        "Start/stop sounds",
        "Play a short tone when recording starts and stops.",
    ),
    (
        "notifications",
        "Error notifications",
        "Show a desktop notification when transcription fails.",
    ),
)

TRIGGER_MODES = (
    ("hold", "Hold to talk"),
    ("toggle", "Toggle"),
)
TRIGGER_KEYS = tuple(f"F{number}" for number in range(1, 13))
LOG_LEVELS = (
    ("error", "Errors only"),
    ("info", "Info"),
    ("debug", "Debug details"),
)


def ensure_icon_theme() -> dict[str, Any] | None:
    """Keep libadwaita/GTK widgets from drawing missing-icon placeholders.

    Some third-party icon themes omit icons used by Adwaita widgets. Fall back
    to the standard Adwaita theme for this process so the Preferences window
    remains readable. This does not change the user's icon-theme preference.
    """

    display = Gdk.Display.get_default()
    if display is None:
        return None
    theme = Gtk.IconTheme.get_for_display(display)
    current = theme.get_theme_name()
    missing = [
        name for name in REQUIRED_ICON_NAMES if not theme.has_icon(name)
    ]
    if not missing:
        return None
    if current == ADWAITA_ICON_THEME:
        print(
            "zhyn-voice-ime-settings: warning: the "
            f"{ADWAITA_ICON_THEME} icon theme is missing "
            f"{', '.join(missing)}",
            file=sys.stderr,
            flush=True,
        )
        return None
    settings = Gtk.Settings.get_for_display(display)
    if settings is None:
        return None
    settings.set_property("gtk-icon-theme-name", ADWAITA_ICON_THEME)
    print(
        f"zhyn-voice-ime-settings: icon theme {current!r} is missing "
        f"{', '.join(missing)}; using {ADWAITA_ICON_THEME} for this window",
        file=sys.stderr,
        flush=True,
    )
    return {"from": current, "to": ADWAITA_ICON_THEME, "missing": missing}


class BackendError(RuntimeError):
    """A user-presentable error from the CLI or another helper."""


class Backend:
    """Thin subprocess wrapper around the zhyn-voice-ime CLI."""

    def __init__(self) -> None:
        self._cli_path: str | None = None

    def _cli(self) -> str:
        if self._cli_path is not None:
            return self._cli_path

        override = os.environ.get(CLI_ENV)
        candidates: list[str | None]
        if override:
            candidates = [override]
        else:
            candidates = [shutil.which("zhyn-voice-ime"), "/usr/bin/zhyn-voice-ime"]

        for candidate in candidates:
            if (
                candidate
                and os.path.isfile(candidate)
                and os.access(candidate, os.X_OK)
            ):
                self._cli_path = candidate
                return candidate

        if override:
            detail = f"{CLI_ENV}={override!r} is not an executable file"
        else:
            detail = f"set {CLI_ENV} to the CLI binary"
        raise BackendError(f"Could not find the zhyn-voice-ime CLI ({detail}).")

    def _invoke(
        self,
        command: list[str],
        *,
        input_text: str | None = None,
        timeout: float = 30.0,
    ) -> str:
        run_kwargs: dict[str, Any] = {
            "capture_output": True,
            "text": True,
            "encoding": "utf-8",
            "errors": "replace",
            "timeout": timeout,
        }
        if input_text is None:
            run_kwargs["stdin"] = subprocess.DEVNULL
        else:
            run_kwargs["input"] = input_text

        try:
            completed = subprocess.run(command, **run_kwargs)
        except subprocess.TimeoutExpired as error:
            raise BackendError(
                f"{os.path.basename(command[0])} timed out after {timeout:g}s"
            ) from error
        except OSError as error:
            raise BackendError(f"cannot run {command[0]}: {error}") from error

        if completed.returncode != 0:
            message = (completed.stderr or completed.stdout).strip()
            prefix = "zhyn-voice-ime: "
            if message.startswith(prefix):
                message = message[len(prefix) :]
            raise BackendError(
                message
                or f"{os.path.basename(command[0])} failed with status "
                f"{completed.returncode}"
            )
        return completed.stdout

    def _run_cli(
        self, args: list[str], *, input_text: str | None = None
    ) -> str:
        return self._invoke([self._cli(), *args], input_text=input_text)

    def _parse_json(self, output: str, what: str) -> dict[str, Any]:
        try:
            data = json.loads(output)
        except json.JSONDecodeError as error:
            raise BackendError(f"could not parse {what} output: {error}") from error
        if not isinstance(data, dict):
            raise BackendError(f"{what} did not return a JSON object")
        if data.get("schema_version") != SCHEMA_VERSION:
            raise BackendError(
                f"{what} returned schema version {data.get('schema_version')!r}; "
                f"this Preferences app expects {SCHEMA_VERSION}"
            )
        return data

    def load_state(self) -> tuple[dict[str, Any], dict[str, Any]]:
        profiles = self._parse_json(
            self._run_cli(["profile", "list", "--json"]), "profile list"
        )
        settings = self._parse_json(
            self._run_cli(["settings", "show", "--json"]), "settings show"
        )
        if not isinstance(profiles.get("profiles"), list):
            raise BackendError("profile list did not include a profiles array")
        if not isinstance(profiles.get("adapters"), list):
            raise BackendError("profile list did not include an adapters array")
        if not isinstance(profiles.get("credentials"), list):
            raise BackendError("profile list did not include a credentials array")
        if not isinstance(settings.get("feedback"), dict):
            raise BackendError("settings show did not include a feedback object")
        if not isinstance(settings.get("trigger"), dict):
            raise BackendError("settings show did not include a trigger object")
        return profiles, settings

    @staticmethod
    def _profile_args(fields: dict[str, Any]) -> list[str]:
        return [
            "--adapter",
            str(fields["adapter"]),
            "--provider",
            str(fields["provider"]),
            "--base-url",
            str(fields["base_url"]),
            "--model",
            str(fields["model"]),
            "--language",
            str(fields["language"] or "auto"),
            "--credential",
            str(fields["credential"]),
            "--timeout-s",
            format(float(fields["timeout_s"]), "g"),
        ]

    def add_profile(self, name: str, fields: dict[str, Any]) -> None:
        self._run_cli(["profile", "add", name, *self._profile_args(fields)])

    def edit_profile(self, name: str, fields: dict[str, Any]) -> None:
        self._run_cli(["profile", "edit", name, *self._profile_args(fields)])

    def remove_profile(self, name: str) -> None:
        self._run_cli(["profile", "remove", name])

    def use_profile(self, name: str) -> None:
        self._run_cli(["profile", "use", name])

    def test_profile(self, name: str, *, timeout_s: float = 30.0) -> dict[str, Any]:
        output = self._invoke(
            [self._cli(), "profile", "test", name, "--json"],
            timeout=max(float(timeout_s) + 15.0, 15.0),
        )
        data = self._parse_json(output, "profile test")
        if not isinstance(data.get("transcript"), str):
            raise BackendError("profile test did not return a transcript")
        return data

    def load_audio_sources(self) -> dict[str, Any]:
        data = self._parse_json(
            self._run_cli(["audio", "sources", "--json"]), "audio sources"
        )
        if not isinstance(data.get("sources"), list):
            raise BackendError("audio sources did not include a sources array")
        return data

    def load_logs(self) -> dict[str, Any]:
        data = self._parse_json(
            self._run_cli(["logs", "show", "--json"]), "logs show"
        )
        return data

    def set_audio(
        self,
        *,
        source: str,
        silence_threshold_db: float,
        min_speech_ms: int,
        max_recording_s: int,
    ) -> None:
        self._run_cli(
            [
                "settings",
                "set",
                "--audio-source",
                source or "default",
                "--silence-threshold-db",
                format(float(silence_threshold_db), "g"),
                "--min-speech-ms",
                str(int(min_speech_ms)),
                "--max-recording-s",
                str(int(max_recording_s)),
            ]
        )

    def set_debug_flag(self, key: str, value: bool) -> None:
        flags = {
            "save_audio": "--save-audio",
            "log_transcripts": "--log-transcripts",
        }
        try:
            flag = flags[key]
        except KeyError as error:
            raise ValueError(f"unknown debug setting {key!r}") from error
        self._run_cli(
            ["settings", "set", flag, "true" if value else "false"]
        )

    def set_log_level(self, level: str) -> None:
        self._run_cli(["settings", "set", "--log-level", level])

    def clear_logs(self) -> None:
        self._run_cli(["logs", "clear"])

    def clear_debug_audio(self) -> None:
        self._run_cli(["logs", "clear", "--audio"])

    def set_feedback(self, key: str, value: bool) -> None:
        if key not in {row[0] for row in FEEDBACK_ROWS}:
            raise ValueError(f"unknown feedback setting {key!r}")
        flag = "--" + key.replace("_", "-")
        self._run_cli(["settings", "set", flag, "true" if value else "false"])

    def set_trigger_mode(self, mode: str) -> None:
        self._run_cli(["settings", "set", "--trigger-mode", mode])

    def set_trigger_key(self, key: str) -> None:
        self._run_cli(["settings", "set", "--trigger-key", key])

    def set_token(self, credential: str, token: str) -> None:
        self._run_cli(
            ["credential", "set", credential],
            input_text=token + "\n",
        )

    def remove_token(self, credential: str) -> None:
        self._run_cli(["credential", "remove", credential])

    def restart_ibus(self) -> None:
        ibus = shutil.which("ibus") or "/usr/bin/ibus"
        if not os.path.isfile(ibus) or not os.access(ibus, os.X_OK):
            raise BackendError("Could not find the ibus command.")
        self._invoke([ibus, "restart"], timeout=15.0)


def format_timeout(value: Any) -> str:
    return format(float(value), "g")


def format_bytes(value: Any) -> str:
    try:
        size = max(0, int(value))
    except (TypeError, ValueError):
        return "unknown"
    if size < 1024:
        return f"{size} B"
    for unit in ("KiB", "MiB", "GiB"):
        size_value = size / 1024
        if size_value < 1024 or unit == "GiB":
            return f"{size_value:.1f} {unit}"
        size = int(size_value)
    return f"{size} B"


def clear_container(container: Gtk.Widget) -> None:
    while (child := container.get_first_child()) is not None:
        container.remove(child)


class SettingsWindow(Adw.ApplicationWindow):
    def __init__(self, application: Adw.Application, backend: Backend) -> None:
        super().__init__(application=application)
        self.backend = backend
        self.profiles_data: dict[str, Any] | None = None
        self.settings_data: dict[str, Any] | None = None
        self.audio_sources_data: dict[str, Any] | None = None
        self.audio_sources_error: str | None = None
        self.logs_data: dict[str, Any] | None = None
        self.logs_error: str | None = None
        self.load_failed = False
        self._updating_feedback = False
        self._updating_trigger = False
        self._updating_debug = False
        self._dialogs: set[Adw.Dialog] = set()
        self._testing_profiles: set[str] = set()

        self.set_title(APP_NAME)
        self.set_default_size(760, 720)

        self._stack = Adw.ViewStack()
        switcher = Adw.ViewSwitcher()
        switcher.set_stack(self._stack)
        switcher.set_policy(Adw.ViewSwitcherPolicy.WIDE)

        header = Adw.HeaderBar()
        header.set_title_widget(switcher)

        toolbar = Adw.ToolbarView()
        toolbar.add_top_bar(header)
        toolbar.set_content(self._stack)

        self._toast_overlay = Adw.ToastOverlay()
        self._toast_overlay.set_child(toolbar)
        self.set_content(self._toast_overlay)

        self._profiles_box = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL, spacing=18
        )
        self._dictation_box = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL, spacing=18
        )
        self._diagnostics_box = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL, spacing=18
        )
        self._stack.add_titled_with_icon(
            self._make_page(self._profiles_box),
            "profiles",
            "Profiles",
            "avatar-default-symbolic",
        )
        self._stack.add_titled_with_icon(
            self._make_page(self._dictation_box),
            "dictation",
            "Dictation",
            "audio-input-microphone-symbolic",
        )
        self._stack.add_titled_with_icon(
            self._make_page(self._diagnostics_box),
            "diagnostics",
            "Diagnostics",
            "dialog-information-symbolic",
        )

        self._reload(initial=True)

    @staticmethod
    def _make_page(box: Gtk.Box) -> Gtk.Widget:
        box.set_margin_top(18)
        box.set_margin_bottom(24)
        box.set_margin_start(12)
        box.set_margin_end(12)

        clamp = Adw.Clamp()
        clamp.set_maximum_size(720)
        clamp.set_tightening_threshold(500)
        clamp.set_child(box)

        scrolled = Gtk.ScrolledWindow()
        scrolled.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        scrolled.set_child(clamp)
        scrolled.set_hexpand(True)
        scrolled.set_vexpand(True)
        return scrolled

    def _adapters(self) -> list[dict[str, Any]]:
        data = self.profiles_data or {}
        adapters = data.get("adapters", [])
        return [adapter for adapter in adapters if isinstance(adapter, dict)]

    @staticmethod
    def _adapter_field(adapter: dict[str, Any], key: str) -> str:
        value = adapter.get(key)
        return value if isinstance(value, str) else ""

    def _adapter_by_id(self, adapter_id: str) -> dict[str, Any] | None:
        for adapter in self._adapters():
            if str(adapter.get("id", "")) == adapter_id:
                return adapter
        return None

    def _adapter_label(self, adapter_id: str) -> str:
        adapter = self._adapter_by_id(adapter_id)
        if adapter is not None:
            label = self._adapter_field(adapter, "label")
            if label:
                return label
        return adapter_id or "unknown adapter"

    def _credentials(self) -> list[dict[str, Any]]:
        data = self.profiles_data or {}
        credentials = data.get("credentials", [])
        return [
            credential
            for credential in credentials
            if isinstance(credential, dict)
        ]

    def _toast(self, message: str) -> None:
        toast = Adw.Toast.new(message)
        toast.set_timeout(4)
        self._toast_overlay.add_toast(toast)

    def _track_dialog(self, dialog: Adw.Dialog) -> None:
        self._dialogs.add(dialog)
        dialog.connect("closed", self._on_dialog_closed)

    def _on_dialog_closed(
        self, dialog: Adw.Dialog, _pspec: Any = None
    ) -> None:
        self._dialogs.discard(dialog)

    def _show_error(
        self, heading: str, body: str, parent: Gtk.Widget | None = None
    ) -> None:
        self._show_message(heading, body, parent)

    def _show_message(
        self, heading: str, body: str, parent: Gtk.Widget | None = None
    ) -> None:
        dialog = Adw.AlertDialog.new(heading, body)
        dialog.add_response("close", "Close")
        dialog.set_default_response("close")
        dialog.set_close_response("close")
        dialog.connect("response", lambda alert, _response: alert.close())
        self._track_dialog(dialog)
        dialog.present(parent or self)

    def _reload(
        self, *, initial: bool = False, toast: str | None = None
    ) -> bool:
        try:
            profiles, settings = self.backend.load_state()
        except BackendError as error:
            if initial:
                self.load_failed = True
                self._show_load_error(str(error))
            else:
                self._show_error("Could not reload settings", str(error))
            return False

        self.profiles_data = profiles
        self.settings_data = settings
        self.audio_sources_data = None
        self.audio_sources_error = None
        try:
            self.audio_sources_data = self.backend.load_audio_sources()
        except BackendError as error:
            self.audio_sources_error = str(error)
        self.logs_data = None
        self.logs_error = None
        try:
            self.logs_data = self.backend.load_logs()
        except BackendError as error:
            self.logs_error = str(error)
        self.load_failed = False
        self._rebuild_profiles_page()
        self._rebuild_dictation_page()
        self._rebuild_diagnostics_page()
        if toast:
            self._toast(toast)
        return True

    def _show_load_error(self, message: str) -> None:
        clear_container(self._profiles_box)
        clear_container(self._dictation_box)
        clear_container(self._diagnostics_box)
        for box in (self._profiles_box, self._dictation_box, self._diagnostics_box):
            group = Adw.PreferencesGroup()
            group.set_title("Settings unavailable")
            group.set_description(
                "The Preferences app could not load profiles and settings from "
                "the zhyn-voice-ime CLI."
            )
            row = Adw.ActionRow()
            row.set_title("Could not load configuration")
            row.set_subtitle(message)
            row.set_subtitle_selectable(True)
            retry = Gtk.Button.new_with_label("Retry")
            retry.connect(
                "clicked",
                lambda _button: self._reload(initial=True),
            )
            row.add_suffix(retry)
            group.add(row)
            box.append(group)

    def _build_engine_group(self) -> Adw.PreferencesGroup:
        group = Adw.PreferencesGroup()
        group.set_title("Engine")
        group.set_description(
            "Profiles, tokens, trigger, audio, feedback, and debug settings "
            "are read when the engine starts."
        )

        restart_row = Adw.ActionRow()
        restart_row.set_title("Restart IBus")
        restart_row.set_subtitle(
            "Reload the active profile, tokens, trigger, audio, feedback, and "
            "debug settings."
        )
        restart = Gtk.Button.new_with_label("Restart")
        restart.connect("clicked", lambda _button: self._restart_ibus())
        restart_row.add_suffix(restart)
        group.add(restart_row)

        config_path = ""
        if self.profiles_data:
            config_path = str(self.profiles_data.get("config_path", ""))
        if config_path:
            config_row = Adw.ActionRow()
            config_row.set_title("Configuration file")
            config_row.set_subtitle(config_path)
            config_row.set_subtitle_selectable(True)
            group.add(config_row)
        return group

    def _restart_ibus(self) -> None:
        try:
            self.backend.restart_ibus()
        except BackendError as error:
            self._show_error("Could not restart IBus", str(error))
            return
        self._toast("IBus restarted.")

    def _rebuild_profiles_page(self) -> None:
        clear_container(self._profiles_box)
        if not self.profiles_data:
            return

        quick_start = self._quick_start_profile()
        if quick_start is not None:
            self._profiles_box.append(self._build_quick_start_group(quick_start))
        self._profiles_box.append(self._build_profiles_group())
        self._profiles_box.append(self._build_tokens_group())
        if self.profiles_data.get("environment_override"):
            self._profiles_box.append(self._build_environment_group())
        self._profiles_box.append(self._build_engine_group())

    def _active_profile(self) -> dict[str, Any] | None:
        profiles = (self.profiles_data or {}).get("profiles", [])
        for profile in profiles:
            if isinstance(profile, dict) and profile.get("active"):
                return profile
        return None

    def _quick_start_profile(self) -> dict[str, Any] | None:
        if not self.profiles_data or self.profiles_data.get("environment_override"):
            return None
        active = self._active_profile()
        if active is None:
            return None
        if str(active.get("adapter", "")) != "openai_audio_json":
            return None
        if str(active.get("provider", "")).strip() != "OpenRouter":
            return None
        if str(active.get("credential_source", "")) != "missing":
            return None
        if not str(active.get("credential", "")).strip():
            return None
        return active

    def _build_quick_start_group(
        self, profile: dict[str, Any]
    ) -> Adw.PreferencesGroup:
        name = str(profile.get("name", ""))
        credential = str(profile.get("credential", ""))
        group = Adw.PreferencesGroup()
        group.set_title("OpenRouter quick start")
        group.set_description(
            f"The active profile {name!r} uses OpenRouter and has no API token. "
            "Paste an OpenRouter API key to finish setup; other providers and "
            "models can be configured later. You can create a key at "
            "https://openrouter.ai/keys."
        )

        key_row = Adw.PasswordEntryRow()
        key_row.set_title("OpenRouter API key")
        key_row.set_show_apply_button(False)
        key_row.set_tooltip_text(
            "The key is stored in Secret Service and never displayed."
        )
        group.add(key_row)

        save_row = Adw.ActionRow()
        save_row.set_title("Finish setup")
        save_row.set_subtitle(f"Stores the key under credential {credential!r}.")
        save_button = Gtk.Button.new_with_label("Save API key")
        save_button.add_css_class("suggested-action")
        save_button.connect(
            "clicked",
            lambda _button, entry=key_row, selected=profile: (
                self._save_quick_start(selected, entry)
            ),
        )
        save_row.add_suffix(save_button)
        group.add(save_row)
        return group

    def _save_quick_start(
        self, profile: dict[str, Any], key_row: Adw.PasswordEntryRow
    ) -> None:
        token = key_row.get_text().strip()
        if not token:
            self._show_error(
                "OpenRouter API key required",
                "Paste an OpenRouter API key to finish setup, or use Add Token "
                "later in the API Tokens section.",
            )
            return
        credential = str(profile.get("credential", ""))
        try:
            self.backend.set_token(credential, token)
        except BackendError as error:
            self._show_error("Could not save OpenRouter API key", str(error))
            return
        self._reload(
            toast=f"OpenRouter API key stored for credential {credential!r}. "
            "Restart IBus to apply."
        )

    def _build_profiles_group(self) -> Adw.PreferencesGroup:
        assert self.profiles_data is not None
        group = Adw.PreferencesGroup()
        group.set_title("Profiles")
        group.set_description(
            "One profile is active at a time. Use selects a profile; restart "
            "IBus to apply it."
        )

        add_button = Gtk.Button.new_with_label("Add")
        add_button.set_tooltip_text("Add a profile")
        add_button.add_css_class("flat")
        add_button.connect("clicked", lambda _button: self._open_profile_dialog(None))
        group.set_header_suffix(add_button)

        profiles = self.profiles_data.get("profiles", [])
        for raw_profile in profiles:
            if not isinstance(raw_profile, dict):
                continue
            profile = raw_profile
            name = str(profile.get("name", ""))
            active = bool(profile.get("active"))

            row = Adw.ActionRow()
            row.set_title(name)
            adapter_label = self._adapter_label(
                str(profile.get("adapter", ""))
            )
            row.set_subtitle(
                f"Provider: {profile.get('provider', '')}\n"
                f"Adapter: {adapter_label}\n"
                f"{profile.get('model', '')} · language {profile.get('language', 'auto')} · "
                f"token {profile.get('credential', '')} · "
                f"timeout {format_timeout(profile.get('timeout_s', 0))}s"
            )
            row.set_subtitle_lines(3)
            base_url = str(profile.get("base_url", ""))
            if base_url:
                row.set_tooltip_text(base_url)

            suffix = Gtk.Box(
                orientation=Gtk.Orientation.HORIZONTAL, spacing=6
            )
            if active:
                active_label = Gtk.Label.new("Active")
                active_label.add_css_class("accent")
                active_label.add_css_class("caption")
                suffix.append(active_label)
            else:
                use_button = Gtk.Button.new_with_label("Use")
                use_button.set_tooltip_text(f"Make {name!r} the active profile")
                use_button.add_css_class("flat")
                use_button.connect(
                    "clicked",
                    lambda _button, profile_name=name: self._activate_profile(
                        profile_name
                    ),
                )
                suffix.append(use_button)

            test_button = Gtk.Button.new_with_label("Test")
            test_button.set_tooltip_text(
                "Send the built-in test utterance to verify this profile"
            )
            test_button.add_css_class("flat")
            test_button.connect(
                "clicked",
                lambda _button, target=profile: self._confirm_test_profile(
                    target
                ),
            )
            suffix.append(test_button)

            edit_button = Gtk.Button.new_from_icon_name("document-edit-symbolic")
            edit_button.set_tooltip_text("Edit profile")
            edit_button.add_css_class("flat")
            edit_button.connect(
                "clicked",
                lambda _button, target=profile: self._open_profile_dialog(target),
            )
            suffix.append(edit_button)

            if not active:
                remove_button = Gtk.Button.new_from_icon_name(
                    "user-trash-symbolic"
                )
                remove_button.set_tooltip_text("Remove profile")
                remove_button.add_css_class("flat")
                remove_button.connect(
                    "clicked",
                    lambda _button, target=profile: self._confirm_remove_profile(
                        target
                    ),
                )
                suffix.append(remove_button)

            row.add_suffix(suffix)
            group.add(row)

        return group

    def _confirm_test_profile(self, profile: dict[str, Any]) -> None:
        name = str(profile.get("name", ""))
        if name in self._testing_profiles:
            self._toast(f"Profile test already running for {name!r}.")
            return
        alert = Adw.AlertDialog.new(
            f"Test profile {name!r}?",
            "This sends the built-in test utterance to the profile's endpoint "
            "and makes one real STT request. It may incur API usage charges and "
            "never inserts text into applications.",
        )
        alert.add_response("cancel", "Cancel")
        alert.add_response("test", "Test")
        alert.set_response_appearance("test", Adw.ResponseAppearance.SUGGESTED)
        alert.set_default_response("cancel")
        alert.set_close_response("cancel")
        alert.connect(
            "response",
            lambda dialog, response, target=profile: self._finish_test_confirmation(
                dialog, response, target
            ),
        )
        self._track_dialog(alert)
        alert.present(self)

    def _finish_test_confirmation(
        self,
        dialog: Adw.AlertDialog,
        response: str,
        profile: dict[str, Any],
    ) -> None:
        dialog.close()
        if response == "test":
            self._start_profile_test(profile)

    def _start_profile_test(self, profile: dict[str, Any]) -> None:
        name = str(profile.get("name", ""))
        if not name or name in self._testing_profiles:
            return
        self._testing_profiles.add(name)
        timeout_s = max(float(profile.get("timeout_s", 30.0)), 1.0)
        self._toast(f"Testing profile {name!r}…")

        def worker() -> None:
            result: dict[str, Any] | None = None
            error: str | None = None
            try:
                result = self.backend.test_profile(name, timeout_s=timeout_s)
            except Exception as exc:  # Keep the GTK thread responsive on any failure.
                error = str(exc)
            GLib.idle_add(self._finish_profile_test, name, result, error)

        threading.Thread(
            target=worker,
            name=f"profile-test-{name}",
            daemon=True,
        ).start()

    def _finish_profile_test(
        self,
        name: str,
        result: dict[str, Any] | None,
        error: str | None,
    ) -> bool:
        self._testing_profiles.discard(name)
        if error:
            self._show_error("Profile test failed", error)
            return False
        if result is None:
            self._show_error(
                "Profile test failed", "The test did not return a result."
            )
            return False
        transcript = str(result.get("transcript", ""))
        elapsed_ms = result.get("elapsed_ms", "?")
        body = (
            f"Provider: {result.get('provider', '')}\n"
            f"Model: {result.get('model', '')}\n"
            f"Response time: {elapsed_ms} ms\n\n"
            f"Transcript:\n{transcript}\n\n"
            "Nothing was inserted into any application."
        )
        self._show_message(f"Profile test passed: {name}", body)
        return False

    def _build_tokens_group(self) -> Adw.PreferencesGroup:
        assert self.profiles_data is not None
        group = Adw.PreferencesGroup()
        group.set_title("API Tokens")
        description = (
            "Add as many named API tokens as you need. Profiles choose a token "
            "by name; tokens are stored in GNOME Keyring and never displayed."
        )
        if self.profiles_data.get("environment_override"):
            description += (
                " ZHYN_VOICE_API_KEY is set and overrides stored tokens at "
                "runtime."
            )
        group.set_description(description)

        add_button = Gtk.Button.new_with_label("Add Token")
        add_button.set_tooltip_text("Add a named API token")
        add_button.add_css_class("flat")
        add_button.connect(
            "clicked", lambda _button: self._open_add_token_dialog()
        )
        group.set_header_suffix(add_button)

        credentials = self._credentials()
        if not credentials:
            row = Adw.ActionRow()
            row.set_title("No API tokens")
            row.set_subtitle("Use Add Token to create one.")
            group.add(row)
            return group

        for credential_entry in credentials:
            credential = str(credential_entry.get("id", "")).strip()
            if not credential:
                continue
            users = [
                str(user)
                for user in credential_entry.get("users", [])
                if str(user)
            ]
            stored = bool(credential_entry.get("stored"))

            row = Adw.ActionRow()
            row.set_title(credential)
            row.set_subtitle(
                "Used by: " + ", ".join(sorted(users))
                if users
                else "Not used by any profile"
            )

            if stored:
                status = Gtk.Label.new("Stored")
                status.add_css_class("dim-label")
            else:
                status = Gtk.Label.new("Missing")
                status.add_css_class("error")

            suffix = Gtk.Box(
                orientation=Gtk.Orientation.HORIZONTAL, spacing=8
            )
            suffix.append(status)
            token_button = Gtk.Button.new_with_label("Set Token…")
            token_button.set_tooltip_text(
                f"Set or replace the API token for credential {credential!r}"
            )
            source = "keyring" if stored else "missing"
            token_button.connect(
                "clicked",
                lambda _button, credential_id=credential, source_value=source: (
                    self._open_token_dialog(credential_id, source_value)
                ),
            )
            suffix.append(token_button)
            if not users:
                remove_button = Gtk.Button.new_from_icon_name(
                    "user-trash-symbolic"
                )
                remove_button.set_tooltip_text("Remove unused API token")
                remove_button.add_css_class("flat")
                remove_button.connect(
                    "clicked",
                    lambda _button, credential_id=credential: (
                        self._confirm_remove_token(credential_id)
                    ),
                )
                suffix.append(remove_button)
            row.add_suffix(suffix)
            group.add(row)

        return group

    def _build_environment_group(self) -> Adw.PreferencesGroup:
        group = Adw.PreferencesGroup()
        group.set_title("Environment")
        row = Adw.ActionRow()
        row.set_title("ZHYN_VOICE_API_KEY is set")
        row.set_subtitle(
            "This environment override takes precedence over stored API tokens "
            "for processes that inherit it."
        )
        group.add(row)
        return group

    def _activate_profile(self, name: str) -> None:
        try:
            self.backend.use_profile(name)
        except BackendError as error:
            self._show_error("Could not activate profile", str(error))
            return
        self._reload(
            toast=f"Active profile is now {name!r}. Restart IBus to apply."
        )

    def _confirm_remove_profile(self, profile: dict[str, Any]) -> None:
        name = str(profile.get("name", ""))
        if profile.get("active"):
            self._show_error(
                "Cannot remove active profile",
                f"Profile {name!r} is active. Activate another profile first.",
            )
            return

        alert = Adw.AlertDialog.new(
            f"Remove profile {name!r}?",
            "The profile will be removed from the configuration. Its credential "
            "and any stored API token remain in GNOME Keyring.",
        )
        alert.add_response("cancel", "Cancel")
        alert.add_response("remove", "Remove")
        alert.set_response_appearance(
            "remove", Adw.ResponseAppearance.DESTRUCTIVE
        )
        alert.set_default_response("cancel")
        alert.set_close_response("cancel")
        alert.connect(
            "response",
            lambda dialog, response, profile_name=name: self._finish_remove_profile(
                dialog, response, profile_name
            ),
        )
        self._track_dialog(alert)
        alert.present(self)

    def _finish_remove_profile(
        self, dialog: Adw.AlertDialog, response: str, name: str
    ) -> None:
        dialog.close()
        if response != "remove":
            return
        try:
            self.backend.remove_profile(name)
        except BackendError as error:
            self._show_error("Could not remove profile", str(error))
            return
        self._reload(toast=f"Removed profile {name!r}.")

    def _confirm_remove_token(self, credential: str) -> None:
        alert = Adw.AlertDialog.new(
            f"Remove API token {credential!r}?",
            "The token will be removed from GNOME Keyring. No profile currently "
            "uses it.",
        )
        alert.add_response("cancel", "Cancel")
        alert.add_response("remove", "Remove")
        alert.set_response_appearance(
            "remove", Adw.ResponseAppearance.DESTRUCTIVE
        )
        alert.set_default_response("cancel")
        alert.set_close_response("cancel")
        alert.connect(
            "response",
            lambda dialog, response, credential_id=credential: (
                self._finish_remove_token(dialog, response, credential_id)
            ),
        )
        self._track_dialog(alert)
        alert.present(self)

    def _finish_remove_token(
        self, dialog: Adw.AlertDialog, response: str, credential: str
    ) -> None:
        dialog.close()
        if response != "remove":
            return
        try:
            self.backend.remove_token(credential)
        except BackendError as error:
            self._show_error("Could not remove API token", str(error))
            return
        self._reload(toast=f"Removed API token {credential!r}.")

    def _audio_source_choices(
        self, configured: str
    ) -> tuple[list[str], list[str]]:
        data = self.audio_sources_data or {}
        raw_sources = [
            source
            for source in data.get("sources", [])
            if isinstance(source, dict) and str(source.get("name", "")).strip()
        ]
        default_source = str(data.get("default_source") or "")
        default_description = ""
        for source in raw_sources:
            if str(source.get("name", "")) == default_source:
                default_description = str(
                    source.get("description") or source.get("name") or ""
                ).strip()
                break

        choices = ["System default"]
        if default_description:
            choices[0] = f"System default ({default_description})"
        ids = [""]

        labeled_sources: list[tuple[str, str]] = []
        for source in raw_sources:
            name = str(source.get("name", ""))
            label = str(source.get("description") or name).strip() or name
            if source.get("is_default"):
                label += " (current default)"
            labeled_sources.append((label, name))
        label_counts: dict[str, int] = {}
        for label, _name in labeled_sources:
            label_counts[label] = label_counts.get(label, 0) + 1
        for label, name in labeled_sources:
            if label_counts[label] > 1:
                label = f"{label} ({name})"
            choices.append(label)
            ids.append(name)

        if configured and configured not in ids:
            choices.append(f"{configured} (saved; not currently available)")
            ids.append(configured)
        return choices, ids

    def _build_audio_group(self) -> Adw.PreferencesGroup:
        audio = (self.settings_data or {}).get("audio", {})
        group = Adw.PreferencesGroup()
        group.set_title("Audio")
        group.set_description(
            "Choose the microphone and speech-detection thresholds. Changes "
            "are read by the engine after Restart IBus. The engine log records "
            "the configured and effective microphone on each recording."
        )
        if self.audio_sources_error:
            error_row = Adw.ActionRow()
            error_row.set_title("Could not list microphones")
            error_row.set_subtitle(self.audio_sources_error)
            error_row.set_subtitle_selectable(True)
            group.add(error_row)

        configured = str(audio.get("source", ""))
        choices, source_ids = self._audio_source_choices(configured)
        device_row = Adw.ComboRow()
        device_row.set_title("Microphone")
        device_row.set_subtitle(
            "System default follows the current PulseAudio/PipeWire input."
        )
        device_row.set_model(Gtk.StringList.new(choices))
        device_row.set_selected(
            source_ids.index(configured) if configured in source_ids else 0
        )
        group.add(device_row)

        threshold_row = Adw.SpinRow.new_with_range(-100.0, 0.0, 1.0)
        threshold_row.set_title("Silence threshold (dBFS)")
        threshold_row.set_subtitle(
            "Frames at or above this level count as speech; -65 is the default."
        )
        threshold_row.set_digits(0)
        threshold_row.set_numeric(True)
        threshold_row.set_value(float(audio.get("silence_threshold_db", -65.0)))
        group.add(threshold_row)

        min_speech_row = Adw.SpinRow.new_with_range(50.0, 10_000.0, 10.0)
        min_speech_row.set_title("Minimum speech (ms)")
        min_speech_row.set_subtitle("Reject clips containing less speech than this.")
        min_speech_row.set_digits(0)
        min_speech_row.set_numeric(True)
        min_speech_row.set_value(float(audio.get("min_speech_ms", 300)))
        group.add(min_speech_row)

        max_recording_row = Adw.SpinRow.new_with_range(1.0, 600.0, 1.0)
        max_recording_row.set_title("Maximum recording (seconds)")
        max_recording_row.set_subtitle("Upper bound for one utterance.")
        max_recording_row.set_digits(0)
        max_recording_row.set_numeric(True)
        max_recording_row.set_value(float(audio.get("max_recording_s", 120)))
        group.add(max_recording_row)

        apply_row = Adw.ActionRow()
        apply_row.set_title("Apply audio settings")
        apply_row.set_subtitle("Restart IBus to use a new device or threshold.")
        apply_button = Gtk.Button.new_with_label("Save")
        apply_button.add_css_class("suggested-action")
        apply_button.connect(
            "clicked",
            lambda _button: self._save_audio_settings(
                device_row,
                source_ids,
                threshold_row,
                min_speech_row,
                max_recording_row,
            ),
        )
        apply_row.add_suffix(apply_button)
        group.add(apply_row)
        return group

    def _save_audio_settings(
        self,
        device_row: Adw.ComboRow,
        source_ids: list[str],
        threshold_row: Adw.SpinRow,
        min_speech_row: Adw.SpinRow,
        max_recording_row: Adw.SpinRow,
    ) -> None:
        selected = device_row.get_selected()
        if selected < 0 or selected >= len(source_ids):
            self._show_error("Could not save audio settings", "Select a microphone.")
            return
        try:
            self.backend.set_audio(
                source=source_ids[selected],
                silence_threshold_db=float(threshold_row.get_value()),
                min_speech_ms=int(round(min_speech_row.get_value())),
                max_recording_s=int(round(max_recording_row.get_value())),
            )
        except BackendError as error:
            self._show_error("Could not save audio settings", str(error))
            return
        self._reload(
            toast="Audio settings updated. Restart IBus to apply."
        )

    def _build_trigger_group(self) -> Adw.PreferencesGroup:
        trigger = (self.settings_data or {}).get("trigger", {})
        mode_value = str(trigger.get("mode", "hold"))
        key_value = str(trigger.get("key", "F9"))

        group = Adw.PreferencesGroup()
        group.set_title("Trigger")
        group.set_description(
            "The trigger key works while Zhyn Voice is the active input source. "
            "Restart IBus to apply changes."
        )

        mode_values = [value for value, _label in TRIGGER_MODES]
        mode_row = Adw.ComboRow()
        mode_row.set_title("Trigger mode")
        mode_row.set_model(
            Gtk.StringList.new([label for _value, label in TRIGGER_MODES])
        )
        mode_row.set_selected(
            mode_values.index(mode_value) if mode_value in mode_values else 0
        )
        mode_row.connect(
            "notify::selected", self._on_trigger_mode_changed
        )
        group.add(mode_row)

        key_row = Adw.ComboRow()
        key_row.set_title("Trigger key")
        key_row.set_model(Gtk.StringList.new(list(TRIGGER_KEYS)))
        key_row.set_selected(
            TRIGGER_KEYS.index(key_value) if key_value in TRIGGER_KEYS else 8
        )
        key_row.connect("notify::selected", self._on_trigger_key_changed)
        group.add(key_row)
        return group

    def _on_trigger_mode_changed(
        self, combo: Adw.ComboRow, _pspec: Any
    ) -> None:
        if self._updating_trigger:
            return
        selected = combo.get_selected()
        if selected < 0 or selected >= len(TRIGGER_MODES):
            return
        previous = str(
            (self.settings_data or {}).get("trigger", {}).get("mode", "hold")
        )
        mode = TRIGGER_MODES[selected][0]
        try:
            self.backend.set_trigger_mode(mode)
        except BackendError as error:
            self._updating_trigger = True
            try:
                values = [value for value, _label in TRIGGER_MODES]
                combo.set_selected(
                    values.index(previous) if previous in values else 0
                )
            finally:
                self._updating_trigger = False
            self._show_error("Could not update trigger mode", str(error))
            return
        if self.settings_data is not None:
            self.settings_data["trigger"]["mode"] = mode
        self._toast("Trigger updated. Restart IBus to apply.")

    def _on_trigger_key_changed(
        self, combo: Adw.ComboRow, _pspec: Any
    ) -> None:
        if self._updating_trigger:
            return
        selected = combo.get_selected()
        if selected < 0 or selected >= len(TRIGGER_KEYS):
            return
        previous = str(
            (self.settings_data or {}).get("trigger", {}).get("key", "F9")
        )
        key = TRIGGER_KEYS[selected]
        try:
            self.backend.set_trigger_key(key)
        except BackendError as error:
            self._updating_trigger = True
            try:
                combo.set_selected(
                    TRIGGER_KEYS.index(previous) if previous in TRIGGER_KEYS else 8
                )
            finally:
                self._updating_trigger = False
            self._show_error("Could not update trigger key", str(error))
            return
        if self.settings_data is not None:
            self.settings_data["trigger"]["key"] = key
        self._toast("Trigger updated. Restart IBus to apply.")

    def _rebuild_dictation_page(self) -> None:
        clear_container(self._dictation_box)
        if not self.settings_data:
            return

        self._dictation_box.append(self._build_audio_group())
        self._dictation_box.append(self._build_trigger_group())
        feedback = self.settings_data.get("feedback", {})
        group = Adw.PreferencesGroup()
        group.set_title("Feedback")
        group.set_description(
            "These cues are read by the engine when it starts."
        )
        for key, title, subtitle in FEEDBACK_ROWS:
            row = Adw.SwitchRow()
            row.set_title(title)
            row.set_subtitle(subtitle)
            row.set_active(bool(feedback.get(key, True)))
            row.connect("notify::active", self._on_feedback_toggled, key)
            group.add(row)
        self._dictation_box.append(group)
        self._dictation_box.append(self._build_engine_group())

    def _on_feedback_toggled(
        self, row: Adw.SwitchRow, _pspec: Any, key: str
    ) -> None:
        if self._updating_feedback:
            return
        value = row.get_active()
        try:
            self.backend.set_feedback(key, value)
        except BackendError as error:
            self._updating_feedback = True
            try:
                row.set_active(not value)
            finally:
                self._updating_feedback = False
            self._show_error("Could not update feedback", str(error))
            return
        if self.settings_data is not None:
            self.settings_data["feedback"][key] = value
        self._toast("Feedback updated. Restart IBus to apply.")

    def _rebuild_diagnostics_page(self) -> None:
        clear_container(self._diagnostics_box)
        if not self.settings_data:
            return
        self._diagnostics_box.append(self._build_debug_group())
        self._diagnostics_box.append(self._build_diagnostic_storage_group())

    def _build_debug_group(self) -> Adw.PreferencesGroup:
        debug = (self.settings_data or {}).get("debug", {})
        log_level = str(debug.get("log_level", "info"))
        level_values = [value for value, _label in LOG_LEVELS]

        group = Adw.PreferencesGroup()
        group.set_title("Debug logging")
        group.set_description(
            "Diagnostics are opt-in and can contain sensitive speech or "
            "transcript text. The engine reads these settings when it starts."
        )

        level_row = Adw.ComboRow()
        level_row.set_title("Engine log level")
        level_row.set_subtitle(
            "Controls normal engine event detail. Errors are always included "
            "at the Errors only level."
        )
        level_row.set_model(
            Gtk.StringList.new([label for _value, label in LOG_LEVELS])
        )
        level_row.set_selected(
            level_values.index(log_level) if log_level in level_values else 1
        )
        level_row.connect("notify::selected", self._on_log_level_changed)
        group.add(level_row)

        save_audio_row = Adw.SwitchRow()
        save_audio_row.set_title("Save captured audio")
        save_audio_row.set_subtitle(
            "Write raw and gated WAV clips under the debug audio directory. "
            "These files contain speech."
        )
        save_audio_row.set_active(bool(debug.get("save_audio", False)))
        save_audio_row.connect(
            "notify::active", self._on_debug_toggled, "save_audio"
        )
        group.add(save_audio_row)

        transcript_row = Adw.SwitchRow()
        transcript_row.set_title("Log transcript text")
        transcript_row.set_subtitle(
            "Include returned transcript text in the engine log. Sensitive; "
            "independent of the engine log level."
        )
        transcript_row.set_active(bool(debug.get("log_transcripts", False)))
        transcript_row.connect(
            "notify::active", self._on_debug_toggled, "log_transcripts"
        )
        group.add(transcript_row)
        return group

    def _on_debug_toggled(
        self, row: Adw.SwitchRow, _pspec: Any, key: str
    ) -> None:
        if self._updating_debug:
            return
        value = row.get_active()
        try:
            self.backend.set_debug_flag(key, value)
        except BackendError as error:
            self._updating_debug = True
            try:
                row.set_active(not value)
            finally:
                self._updating_debug = False
            self._show_error("Could not update debug settings", str(error))
            return
        if self.settings_data is not None:
            self.settings_data["debug"][key] = value
        self._toast("Debug settings updated. Restart IBus to apply.")

    def _on_log_level_changed(
        self, combo: Adw.ComboRow, _pspec: Any
    ) -> None:
        if self._updating_debug:
            return
        selected = combo.get_selected()
        if selected < 0 or selected >= len(LOG_LEVELS):
            return
        previous = str(
            (self.settings_data or {}).get("debug", {}).get("log_level", "info")
        )
        level = LOG_LEVELS[selected][0]
        try:
            self.backend.set_log_level(level)
        except BackendError as error:
            self._updating_debug = True
            try:
                values = [value for value, _label in LOG_LEVELS]
                combo.set_selected(
                    values.index(previous) if previous in values else 1
                )
            finally:
                self._updating_debug = False
            self._show_error("Could not update log level", str(error))
            return
        if self.settings_data is not None:
            self.settings_data["debug"]["log_level"] = level
        self._toast("Log level updated. Restart IBus to apply.")

    def _build_diagnostic_storage_group(self) -> Adw.PreferencesGroup:
        data = self.logs_data or {}
        group = Adw.PreferencesGroup()
        group.set_title("Diagnostic files")
        maximum = format_bytes(data.get("max_log_bytes", 1024 * 1024))
        group.set_description(
            f"The engine log rotates at {maximum} and keeps one previous file. "
            "Clearing files does not reset settings or API tokens."
        )

        if self.logs_error:
            row = Adw.ActionRow()
            row.set_title("Could not read diagnostic storage")
            row.set_subtitle(self.logs_error)
            row.set_subtitle_selectable(True)
            group.add(row)
            return group

        def path_row(
            title: str, path_value: Any, suffix_text: str | None = None
        ) -> Adw.ActionRow:
            row = Adw.ActionRow()
            row.set_title(title)
            path = str(path_value) if path_value else ""
            row.set_subtitle(path or "Unavailable")
            row.set_subtitle_selectable(True)
            if suffix_text:
                row.add_suffix(Gtk.Label.new(suffix_text))
            return row

        group.add(
            path_row(
                "Engine log",
                data.get("log_path"),
                format_bytes(data.get("log_size_bytes", 0)),
            )
        )
        if data.get("rotated_log_path"):
            group.add(
                path_row(
                    "Previous engine log",
                    data.get("rotated_log_path"),
                    format_bytes(data.get("rotated_log_size_bytes", 0)),
                )
            )
        if data.get("debug_audio_dir"):
            audio_count = int(data.get("debug_audio_file_count", 0))
            group.add(
                path_row(
                    "Debug audio",
                    data.get("debug_audio_dir"),
                    f"{audio_count} file(s), "
                    f"{format_bytes(data.get('debug_audio_size_bytes', 0))}",
                )
            )

        clear_logs_row = Adw.ActionRow()
        clear_logs_row.set_title("Clear engine log")
        clear_logs_row.set_subtitle(
            "Remove the current log and its retained previous file."
        )
        clear_logs_button = Gtk.Button.new_with_label("Clear")
        clear_logs_button.set_tooltip_text("Clear engine log files")
        clear_logs_button.connect(
            "clicked", lambda _button: self._confirm_clear_logs()
        )
        clear_logs_row.add_suffix(clear_logs_button)
        group.add(clear_logs_row)

        clear_audio_row = Adw.ActionRow()
        clear_audio_row.set_title("Clear debug audio")
        clear_audio_row.set_subtitle(
            "Remove saved WAV capture files. This does not affect settings."
        )
        clear_audio_button = Gtk.Button.new_with_label("Clear")
        clear_audio_button.set_tooltip_text("Remove saved debug WAV files")
        audio_count = int(data.get("debug_audio_file_count", 0))
        clear_audio_button.set_sensitive(audio_count > 0)
        clear_audio_button.connect(
            "clicked", lambda _button: self._confirm_clear_debug_audio()
        )
        clear_audio_row.add_suffix(clear_audio_button)
        group.add(clear_audio_row)
        return group

    def _confirm_clear_logs(self) -> None:
        alert = Adw.AlertDialog.new(
            "Clear engine logs?",
            "This removes the current engine log and its retained previous "
            "file. Configuration and API tokens are not changed.",
        )
        alert.add_response("cancel", "Cancel")
        alert.add_response("clear", "Clear")
        alert.set_response_appearance(
            "clear", Adw.ResponseAppearance.DESTRUCTIVE
        )
        alert.set_default_response("cancel")
        alert.set_close_response("cancel")
        alert.connect(
            "response",
            lambda dialog, response: self._finish_clear_logs(dialog, response),
        )
        self._track_dialog(alert)
        alert.present(self)

    def _finish_clear_logs(
        self, dialog: Adw.AlertDialog, response: str
    ) -> None:
        dialog.close()
        if response != "clear":
            return
        try:
            self.backend.clear_logs()
        except BackendError as error:
            self._show_error("Could not clear engine logs", str(error))
            return
        self._reload(toast="Engine logs cleared.")

    def _confirm_clear_debug_audio(self) -> None:
        alert = Adw.AlertDialog.new(
            "Clear debug audio?",
            "This removes all saved debug WAV capture files. Configuration, "
            "API tokens, and the engine log are not changed.",
        )
        alert.add_response("cancel", "Cancel")
        alert.add_response("clear", "Clear")
        alert.set_response_appearance(
            "clear", Adw.ResponseAppearance.DESTRUCTIVE
        )
        alert.set_default_response("cancel")
        alert.set_close_response("cancel")
        alert.connect(
            "response",
            lambda dialog, response: self._finish_clear_debug_audio(
                dialog, response
            ),
        )
        self._track_dialog(alert)
        alert.present(self)

    def _finish_clear_debug_audio(
        self, dialog: Adw.AlertDialog, response: str
    ) -> None:
        dialog.close()
        if response != "clear":
            return
        try:
            self.backend.clear_debug_audio()
        except BackendError as error:
            self._show_error("Could not clear debug audio", str(error))
            return
        self._reload(toast="Debug audio removed.")

    def _create_form_dialog(
        self, title: str, width: int, height: int
    ) -> tuple[Adw.Dialog, Gtk.Label, Gtk.Button, Gtk.Box]:
        dialog = Adw.Dialog()
        dialog.set_title(title)
        dialog.set_content_width(width)
        dialog.set_content_height(height)

        toolbar = Adw.ToolbarView()
        header = Adw.HeaderBar()
        header.set_show_start_title_buttons(False)
        header.set_show_end_title_buttons(False)
        header.set_title_widget(Adw.WindowTitle.new(title, ""))

        cancel = Gtk.Button.new_with_label("Cancel")
        save = Gtk.Button.new_with_label("Save")
        save.add_css_class("suggested-action")
        save.set_receives_default(True)
        header.pack_start(cancel)
        header.pack_end(save)
        toolbar.add_top_bar(header)

        form = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=18)
        form.set_margin_top(18)
        form.set_margin_bottom(18)
        form.set_margin_start(12)
        form.set_margin_end(12)

        error_label = Gtk.Label()
        error_label.set_wrap(True)
        error_label.set_xalign(0.0)
        error_label.set_halign(Gtk.Align.START)
        error_label.add_css_class("error")
        error_label.set_visible(False)
        form.append(error_label)

        scrolled = Gtk.ScrolledWindow()
        scrolled.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        scrolled.set_vexpand(True)
        scrolled.set_child(form)
        toolbar.set_content(scrolled)
        dialog.set_child(toolbar)
        cancel.connect("clicked", lambda _button: dialog.close())

        return dialog, error_label, save, form

    def _open_profile_dialog(
        self, profile: dict[str, Any] | None
    ) -> Adw.Dialog | None:
        adapters = [
            adapter
            for adapter in self._adapters()
            if str(adapter.get("id", ""))
        ]
        if not adapters:
            self._show_error(
                "Could not edit profiles",
                "The CLI did not report any supported STT adapters.",
            )
            return None
        adapter_ids = [str(adapter["id"]) for adapter in adapters]
        adapter_labels = [
            self._adapter_field(adapter, "label") or str(adapter["id"])
            for adapter in adapters
        ]

        credential_ids = [
            credential_id
            for credential_id in (
                str(entry.get("id", ""))
                for entry in self._credentials()
            )
            if credential_id
        ]
        if not credential_ids:
            self._show_error(
                "Could not edit profiles",
                "Add at least one API token in the API Tokens section first.",
            )
            return None

        is_new = profile is None
        if is_new:
            initial_adapter = adapters[0]
            default_credential = self._adapter_field(
                initial_adapter, "default_credential"
            )
            selected_credential = (
                default_credential if default_credential in credential_ids else ""
            )
            values: dict[str, Any] = {
                "name": "",
                "adapter": str(initial_adapter["id"]),
                "provider": self._adapter_field(
                    initial_adapter, "default_provider"
                ),
                "base_url": self._adapter_field(
                    initial_adapter, "default_base_url"
                ),
                "model": self._adapter_field(initial_adapter, "default_model"),
                "language": "auto",
                "credential": selected_credential,
                "timeout_s": 30.0,
            }
        else:
            assert profile is not None
            values = dict(profile)
            values["language"] = str(profile.get("language", "auto") or "auto")
            current_adapter = str(profile.get("adapter", ""))
            if current_adapter not in adapter_ids:
                self._show_error(
                    "Could not edit profile",
                    f"Profile uses unknown adapter {current_adapter!r}.",
                )
                return None
            profile_credential = str(profile.get("credential", ""))
            if profile_credential and profile_credential not in credential_ids:
                credential_ids.append(profile_credential)

        original_adapter_id = (
            str(profile.get("adapter", "")) if profile is not None else None
        )
        try:
            current_adapter_index = adapter_ids.index(
                str(values.get("adapter", ""))
            )
        except ValueError:
            current_adapter_index = 0
        credential_choices = ["Select an API token…", *credential_ids]

        title = "Add Profile" if is_new else "Edit Profile"
        dialog, error_label, save, form = self._create_form_dialog(
            title, 560, 640
        )

        warning_label = Gtk.Label()
        warning_label.set_wrap(True)
        warning_label.set_xalign(0.0)
        warning_label.add_css_class("warning")
        warning_label.set_visible(False)
        form.append(warning_label)

        group = Adw.PreferencesGroup()
        group.set_title("Profile")
        group.set_description(
            "Provider is a name you choose for the platform serving the model, "
            "for example OpenRouter, Official Qwen, or Microsoft. The request "
            "adapter controls how requests are sent; Base URL and Model ID "
            "identify the actual STT service. Profiles choose an API token by "
            "name; add or manage tokens in the API Tokens section."
        )

        name_row = Adw.EntryRow()
        name_row.set_title("Profile name")
        name_row.set_text(str(values.get("name", "")))
        name_row.set_show_apply_button(False)
        if not is_new:
            name_row.set_editable(False)
            name_row.set_tooltip_text(
                "Profile names cannot be changed. Add a new profile instead."
            )
        group.add(name_row)

        adapter_row = Adw.ComboRow()
        adapter_row.set_title("Request adapter")
        adapter_row.set_model(Gtk.StringList.new(adapter_labels))
        adapter_row.set_selected(current_adapter_index)
        adapter_row.set_tooltip_text(
            "Choose how requests are sent. Provider name remains a separate "
            "descriptive label."
        )
        group.add(adapter_row)

        provider_row = Adw.EntryRow()
        provider_row.set_title("Provider name")
        provider_row.set_text(str(values.get("provider", "")))
        provider_row.set_tooltip_text(
            "A name for the platform serving the model. It is stored with this "
            "profile; the Base URL and Model select the actual STT service."
        )
        provider_row.set_show_apply_button(False)
        group.add(provider_row)

        base_url_row = Adw.EntryRow()
        base_url_row.set_title("Base URL")
        base_url_row.set_text(str(values.get("base_url", "")))
        base_url_row.set_tooltip_text(
            "Base URL for the selected request adapter. The adapter appends "
            "/audio/transcriptions. HTTPS is required, except for loopback test "
            "endpoints."
        )
        base_url_row.set_show_apply_button(False)
        group.add(base_url_row)

        model_row = Adw.EntryRow()
        model_row.set_title("Model ID")
        model_row.set_text(str(values.get("model", "")))
        model_row.set_tooltip_text(
            "STT model identifier for the endpoint, for example "
            "qwen/qwen3-asr-1.7b, microsoft/mai-transcribe-2.5, or a "
            "provider-specific model."
        )
        model_row.set_show_apply_button(False)
        group.add(model_row)

        language_row = Adw.EntryRow()
        language_row.set_title("Language (auto or code)")
        language_row.set_text(str(values.get("language", "auto")))
        language_row.set_tooltip_text(
            "Use auto, or a code such as yue, zh, en, or ja."
        )
        language_row.set_show_apply_button(False)
        group.add(language_row)

        credential_row = Adw.ComboRow()
        credential_row.set_title("API token")
        credential_row.set_model(Gtk.StringList.new(credential_choices))
        selected_credential = str(values.get("credential", ""))
        credential_index = (
            credential_ids.index(selected_credential) + 1
            if selected_credential in credential_ids
            else 0
        )
        credential_row.set_selected(credential_index)
        credential_row.set_tooltip_text(
            "Choose an API token defined in the API Tokens section. Several "
            "profiles may use the same token."
        )
        group.add(credential_row)

        timeout_row = Adw.SpinRow.new_with_range(1.0, 600.0, 1.0)
        timeout_row.set_title("Timeout (seconds)")
        timeout_row.set_digits(0)
        timeout_row.set_numeric(True)
        timeout_row.set_value(float(values.get("timeout_s", 30.0)))
        group.add(timeout_row)
        form.append(group)

        active_adapter_index = current_adapter_index

        def on_adapter_changed(*_args: Any) -> None:
            nonlocal active_adapter_index
            selected = adapter_row.get_selected()
            if selected < 0 or selected >= len(adapters):
                return
            old_adapter = adapters[active_adapter_index]
            new_adapter = adapters[selected]
            new_adapter_id = adapter_ids[selected]
            active_adapter_index = selected

            if is_new:
                old_provider = self._adapter_field(
                    old_adapter, "default_provider"
                )
                if provider_row.get_text().strip() == old_provider:
                    provider_row.set_text(
                        self._adapter_field(new_adapter, "default_provider")
                    )
                old_base_url = self._adapter_field(
                    old_adapter, "default_base_url"
                )
                if base_url_row.get_text().strip() == old_base_url:
                    base_url_row.set_text(
                        self._adapter_field(new_adapter, "default_base_url")
                    )
                old_model = self._adapter_field(old_adapter, "default_model")
                if model_row.get_text().strip() == old_model:
                    model_row.set_text(
                        self._adapter_field(new_adapter, "default_model")
                    )

                old_credential = self._adapter_field(
                    old_adapter, "default_credential"
                )
                current_index = credential_row.get_selected()
                current_credential = (
                    credential_ids[current_index - 1]
                    if 1 <= current_index <= len(credential_ids)
                    else ""
                )
                if current_index == 0 or current_credential == old_credential:
                    new_credential = self._adapter_field(
                        new_adapter, "default_credential"
                    )
                    credential_row.set_selected(
                        credential_ids.index(new_credential) + 1
                        if new_credential in credential_ids
                        else 0
                    )
            elif original_adapter_id is not None:
                warning_label.set_text(
                    "Adapter changed. Base URL, Model ID, and API token were "
                    "kept; review them before saving."
                )
                warning_label.set_visible(
                    new_adapter_id != original_adapter_id
                )

        adapter_row.connect("notify::selected", on_adapter_changed)

        def show_form_error(message: str) -> None:
            error_label.set_text(message)
            error_label.set_visible(True)

        def on_save(_button: Gtk.Button) -> None:
            error_label.set_visible(False)

            name = (
                str(values.get("name", ""))
                if not is_new
                else name_row.get_text().strip()
            )
            provider_name = provider_row.get_text().strip()
            base_url = base_url_row.get_text().strip()
            model = model_row.get_text().strip()
            language = language_row.get_text().strip() or "auto"
            adapter_index = adapter_row.get_selected()
            credential_index = credential_row.get_selected()
            timeout_s = float(timeout_row.get_value())

            if not name:
                show_form_error("Profile name is required.")
                return
            if not provider_name:
                show_form_error("Provider name is required.")
                return
            if not base_url:
                show_form_error("Base URL is required.")
                return
            if not model:
                show_form_error("Model is required.")
                return
            if adapter_index < 0 or adapter_index >= len(adapter_ids):
                show_form_error("Select a request adapter.")
                return
            if credential_index <= 0 or credential_index > len(credential_ids):
                show_form_error(
                    "Select an API token (add one in the API Tokens section "
                    "first)."
                )
                return
            adapter = adapter_ids[adapter_index]
            credential = credential_ids[credential_index - 1]

            fields = {
                "adapter": adapter,
                "provider": provider_name,
                "base_url": base_url,
                "model": model,
                "language": language,
                "credential": credential,
                "timeout_s": timeout_s,
            }
            try:
                if is_new:
                    self.backend.add_profile(name, fields)
                else:
                    self.backend.edit_profile(name, fields)
            except BackendError as error:
                show_form_error(str(error))
                return

            dialog.close()
            if is_new:
                toast = f"Added profile {name!r}."
            elif profile and profile.get("active"):
                toast = f"Updated profile {name!r}. Restart IBus to apply."
            else:
                toast = f"Updated profile {name!r}."
            self._reload(toast=toast)

        save.connect("clicked", on_save)
        dialog.present(self)
        self._track_dialog(dialog)
        return dialog

    def _open_add_token_dialog(self) -> Adw.Dialog:
        dialog, error_label, save, form = self._create_form_dialog(
            "Add API Token", 480, 420
        )

        group = Adw.PreferencesGroup()
        group.set_title("New API token")
        group.set_description(
            "Choose a name for this token; profiles can then select it. The "
            "token value is stored in GNOME Keyring and never displayed."
        )

        name_row = Adw.EntryRow()
        name_row.set_title("Token name")
        name_row.set_tooltip_text(
            "Use letters, digits, '.', '_' and '-'. This name appears in each "
            "profile's API token selector."
        )
        name_row.set_show_apply_button(False)
        group.add(name_row)

        token_row = Adw.PasswordEntryRow()
        token_row.set_title("API token")
        token_row.set_show_apply_button(False)
        token_row.set_tooltip_text("The token is hidden while you type it.")
        group.add(token_row)
        form.append(group)

        def on_save(_button: Gtk.Button) -> None:
            error_label.set_visible(False)
            credential = name_row.get_text().strip()
            token = token_row.get_text()
            if not credential:
                error_label.set_text("Token name must not be empty.")
                error_label.set_visible(True)
                return
            if any(
                str(entry.get("id", "")) == credential
                for entry in self._credentials()
            ):
                error_label.set_text(
                    f"A token named {credential!r} already exists. Use Set "
                    "Token to replace it."
                )
                error_label.set_visible(True)
                return
            if not token.strip():
                error_label.set_text("API token must not be empty.")
                error_label.set_visible(True)
                return
            try:
                self.backend.set_token(credential, token)
            except BackendError as error:
                error_label.set_text(str(error))
                error_label.set_visible(True)
                return
            dialog.close()
            self._reload(
                toast=f"API token stored for credential {credential!r}. "
                "Restart IBus to apply."
            )

        save.connect("clicked", on_save)
        dialog.present(self)
        self._track_dialog(dialog)
        return dialog

    def _open_token_dialog(self, credential: str, source: str) -> Adw.Dialog:
        dialog, error_label, save, form = self._create_form_dialog(
            "Set API Token", 480, 380
        )

        group = Adw.PreferencesGroup()
        group.set_title("Credential")
        environment_note = ""
        if self.profiles_data and self.profiles_data.get("environment_override"):
            environment_note = (
                " ZHYN_VOICE_API_KEY is set in this environment and takes "
                "precedence over the stored token."
            )
        group.set_description(
            "The token is stored in GNOME Keyring and never displayed by this "
            "application." + environment_note
        )

        credential_row = Adw.ActionRow()
        credential_row.set_title(credential)
        if source == "environment":
            credential_row.set_subtitle(
                "ZHYN_VOICE_API_KEY overrides stored tokens"
            )
        elif source == "keyring":
            credential_row.set_subtitle("Stored token present")
        else:
            credential_row.set_subtitle("No stored token")
        group.add(credential_row)

        token_row = Adw.PasswordEntryRow()
        token_row.set_title("API token")
        token_row.set_show_apply_button(False)
        token_row.set_tooltip_text("The token is hidden while you type it.")
        group.add(token_row)
        form.append(group)

        def on_save(_button: Gtk.Button) -> None:
            error_label.set_visible(False)
            token = token_row.get_text()
            if not token.strip():
                error_label.set_text("API token must not be empty.")
                error_label.set_visible(True)
                return
            try:
                self.backend.set_token(credential, token)
            except BackendError as error:
                error_label.set_text(str(error))
                error_label.set_visible(True)
                return
            dialog.close()
            self._reload(
                toast=f"API token stored for credential {credential!r}. "
                "Restart IBus to apply."
            )

        save.connect("clicked", on_save)
        dialog.present(self)
        self._track_dialog(dialog)
        return dialog


class SettingsApplication(Adw.Application):
    def __init__(self, *, smoke: bool = False) -> None:
        super().__init__(
            application_id=APP_ID,
            flags=Gio.ApplicationFlags.DEFAULT_FLAGS,
        )
        self.smoke = smoke
        self.smoke_failed = False
        self.window: SettingsWindow | None = None
        self.icon_theme_fallback: dict[str, Any] | None = None

    def do_activate(self) -> None:  # noqa: N802 - GApplication vfunc name
        if self.window is None:
            self.icon_theme_fallback = ensure_icon_theme()
            self.window = SettingsWindow(self, Backend())
        self.window.present()
        if self.smoke:
            GLib.timeout_add(800, self._finish_smoke)

    def _finish_smoke(self) -> bool:
        if self.window is None or self.window.load_failed:
            self.smoke_failed = True
            print("FAIL: settings window could not load its data", file=sys.stderr)
        else:
            count = len((self.window.profiles_data or {}).get("profiles", []))
            print(
                f"PASS: settings window loaded ({count} profile(s))",
                flush=True,
            )
        self.quit()
        return False


HELP = """\
zhyn-voice-ime-settings — Zhyn Voice Preferences

Usage:
  zhyn-voice-ime-settings

Opens the GTK4/libadwaita Preferences window for profiles, API tokens, guided
OpenRouter setup, audio devices, feedback, and diagnostics. The command-line
binary must be available as zhyn-voice-ime, or set ZHYN_VOICE_CLI to its path.

The window is normally opened from GNOME Settings or IBus. Use the
`zhyn-voice-ime` command for setup, diagnostics, and JSON output.
"""


def main(argv: list[str]) -> int:
    args = argv[1:]
    if "--help" in args or "-h" in args:
        print(HELP, end="")
        return 0

    smoke = "--smoke" in args
    GLib.set_prgname("zhyn-voice-ime-settings")
    GLib.set_application_name(APP_NAME)
    Gtk.Window.set_default_icon_name("zhyn-voice-ime")

    application = SettingsApplication(smoke=smoke)
    status = application.run([argv[0]])
    if application.smoke_failed:
        return 1
    return int(status or 0)


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))

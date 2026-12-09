# What is Dayana

**Dayana** is a personal AI agent you control by voice on your desktop. It is **always listening** waiting for **"Dayana"** or **"Dayana, are you there?"**, then processes the command and responds by voice.

- **Wake-word detection and reply voice (Piper):** 100% runs locally on your device.
- **Speech recognition (Whisper):** configurable — local, Groq, NVIDIA (gRPC Riva), or OpenRouter.
- **Manages desktop tasks:** commands, files, apps, music, browser, GitLab/GitHub, Claude Code sessions, notes, calendar, and Google Meet transcription.
- **Asks for approval** before any critical action (sudo, writing code, installing, deleting, Git changes, shutdown/restart/logout, sending email, uploading or sharing in Drive).
- **Interface:** main window (GTK4 + libadwaita) and a **floating island** visible at all times in the style of Agent Island (GNOME Shell extension on Wayland).
- **AI providers:** 7 supported, 3 active at a time with automatic fallback. Each user chooses which ones and in what order.

---

## Current Status by Operating System

| Operating System | Status | Details |
|------------------|--------|---------|
| **Linux (GNOME 48, Wayland)** | **Built in part: GNOME on Wayland; other desktops later** (KDE Plasma, Hyprland, XFCE and Cinnamon). Compiled from source | Daemon, island (GJS extension), window, voice, providers, approvals, Meet, Calendar, alerts. |
| **Windows 11** | **In development (phase W)** | Shared core; Slint window, island, `run_command` with barrier, UAC, system tray and basic `install.ps1`, under construction. No public installer yet. |
| **macOS** | **Planned** | After Windows and Linux. |

---

## Features and Status by OS

The table covers Linux, built in part: GNOME on Wayland; other desktops later. Windows is under construction: the status of each unit is in [PROGRESO-WINDOWS.md](../../PROGRESO-WINDOWS.md) and the [work board](../planes/tablero.md) (both in Spanish).

| Feature (RF) | Linux (GNOME) | Notes |
|---|---|---|
| **Voice** | | |
| "Dayana" / "Dayana, are you there?" wake-word | ✅ | Custom detector (MFCC+DTW) |
| Local / Groq / NVIDIA / OpenRouter Whisper | ✅ | Configurable in Settings; automatic local fallback |
| Reply voice (female Latin American Piper voice) | ✅ | Voice download with verified hash |
| **Interface** | | |
| Floating island (status, transcript, approvals, Meet, mute) | ✅ (GJS) | Always visible; configurable position (top/right/bottom/left) |
| Main window (conversation, history, notes, alerts, log, settings) | ✅ (GTK4) | Dark theme, violet accent `#A78BFA`, animated character (orb with arcs) |
| **AI Providers** | | |
| 7 providers (NVIDIA, OpenRouter, AI Studio, Vertex, OpenAI, Anthropic, Groq) | ✅ | 3 active max, configurable order, automatic fallback |
| **PC Actions** | | |
| Execute commands (`run_command`) | ✅ | Read-only list without approval; others need approval; `sudo` with own window |
| File management (search, read, create, move, organize, delete→trash) | ✅ | Delete requires approval; sensitive paths need confirmation to read |
| Change wallpaper | ✅ | `gsettings` in Linux |
| Open pages/searches in browser (Edge) | ✅ | Only opens; doesn't click or read content |
| Control music (MPRIS: play/pause/next/previous) | ✅ | Pauses when hearing "Dayana"; resumes only what it paused |
| GitLab (`glab`) / GitHub (`gh`) | ✅ | Changes require approval; `glab`/`gh` installed with authorization |
| Claude Code sessions (new, continue, pick previous) | ✅ | Opens in visible terminal (`gnome-terminal`) |
| Open/close apps | ✅ | Close doesn't need approval (unless >3 in 60s) |
| Write code to files | ✅ | Permission required first, shows diff |
| Install software | ✅ | Only with authorization, informing what |
| **Notes, Calendar, Meet** | | |
| Make notes (SQLite) | ✅ | Includes "about me" notes that load at conversation start |
| Transcribe Google Meet (from island only) | ✅ | Saves text to `~/Documentos/Reuniones`; audio discarded; Whisper local or remote |
| Meeting summary (tasks → notes) | ✅ | At end of transcription |
| Google Calendar (today's meetings, advance notices) | ✅ | OAuth connection; app in Production |
| Gmail (send, read, search, reply, drafts) | ✅ | Send/reply with approval (never by voice); drafts without approval |
| Google Drive (list, upload, download, move, rename, trash, share) | ✅ | Search and list need no approval; upload, share and trash always do; download = write file; move and rename only if the conversation is tainted |
| **Alerts and extras** | | |
| "Dayana, stop" (instant cutoff) | ✅ | Kills `pw-play`, releases HTTP, SIGTERM to child, approval→Cancelled |
| Mute listening (button on island + indicator) | ✅ | |
| Action log (what, when, if approved) | ✅ | Summary, no full output; never secrets |
| Text mode (type in window) | ✅ | RF-08.4 |
| Volume/microphone (up, down, mute) | ✅ | `wpctl` |
| Wi-Fi / Bluetooth | ✅ | With approval if conversation is tainted |
| Power/session (lock, suspend direct; shutdown/restart/logout→approval) | ✅ | |
| Clipboard (copy, read copied) | ✅ | Requires `wl-clipboard` in Linux |
| Screen view (capture by portal, send to provider with images) | ✅ | Requires user permission; image not saved |
| Proactive alerts (disk full, GitLab/GitHub pipelines, battery 30%/charger) | ✅ | Repos in Settings; visuals in island, spoken if in idle |
| **Claude Code Integration** | | |
| Open existing sessions | ✅ | Lists the 10 most recent, with first message and age |
| Resume previous session | ✅ | In a visible terminal |

**Legend:** ✅ = implemented on Linux with GNOME on Wayland; testing on real hardware is only partly done (see [PROGRESO-LINUX.md](../../PROGRESO-LINUX.md), in Spanish).

---

## How Activation Works

1. Always listening via PipeWire (`pw-record`)
2. 10-second ring buffer in RAM
3. Silero VAD detects speech presence
4. Custom MFCC+DTW wake-word detector checks for "Dayana"
5. If detected, activates Whisper for transcription
6. Response is sent via Piper TTS

**Audio before activation never leaves your device.** See [Privacy and Security](../guia/privacidad-y-seguridad.md) (in Spanish) for details.
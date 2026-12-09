# How to Use Dayana

---

## Wake Word

Dayana is **always listening** in the background. Activate it with either:

- **"Dayana"**
- **"Dayana, are you there?"**

> Detection is **always local** (MFCC + DTW against 1–8 reference recordings). Audio before activation **never leaves your device**.

After activating, Dayana **continues listening** while you speak. After her response, if there's a few seconds of silence, she goes back to waiting for the wake word (RF-03.3).

**Interrupt:** say **"Dayana, stop"** at any time to immediately cut what she's saying or doing (kills `pw-play`, releases the HTTP request, sends SIGTERM to child processes, cancels pending approval).

---

## Floating Island

The island is always visible on the edge of the screen (default: top; configurable in Settings → position: `top | right | bottom | left`).

**Displays:**
- **Status** (shown in Spanish): «Dayana» (idle) · «Escuchando» (listening) · «Pensando» (thinking) · «Esperando aprobación» (waiting for approval) · «Hablando» (speaking) · «Silenciada» (muted) · «En pausa» (paused) · «Micrófono sin audio» (microphone without audio) · «Voz no disponible» (voice unavailable)
- **What it understood** (transcription of last command)
- **Quick approvals** (yes / no by voice or click)
- **Alerts** (info / warn)
- **Meet button** — activates/deactivates transcription
- **Mute listen button** — pauses capture; always shows an indicator

**Open the window:** click the island, or use the application menu launcher.

---

## Main Window

The window (GTK4 + libadwaita, dark theme, violet accent `#A78BFA`) has a sidebar with:

| Entry | What it Shows |
|-------|---------------|
| **Conversation** | 3 cards at top: next meeting, unread alerts, next reminder. Below, messages. The **approval card** is inside. Button **"Con voz"** ("with voice") (off when opening): Dayana speaks the response aloud; only in idle, never with screen locked or during Meet; silenced by "Dayana, stop". **Never** used to approve by voice. |
| **History** | Past conversations |
| **Notes** | Regular notes and "about me" notes (load at conversation start) |
| **Alerts** | List with "Entendido" ("got it") to dismiss |
| **Log** | Action history: what, when, if approved (summary, not full output) |
| **Settings** | 4 tabs: Providers, Voice, Apps, Alerts |

At the bottom of the sidebar: **Mute / Activate listening** and **current provider in use**.

---

## AI Providers and Fallback

**7 supported providers:** NVIDIA, OpenRouter, AI Studio, Vertex AI, OpenAI, Anthropic, Groq.

**Maximum 3 active at a time** in order: **primary → secondary → tertiary**. Configurable in Settings → Providers (and in installer).

**Initial suggestion of the Windows installer (`install.ps1`):**
| Priority | Provider |
|-----------|-----------|
| Primary | Vertex |
| Secondary | NVIDIA |
| Tertiary | AI Studio |

You can change it during install or in Settings → Providers.

**Automatic fallback:** if the active provider runs out of quota or fails, Dayana passes to the next **without user intervention**.

- **Per-minute limit** → short cooldown (retry-after or 60s).
- **Quota exhausted** → long cooldown (1h, then retry).
- **Authentication, payment or model error** → the provider is disabled; it is tried again after 30 min or on restart.
- **413 RequestTooLarge (Groq TPM)** → skip **without cooling down**.
- **Refusal** → no fallback; communicated to user.

The conversation history is stored in **neutral format + native format** of the provider that produced it. To the same provider, the native is re-sent **without changes** (Claude's *thinking* blocks, Gemini 3's *thought signatures*). To another provider, conversion from neutral. History **only adds, never edits**.

---

## Critical Action Approvals (RF-05)

**Rule:** read-only actions execute without asking. Critical actions **always require prior approval** and do not execute until received.

| Critical Action | How to Approve |
|-----------------|----------------|
| `sudo` (Linux) / UAC elevation (Windows) | **Dayana's own window** with exact command + explanation. After approving, password/consent in system dialog (polkit / UAC). **Never by voice**. |
| Write code to files | Approval (island/window), shows diff |
| Install software | Approval, informs what is installing |
| Delete files | Approval (even to trash) |
| GitLab / GitHub changes (push, merge, close issues, delete branches/repos) | Approval |
| Shutdown, restart, logout | Approval |
| Send / reply email (Gmail) | **Always with approval**, shows recipients, subject, and full body. **Never by voice** (CC-11.10). If it doesn't fit in island → window. |
| Google Drive: upload, share, trash | Always; download = write file (requires approval). Move/rename only if conversation is tainted. |

**Do not require approval:**
- Closing apps/processes (except >3 in 60s → 4th asks approval)
- Lock screen and suspend (except repeated in <10 min → asks approval)
- Read-only queries
- Pause/resume music when hearing "Dayana"
- Reading, searching, listing in Gmail/Drive, saving drafts
- Opening URLs/presets in browser

**Wi-Fi / Bluetooth:** require approval **only if the conversation is tainted** (contains tool result = `tainted`); if clean, no.

**How to approve:** by **voice** ("yes" / "no") **or click** on the island; whichever arrives first. Exception: `sudo` only in its window.

**Expiration:** 2 min (`sudo`: 5 min). Expiration = reject, never approve.

**Sensitive paths** (`~/.ssh`, `~/.gnupg`, keyrings, `.env`, Dayana configuration) require confirmation even to be read. Dayana's secrets file and `~/.config/gcloud` are never read, not even with approval.

---

## Alerts and Google Meet

**Proactive alerts (RF-08.11):** the island shows them alone (visual; in idle, also spoken if enabled in Settings):
- Disk almost full
- Failed pipeline of GitLab / GitHub (chosen repos in Settings → Alerts)
- Battery < 30% and charger disconnected (RF-08.13)

**Google Meet (RF-07.13):**
- Activated **only from the island** (Meet button).
- Captures via PipeWire: Edge audio (others) + microphone (you) separately.
- Saves **only text**; audio is discarded.
- One file per meeting in `~/Documentos/Reuniones`.
- Whisper per chosen option (local / Groq / NVIDIA / OpenRouter).
- Stops from island, or automatically if Edge audio disappears 60s.
- At end: summary + pending tasks → notes (RF-08.9).

> **Legal/ethical notice:** inform meeting participants that the call is being transcribed.

---

## Text Mode (RF-08.4)

Type in the window (conversation text input) when you cannot speak. Works the same as voice but without TTS (unless you turn on "Con voz"). Useful in meetings, noisy environments, or for accessibility.

---

## Voice Shortcuts Summary

| Phrase | Effect |
|--------|--------|
| "Dayana" / "Dayana, are you there?" | Activates |
| "Dayana, stop" | Instantly cuts everything |
| "Yes" / "No" (during approval) | Approves / rejects |

To mute or resume listening, use the buttons on the island or in the window.
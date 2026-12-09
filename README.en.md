<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/en/header-dark.svg">
  <img src="docs/assets/readme/en/header-light.svg" alt="Dayana: your voice AI agent for the desktop" width="100%">
</picture>

<br>

[![GPL-3.0 license](https://img.shields.io/badge/license-GPL--3.0-A78BFA?style=for-the-badge)](LICENSE)
[![Written in Rust](https://img.shields.io/badge/written%20in-Rust-DEA584?style=for-the-badge&logo=rust&logoColor=white)](docs/en/development.md)
[![Idle RAM](https://img.shields.io/badge/idle%20RAM-%E2%89%A4%20100%20MB-34D399?style=for-the-badge)](docs/en/what-is.md)
[![Local voice](https://img.shields.io/badge/voice-local-4CC2FF?style=for-the-badge)](docs/guia/privacidad-y-seguridad.md)

[Español](README.md) · **English**

[**What it is**](docs/en/what-is.md) · [**How it works**](#️-how-it-works) · [**Install**](#-installation) · [**Guide**](docs/en/use.md) · [**Development**](docs/en/development.md) · [**Support**](#-support-the-project)

</div>

<p align="center"><img src="docs/assets/readme/divider.svg" alt="" width="60%"></p>

## ✨ What it is

Dayana lives on your desktop and you control it with your voice. You say **“Dayana”** or **“Dayana, ¿estás ahí?”**, she processes the order, carries it out and answers out loud. If the action is critical, **she asks for your permission first**.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/en/demo-dark.svg">
    <img src="docs/assets/readme/en/demo-light.svg" alt="Illustration of Dayana's floating island and her window with an approval card" width="860">
  </picture>
  <br>
  <sub>Illustration. It will be replaced by real screenshots of the island and the window.</sub>
</p>

## 🎯 Why Dayana?

AI assistants usually live in a browser tab, send your voice to the cloud and, if you give them access to your PC, act without you knowing what they are about to do. Dayana starts from the opposite:

| | |
|---|---|
| 🔒 **Your voice, on your machine** | Capture, VAD, the “Dayana” detector and the reply voice are local. No audio from before “Dayana” leaves the PC. |
| 🛡️ **You decide what is critical** | Read-only things are done without asking. Deleting, installing, `sudo`, writing code or changing GitHub asks for your approval, with the exact command in sight. |
| 🔀 **No dependence on one provider** | 7 AI providers supported, 3 active at a time. If one runs out of quota or fails, the next one answers without you doing anything. |
| 🪶 **Light** | ≤ 100 MB of RAM at rest. Heavy models are loaded only while you talk and freed afterwards. |
| 🔓 **Open** | Open source (GPL-3.0), written in Rust and with automated tests. |

## ⚙️ How it works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/en/flow-dark.svg">
    <img src="docs/assets/readme/en/flow-light.svg" alt="Path of an order: local wake word and VAD, local or remote Whisper, AI providers with fallback, tools behind an approval gate, and local Piper" width="880">
  </picture>
</p>

1. **Listens locally.** A detector looks for “Dayana” and a VAD tells voice from noise. Nothing leaves the PC.
2. **Transcribes.** Whisper turns your order into text, locally or on a remote service you choose; if the remote one fails, it uses the local one.
3. **Thinks.** The router tries your providers in order and moves to the next if one fails.
4. **Acts.** PC tools go through the **approval gate** (RF-05): nothing critical runs without your “yes”.
5. **Answers.** Piper speaks the reply, also locally.

## 🖼️ What it looks like

<p align="center">
  <img src="docs/assets/readme/en/desktop-windows.svg" alt="Illustration of the Windows 11 desktop with Dayana's island at the top centre and her window open" width="880">
  <br>
  <sub>Windows 11: the island always visible at the top and Dayana's window. Illustration; it will be replaced by a real screenshot.</sub>
</p>

<p align="center">
  <img src="docs/assets/readme/en/desktop-gnome.svg" alt="Illustration of the GNOME desktop with the island hanging from the clock and Dayana's GTK4 window" width="880">
  <br>
  <sub>Linux with GNOME: the island is a GNOME Shell extension and the window uses GTK4 and libadwaita. Illustration; it will be replaced by a real screenshot.</sub>
</p>

<details>
<summary><b>See more: island states, the sudo window and the window inside</b></summary>

<br>

<p align="center">
  <img src="docs/assets/readme/en/island-states.svg" alt="The five island states: idle, listening, thinking, speaking and approval pending" width="880">
  <br>
  <sub>The island and its states. Illustration; it will be replaced by real screenshots.</sub>
</p>

<p align="center">
  <img src="docs/assets/readme/en/sudo-window.svg" alt="Administrator approval window with the exact command and its explanation" width="880">
  <br>
  <sub>Before any `sudo`, a window with the exact command and what it does. The system asks for the password, never Dayana. Illustration; it will be replaced by a real screenshot.</sub>
</p>

| | |
|:-:|:-:|
| <img src="docs/assets/readme/en/win-conversacion.svg" alt="Conversation with an approval card" width="430"> | <img src="docs/assets/readme/en/win-notas.svg" alt="List of notes" width="430"> |
| **Conversation** | **Notes** |
| <img src="docs/assets/readme/en/win-ajustes.svg" alt="Settings with the Providers, Voice, Apps and Alerts tabs" width="430"> | <img src="docs/assets/readme/en/win-meet.svg" alt="Transcript of a Meet call" width="430"> |
| **Settings** (Providers, Voice, Apps and Alerts) | **Meet transcription** |

<p align="center"><sub>Illustrations; they will be replaced by real screenshots.</sub></p>

</details>

## 🧩 What it does

| | |
|---|---|
| 🎙️ **Voice** | Wakes up when it hears “Dayana”. Speech recognition (Whisper) can be local or remote: local, Groq, NVIDIA or OpenRouter. |
| 🏝️ **Island and window** | An always-visible floating island, in the style of Agent Island, and a window for the conversation, history, notes, alerts, log and settings. |
| 🖥️ **Manages your PC** | Commands, files, apps, music, wallpaper, browser, GitLab and GitHub, Claude Code sessions, notes, Calendar and Google Meet transcription. |
| 📋 **Log** | Everything it runs is recorded, with whether you approved it or not. |

<details>
<summary><b>💬 What you can tell it</b></summary>

<br>

Examples of what it can do (spoken in Spanish):

- “Dayana, pon música y baja el volumen a la mitad.” (play music, volume to half)
- “Dayana, pausa la música” or “Dayana, siguiente canción”. (pause, next song)
- “Dayana, cambia el fondo de pantalla.” (change the wallpaper)
- “Dayana, abre una página o haz una búsqueda en el navegador.” (open a page or search)
- “Dayana, abre o cierra esta app.” (open or close this app)
- “Dayana, busca, lee u ordena estos archivos” (find, read or tidy files; deleting asks for approval and goes to the trash).
- “Dayana, haz una nota.” (take a note)
- “Dayana, abre una sesión nueva de Claude Code” or “continúa la anterior”. (new Claude Code session, or continue)
- “Dayana, revisa mi repositorio de GitHub o GitLab” (check my repository; changes ask for approval).
- “Dayana, para”: instantly cuts whatever it is saying or doing.

More in the [user guide](docs/en/use.md).

</details>

## 🛡️ Safety first

Dayana runs things on your PC, so the rule is simple: **nothing critical runs without your approval.**

| Does without asking | Asks for your approval |
|---|---|
| Queries and reads | `sudo` (in a window with the exact command) |
| Opening pages and apps | Writing code into files |
| Closing apps (up to 3 in 60 s) | Installing software, saying which |
| Locking the screen or suspending | Deleting files (they go to the trash) |
| Pausing and resuming music | Changes on GitHub and GitLab |
| Reading and searching Gmail and Drive | Shutting down, restarting or logging out |
| Saving drafts | Sending an email, always, with the full body |

Also: `~/.ssh`, `~/.gnupg`, keyrings and `.env` files need confirmation even to be read, and an approval that expires counts as rejected. Details in [privacy and security](docs/guia/privacidad-y-seguridad.md) (in Spanish).

## 🔀 AI providers

Choose which ones to use and in what order; up to 3 active at a time, with automatic fallback.

<p align="center">
  <img src="https://img.shields.io/badge/NVIDIA-1F2937?style=flat-square" alt="NVIDIA">
  <img src="https://img.shields.io/badge/OpenRouter-1F2937?style=flat-square" alt="OpenRouter">
  <img src="https://img.shields.io/badge/Groq-1F2937?style=flat-square" alt="Groq">
  <img src="https://img.shields.io/badge/OpenAI-1F2937?style=flat-square" alt="OpenAI">
  <img src="https://img.shields.io/badge/Google%20AI%20Studio-1F2937?style=flat-square" alt="Google AI Studio">
  <img src="https://img.shields.io/badge/Anthropic-1F2937?style=flat-square" alt="Anthropic">
  <img src="https://img.shields.io/badge/Vertex%20AI-1F2937?style=flat-square" alt="Vertex AI">
</p>

## 🗺️ Status by operating system

| System | Status | Tracking (in Spanish) |
|---|---|---|
| 🪟 **Windows 11** | 🚧 In development, goes first | [`PROGRESO-WINDOWS.md`](PROGRESO-WINDOWS.md) |
| 🐧 **Linux** | 🚧 In part: GNOME on Wayland (installed from source). KDE Plasma, Hyprland, XFCE and Cinnamon, later | [`PROGRESO-LINUX.md`](PROGRESO-LINUX.md) |
| 🍎 **macOS** | 🗓️ Planned, afterwards | [`PROGRESO-MACOS.md`](PROGRESO-MACOS.md) |

<details>
<summary><b>🧭 Roadmap by phases</b></summary>

<br>

| Phase | Content | Linux (GNOME) | Windows |
|---|---|:-:|:-:|
| 1 | Core: providers with fallback and text mode | ✅ | ✅ |
| 2 | PC tools with approvals | ✅ | 🚧 |
| 3 | Voice: “Dayana”, VAD, Whisper and Piper | ✅ | 🚧 |
| 4 | Island and window | ✅ | 🚧 |
| 5 | Meet, Calendar and alerts | ✅ | 🚧 |
| 6 | One-command installer | 🗓️ | 🚧 |
| — | Other Linux desktops: KDE Plasma, Hyprland, XFCE and Cinnamon | 🗓️ later | — |

What is pending, with its issue, is on the [board](docs/planes/tablero.md) and in [`PROGRESO-GENERAL.md`](PROGRESO-GENERAL.md) (both in Spanish).

</details>

## 🚀 Installation

> [!NOTE]
> **Coming soon.** The one-command installer is not published yet. Today you install from source: see the [installation guide](docs/en/install.md).

<details>
<summary><b>This is what the command will look like</b></summary>

<br>

**Linux**

```bash
curl -fsSL <url>/install.sh | bash
```

**Windows (PowerShell)**

```powershell
irm <url>/get.ps1 | iex
```

The installer will detect your system, your desktop and whether there is enough RAM.

On Windows, `get.ps1` will download the zip of a GitHub release (HTTPS and `github.com` only), check its sha256 pinned in the script itself before opening it, and run its `install.ps1`. There is no release yet: until then the script refuses to run.

</details>

## 🔒 Privacy

- **No audio from before “Dayana” leaves your machine.** Capture, VAD and the detector are local.
- API keys live in a separate file with `600` permissions. Dayana never shows them or writes them to the log.
- The `sudo` password never goes through the AI model.
- Everything it runs is recorded in a log, with whether you approved it or not.

## 🧱 Technology and quality

<details>
<summary><b>🛠️ What it is made of</b></summary>

<br>

| Part | Technology |
|---|---|
| Core and agent | **Rust**, in a Cargo workspace |
| Window on Linux (GNOME) | GTK4 and libadwaita |
| Island on Linux (GNOME) | JavaScript (GJS), GNOME Shell extension |
| Window and island on Windows | Slint |
| Data (memory, notes, reminders, log) | SQLite |
| Voice | whisper.cpp (Whisper), Piper, Silero VAD and ONNX Runtime |

</details>

<details>
<summary><b>✅ How quality is looked after</b></summary>

<br>

- More than 5,000 automated tests, with no real network and no real effects on the system.
- `cargo clippy -D warnings` and `cargo fmt` with no warnings; `cargo deny` checks the dependencies.
- Tests-first development and review gates before each change: security, silent failures and test coverage.
- Each unit of work leaves its [construction log](docs/construccion/README.md) (in Spanish).

</details>

## ❓ Frequently asked questions

<details>
<summary><b>Does it listen to everything I say?</b></summary>

<br>

It is always watching for the word “Dayana”, but it does that on your machine: no audio from before the wake word leaves the PC. You can also mute listening from the island.

</details>

<details>
<summary><b>Can it delete my files without warning?</b></summary>

<br>

No. Deleting always asks for your approval, and files go to the trash.

</details>

<details>
<summary><b>Does it see my administrator password?</b></summary>

<br>

No. For `sudo` it shows you a window with the exact command; then the system asks for the password, not Dayana, and it never goes through the AI model.

</details>

<details>
<summary><b>What happens if my AI provider fails or runs out of quota?</b></summary>

<br>

Dayana moves to the next one on your list without you doing anything. It tells a per-minute limit (short wait) from an exhausted quota or a payment error (long wait).

</details>

<details>
<summary><b>How much memory does it use?</b></summary>

<br>

Its target is ≤ 100 MB of RAM at rest. Whisper and Piper are loaded only during the conversation and freed when it ends.

</details>

## 📚 Documentation

| | |
|---|---|
| 📖 [**User guide**](docs/en/use.md) | What it is, install, use |
| 🛠️ [**Development**](docs/en/development.md) | Build, code structure |
| 🌍 [**Spanish docs**](docs/guia/README.md) | The full documentation |

## 💜 Support the project

Dayana is open source and made with time and care. If it is useful to you, you can help it go on:

<p align="center">
  <a href="https://github.com/sponsors/AndresDvst"><img src="https://img.shields.io/badge/GitHub%20Sponsors-EA4AAA?style=for-the-badge&logo=githubsponsors&logoColor=white" alt="Support on GitHub Sponsors"></a>
  <a href="https://buymeacoffee.com/andrescampos"><img src="https://img.shields.io/badge/Buy%20Me%20a%20Coffee-FFDD00?style=for-the-badge&logo=buymeacoffee&logoColor=black" alt="Buy me a coffee on Buy Me a Coffee"></a>
  <a href="https://www.patreon.com/c/AndresCampos"><img src="https://img.shields.io/badge/Patreon-FF424D?style=for-the-badge&logo=patreon&logoColor=white" alt="Support on Patreon"></a>
</p>

It also helps to **give a ⭐**, tell others about the project or open an issue.

**Follow me:** [![LinkedIn](https://img.shields.io/badge/LinkedIn-0A66C2?style=for-the-badge&logo=data%3Aimage%2Fsvg%2Bxml%3Bbase64%2CPHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCI%2BPHRpdGxlPkxpbmtlZEluPC90aXRsZT48cmVjdCB3aWR0aD0iMjQiIGhlaWdodD0iMjQiIHJ4PSIzIiBmaWxsPSIjZmZmIi8%2BPHBhdGggZmlsbD0iIzBBNjZDMiIgZD0iTTQgOWgzLjR2MTFINHpNNS43IDMuNmEyIDIgMCAxMTAgNCAyIDIgMCAwMTAtNHpNOS42IDloMy4ydjEuNWMuNi0xIDEuOS0xLjggMy42LTEuOCAyLjkgMCAzLjYgMS45IDMuNiA0LjVWMjBoLTMuNHYtNmMwLTEuNC0uMy0yLjQtMS43LTIuNC0xLjYwMCAwLTEuOSAxLjIwMC0xLjkgMi41MDBWMjBIOS42MDB6Ii8%2BPC9zdmc%2B)](https://www.linkedin.com/in/andrescamposg/) [![Instagram](https://img.shields.io/badge/Instagram-E4405F?style=for-the-badge&logo=instagram&logoColor=white)](https://www.instagram.com/andres.devback/) [![GitHub](https://img.shields.io/badge/GitHub-181717?style=for-the-badge&logo=github&logoColor=white)](https://github.com/AndresDvst)

📧 **Contact** (business and partnerships): [![Email andresjcampos20@gmail.com](https://img.shields.io/badge/andresjcampos20%40gmail.com-EA4335?style=for-the-badge&logo=gmail&logoColor=white)](mailto:andresjcampos20@gmail.com)

## 🤝 Contributing

Fancy helping? There is room for you:

1. Look for an issue labelled [`good first issue`](https://github.com/AndresDvst/dayana/labels/good%20first%20issue) or [`help wanted`](https://github.com/AndresDvst/dayana/labels/help%20wanted).
2. Read [`CONTRIBUTING.en.md`](CONTRIBUTING.en.md) ([Español](CONTRIBUTING.md)) and the [development guide](docs/en/development.md) to build it.
3. Open a PR with its issue. Contributions require signing the **CLA**. If something was made with AI, say so.

- 🤲 [Code of conduct](CODE_OF_CONDUCT.md) (in Spanish)
- 🔐 [Security: how to report a flaw in private](SECURITY.md)

## 🙏 Acknowledgements

<details>
<summary><b>Third-party projects that make Dayana possible</b></summary>

<br>

whisper.cpp and Whisper (speech recognition) · Piper (reply voice) · Silero VAD · ONNX Runtime · Slint · GTK and libadwaita · SQLite · Tokio and zbus. And all the crates in [`Cargo.lock`](Cargo.lock), with their licenses.

</details>

## 📜 License

[GPL-3.0](LICENSE), with the additional attribution term of section 7(b) of the GPL ([`NOTICE`](NOTICE)).

<p align="center"><sub>Based on Dayana, by Andrés Campos</sub></p>

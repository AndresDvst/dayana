<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/header-dark.svg">
  <img src="docs/assets/readme/header-light.svg" alt="Dayana: tu agente de IA por voz para el escritorio" width="100%">
</picture>

<br>

[![Licencia GPL-3.0](https://img.shields.io/badge/licencia-GPL--3.0-A78BFA?style=for-the-badge)](LICENSE)
[![Escrito en Rust](https://img.shields.io/badge/escrito%20en-Rust-DEA584?style=for-the-badge&logo=rust&logoColor=white)](docs/desarrollo/README.md)
[![RAM en reposo](https://img.shields.io/badge/RAM%20en%20reposo-%E2%89%A4%20100%20MB-34D399?style=for-the-badge)](docs/guia/que-es.md)
[![Voz local](https://img.shields.io/badge/voz-local-4CC2FF?style=for-the-badge)](docs/guia/privacidad-y-seguridad.md)

**Español** · [English](README.en.md)

[**Qué es**](docs/guia/que-es.md) · [**Cómo funciona**](#️-cómo-funciona) · [**Instalar**](#-instalación) · [**Guía**](docs/guia/README.md) · [**Desarrollo**](docs/desarrollo/README.md) · [**Apoyar**](#-apoya-el-proyecto)

</div>

<p align="center"><img src="docs/assets/readme/divider.svg" alt="" width="60%"></p>

## ✨ Qué es

Dayana vive en tu escritorio y la controlas con la voz. Dices **«Dayana»** o **«Dayana, ¿estás ahí?»**, ella procesa la orden, la hace y te responde hablando. Si la acción es crítica, **te pide permiso antes**.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/demo-dark.svg">
    <img src="docs/assets/readme/demo-light.svg" alt="Ilustración de la isla flotante de Dayana y de su ventana con una tarjeta de aprobación" width="860">
  </picture>
  <br>
  <sub>Ilustración. Se cambiará por capturas reales de la isla y la ventana.</sub>
</p>

## 🎯 ¿Por qué Dayana?

Los asistentes de IA suelen vivir en una pestaña del navegador, mandan tu voz a la nube y, si les das acceso al PC, actúan sin que sepas qué van a hacer. Dayana parte de lo contrario:

| | |
|---|---|
| 🔒 **Tu voz, en tu equipo** | La captura, el VAD, el detector de «Dayana» y la voz de respuesta son locales. Ningún audio anterior a «Dayana» sale del PC. |
| 🛡️ **Tú decides lo crítico** | Lo de solo lectura lo hace sin preguntar. Borrar, instalar, `sudo`, escribir código o cambiar GitHub pide tu aprobación, con el comando exacto a la vista. |
| 🔀 **Sin depender de un proveedor** | 7 proveedores de IA soportados, 3 activos a la vez. Si uno agota la cuota o falla, responde el siguiente sin que hagas nada. |
| 🪶 **Ligera** | ≤ 100 MB de RAM en reposo. Los modelos pesados se cargan solo mientras hablas y se liberan después. |
| 🔓 **Abierta** | Código abierto (GPL-3.0), escrito en Rust y con pruebas automáticas. |

## ⚙️ Cómo funciona

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/flow-dark.svg">
    <img src="docs/assets/readme/flow-light.svg" alt="Recorrido de una orden: activación y VAD en local, Whisper local o remoto, proveedores de IA con respaldo, herramientas con puerta de aprobación y Piper en local" width="880">
  </picture>
</p>

1. **Escucha en local.** Un detector busca «Dayana» y un VAD distingue la voz del ruido. Nada sale del PC.
2. **Transcribe.** Whisper pasa tu orden a texto, en local o en un servicio remoto que eliges; si el remoto falla, usa el local.
3. **Piensa.** El enrutador prueba tus proveedores en orden y pasa al siguiente si uno falla.
4. **Actúa.** Las herramientas del PC pasan por la **puerta de aprobación** (RF-05): lo crítico no se ejecuta sin tu «sí».
5. **Responde.** Piper habla la respuesta, también en local.

## 🖼️ Cómo se ve

<p align="center">
  <img src="docs/assets/readme/desktop-windows.svg" alt="Ilustración del escritorio de Windows 11 con la isla de Dayana arriba en el centro y su ventana abierta" width="880">
  <br>
  <sub>Windows 11: la isla siempre visible arriba y la ventana de Dayana. Ilustración; se cambiará por una captura real.</sub>
</p>

<p align="center">
  <img src="docs/assets/readme/desktop-gnome.svg" alt="Ilustración del escritorio de GNOME con la isla colgando del reloj y la ventana GTK4 de Dayana" width="880">
  <br>
  <sub>Linux con GNOME: la isla es una extensión de GNOME Shell y la ventana usa GTK4 y libadwaita. Ilustración; se cambiará por una captura real.</sub>
</p>

<details>
<summary><b>Ver más: estados de la isla, ventana de sudo y la ventana por dentro</b></summary>

<br>

<p align="center">
  <img src="docs/assets/readme/island-states.svg" alt="Los cinco estados de la isla: reposo, escuchando, pensando, hablando y aprobación pendiente" width="880">
  <br>
  <sub>La isla y sus estados. Ilustración; se cambiará por capturas reales.</sub>
</p>

<p align="center">
  <img src="docs/assets/readme/sudo-window.svg" alt="Ventana de aprobación de administrador con el comando exacto y su explicación" width="880">
  <br>
  <sub>Antes de cualquier `sudo`, una ventana con el comando exacto y qué hace. La contraseña la pide el sistema, nunca Dayana. Ilustración; se cambiará por una captura real.</sub>
</p>

| | |
|:-:|:-:|
| <img src="docs/assets/readme/win-conversacion.svg" alt="Conversación con una tarjeta de aprobación" width="430"> | <img src="docs/assets/readme/win-notas.svg" alt="Lista de notas" width="430"> |
| **Conversación** | **Notas** |
| <img src="docs/assets/readme/win-ajustes.svg" alt="Ajustes con las pestañas Proveedores, Voz, Apps y Avisos" width="430"> | <img src="docs/assets/readme/win-meet.svg" alt="Transcripción de una llamada de Meet" width="430"> |
| **Ajustes** (Proveedores, Voz, Apps y Avisos) | **Transcripción de Meet** |

<p align="center"><sub>Ilustraciones; se cambiarán por capturas reales.</sub></p>

</details>

## 🧩 Lo que hace

| | |
|---|---|
| 🎙️ **Voz** | Se activa al oír «Dayana». El reconocimiento (Whisper) puede ser local o remoto: local, Groq, NVIDIA u OpenRouter. |
| 🏝️ **Isla y ventana** | Una isla flotante siempre visible, al estilo Agent Island, y una ventana para la conversación, el historial, las notas, los avisos, el registro y los ajustes. |
| 🖥️ **Gestiona tu PC** | Comandos, archivos, apps, música, fondo de pantalla, navegador, GitLab y GitHub, sesiones de Claude Code, notas, Calendar y transcripción de Google Meet. |
| 📋 **Registro** | Todo lo que ejecuta queda anotado, con si lo aprobaste o no. |

<details>
<summary><b>💬 Lo que puedes decirle</b></summary>

<br>

Ejemplos de lo que sí sabe hacer:

- «Dayana, pon música y baja el volumen a la mitad.»
- «Dayana, pausa la música» o «Dayana, siguiente canción».
- «Dayana, cambia el fondo de pantalla.»
- «Dayana, abre una página o haz una búsqueda en el navegador.»
- «Dayana, abre o cierra esta app.»
- «Dayana, busca, lee u ordena estos archivos» (borrar pide tu aprobación y va a la papelera).
- «Dayana, haz una nota.»
- «Dayana, abre una sesión nueva de Claude Code» o «continúa la anterior».
- «Dayana, revisa mi repositorio de GitHub o GitLab» (los cambios piden aprobación).
- «Dayana, para»: corta al instante lo que esté diciendo o haciendo.

Más en la [guía de uso](docs/guia/usar.md).

</details>

## 🛡️ La seguridad primero

Dayana ejecuta cosas en tu PC, así que la regla es simple: **lo crítico no corre sin tu aprobación.**

| Hace sin preguntar | Pide tu aprobación |
|---|---|
| Consultas y lecturas | `sudo` (en una ventana con el comando exacto) |
| Abrir páginas y apps | Escribir código en archivos |
| Cerrar apps (hasta 3 en 60 s) | Instalar software, diciendo qué |
| Bloquear la pantalla o suspender | Borrar archivos (van a la papelera) |
| Pausar y reanudar la música | Cambios en GitHub y GitLab |
| Leer y buscar en Gmail y Drive | Apagar, reiniciar o cerrar sesión |
| Guardar borradores | Enviar un correo, siempre y con el cuerpo completo |

Además: `~/.ssh`, `~/.gnupg`, los llaveros y los `.env` piden confirmación incluso para leerse, y una aprobación que caduca cuenta como rechazada. Detalle en [privacidad y seguridad](docs/guia/privacidad-y-seguridad.md).

## 🔀 Proveedores de IA

Elige cuáles usar y en qué orden; hasta 3 activos a la vez, con respaldo automático.

<p align="center">
  <img src="https://img.shields.io/badge/NVIDIA-1F2937?style=flat-square" alt="NVIDIA">
  <img src="https://img.shields.io/badge/OpenRouter-1F2937?style=flat-square" alt="OpenRouter">
  <img src="https://img.shields.io/badge/Groq-1F2937?style=flat-square" alt="Groq">
  <img src="https://img.shields.io/badge/OpenAI-1F2937?style=flat-square" alt="OpenAI">
  <img src="https://img.shields.io/badge/Google%20AI%20Studio-1F2937?style=flat-square" alt="Google AI Studio">
  <img src="https://img.shields.io/badge/Anthropic-1F2937?style=flat-square" alt="Anthropic">
  <img src="https://img.shields.io/badge/Vertex%20AI-1F2937?style=flat-square" alt="Vertex AI">
</p>

## 🗺️ Estado por sistema operativo

| Sistema | Estado | Seguimiento |
|---|---|---|
| 🪟 **Windows 11** | 🚧 En desarrollo, va primero | [`PROGRESO-WINDOWS.md`](PROGRESO-WINDOWS.md) |
| 🐧 **Linux** | 🚧 En parte: GNOME en Wayland (se instala desde el código). KDE Plasma, Hyprland, XFCE y Cinnamon, más adelante | [`PROGRESO-LINUX.md`](PROGRESO-LINUX.md) |
| 🍎 **macOS** | 🗓️ Planeado, después | [`PROGRESO-MACOS.md`](PROGRESO-MACOS.md) |

<details>
<summary><b>🧭 Hoja de ruta por fases</b></summary>

<br>

| Fase | Contenido | Linux (GNOME) | Windows |
|---|---|:-:|:-:|
| 1 | Núcleo: proveedores con respaldo y modo texto | ✅ | ✅ |
| 2 | Herramientas del PC con aprobaciones | ✅ | 🚧 |
| 3 | Voz: «Dayana», VAD, Whisper y Piper | ✅ | 🚧 |
| 4 | Isla y ventana | ✅ | 🚧 |
| 5 | Meet, Calendar y avisos | ✅ | 🚧 |
| 6 | Instalador de un comando | 🗓️ | 🚧 |
| — | Otros escritorios de Linux: KDE Plasma, Hyprland, XFCE y Cinnamon | 🗓️ más adelante | — |

Lo pendiente, con su issue, está en el [tablero](docs/planes/tablero.md) y en [`PROGRESO-GENERAL.md`](PROGRESO-GENERAL.md).

</details>

## 🚀 Instalación

> [!NOTE]
> **Próximamente.** El instalador de un comando todavía no está publicado. Hoy se instala desde el código: mira la [guía de instalación](docs/guia/instalar.md).

<details>
<summary><b>Así será el comando</b></summary>

<br>

**Linux**

```bash
curl -fsSL <url>/install.sh | bash
```

**Windows (PowerShell)**

```powershell
irm <url>/get.ps1 | iex
```

El instalador detectará tu sistema, tu escritorio y si hay RAM suficiente.

En Windows, `get.ps1` descargará el zip de una *release* de GitHub (solo HTTPS y solo `github.com`), comprobará su sha256 fijado en el propio script antes de abrirlo y ejecutará su `install.ps1`. Todavía no hay *release*: hasta entonces el script se niega a ejecutarse.

</details>

## 🔒 Privacidad

- **Ningún audio anterior a «Dayana» sale de tu equipo.** La captura, el VAD y el detector son locales.
- Las claves de API viven en un archivo aparte con permisos `600`. Dayana nunca las muestra ni las escribe en el registro.
- El registro en disco (`dayana.log`) puede contener rutas de tus carpetas: revísalo antes de compartirlo en un issue.
- La contraseña de `sudo` nunca pasa por el modelo de IA.
- Todo lo que ejecuta queda en un registro, con si lo aprobaste o no.

## 🧱 Tecnología y calidad

<details>
<summary><b>🛠️ Con qué está hecha</b></summary>

<br>

| Parte | Tecnología |
|---|---|
| Núcleo y agente | **Rust**, en un workspace de Cargo |
| Ventana en Linux (GNOME) | GTK4 y libadwaita |
| Isla en Linux (GNOME) | JavaScript (GJS), extensión de GNOME Shell |
| Ventana e isla en Windows | Slint |
| Datos (memoria, notas, recordatorios, registro) | SQLite |
| Voz | whisper.cpp (Whisper), Piper, Silero VAD y ONNX Runtime |

</details>

<details>
<summary><b>✅ Cómo se cuida la calidad</b></summary>

<br>

- Más de 5 000 pruebas automáticas, sin red real y sin efectos reales en el sistema.
- `cargo clippy -D warnings` y `cargo fmt` sin avisos; `cargo deny` revisa las dependencias.
- Desarrollo con las pruebas primero y puertas de revisión antes de cada cambio: seguridad, errores silenciosos y cobertura de pruebas.
- Cada unidad de trabajo deja su [bitácora de construcción](docs/construccion/README.md).

</details>

## ❓ Preguntas frecuentes

<details>
<summary><b>¿Escucha todo lo que digo?</b></summary>

<br>

Está siempre atenta a la palabra «Dayana», pero eso lo hace en tu equipo: ningún audio anterior a la palabra de activación sale del PC. Además puedes silenciar la escucha desde la isla.

</details>

<details>
<summary><b>¿Puede borrar mis archivos sin avisar?</b></summary>

<br>

No. Borrar siempre pide tu aprobación, y los archivos van a la papelera.

</details>

<details>
<summary><b>¿Ve mi contraseña de administrador?</b></summary>

<br>

No. Para `sudo` te enseña una ventana con el comando exacto; después la contraseña la pide el sistema, no Dayana, y nunca pasa por el modelo de IA.

</details>

<details>
<summary><b>¿Qué pasa si mi proveedor de IA falla o se queda sin cuota?</b></summary>

<br>

Dayana pasa al siguiente de tu lista sin que hagas nada. Distingue un límite por minuto (espera corta) de una cuota agotada o un error de pago (espera larga).

</details>

<details>
<summary><b>¿Cuánta memoria gasta?</b></summary>

<br>

Su objetivo es ≤ 100 MB de RAM en reposo. Whisper y Piper se cargan solo durante la conversación y se liberan al terminar.

</details>

## 📚 Documentación

| | |
|---|---|
| 📖 [**Guía de uso**](docs/guia/README.md) | Qué es, instalar, usar, problemas frecuentes |
| 🛠️ [**Desarrollo**](docs/desarrollo/README.md) | Compilar, estructura del código |
| 🌍 [**English docs**](docs/en/what-is.md) | Install, use, development |

## 💜 Apoya el proyecto

Dayana es de código abierto y se hace con tiempo y cariño. Si te sirve, puedes ayudar a que siga:

<p align="center">
  <a href="https://github.com/sponsors/AndresDvst"><img src="https://img.shields.io/badge/GitHub%20Sponsors-EA4AAA?style=for-the-badge&logo=githubsponsors&logoColor=white" alt="Apoyar en GitHub Sponsors"></a>
  <a href="https://buymeacoffee.com/andrescampos"><img src="https://img.shields.io/badge/Buy%20Me%20a%20Coffee-FFDD00?style=for-the-badge&logo=buymeacoffee&logoColor=black" alt="Invitar un café en Buy Me a Coffee"></a>
  <a href="https://www.patreon.com/c/AndresCampos"><img src="https://img.shields.io/badge/Patreon-FF424D?style=for-the-badge&logo=patreon&logoColor=white" alt="Apoyar en Patreon"></a>
</p>

También ayuda **dar una ⭐**, contar el proyecto o abrir un issue.

**Sígueme:** [![LinkedIn](https://img.shields.io/badge/LinkedIn-0A66C2?style=for-the-badge&logo=data%3Aimage%2Fsvg%2Bxml%3Bbase64%2CPHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCI%2BPHRpdGxlPkxpbmtlZEluPC90aXRsZT48cmVjdCB3aWR0aD0iMjQiIGhlaWdodD0iMjQiIHJ4PSIzIiBmaWxsPSIjZmZmIi8%2BPHBhdGggZmlsbD0iIzBBNjZDMiIgZD0iTTQgOWgzLjR2MTFINHpNNS43IDMuNmEyIDIgMCAxMTAgNCAyIDIgMCAwMTAtNHpNOS42IDloMy4ydjEuNWMuNi0xIDEuOS0xLjggMy42LTEuOCAyLjkgMCAzLjYgMS45IDMuNiA0LjVWMjBoLTMuNHYtNmMwLTEuNC0uMy0yLjQtMS43LTIuNC0xLjYwMCAwLTEuOSAxLjIwMC0xLjkgMi41MDBWMjBIOS42MDB6Ii8%2BPC9zdmc%2B)](https://www.linkedin.com/in/andrescamposg/) [![Instagram](https://img.shields.io/badge/Instagram-E4405F?style=for-the-badge&logo=instagram&logoColor=white)](https://www.instagram.com/andres.devback/) [![GitHub](https://img.shields.io/badge/GitHub-181717?style=for-the-badge&logo=github&logoColor=white)](https://github.com/AndresDvst)

📧 **Contacto** (empresas y colaboraciones): [![Escribir a andresjcampos20@gmail.com](https://img.shields.io/badge/andresjcampos20%40gmail.com-EA4335?style=for-the-badge&logo=gmail&logoColor=white)](mailto:andresjcampos20@gmail.com)

## 🤝 Contribuir

¿Te apetece ayudar? Hay sitio para ti:

1. Busca un issue con la etiqueta [`good first issue`](https://github.com/AndresDvst/dayana/labels/good%20first%20issue) o [`help wanted`](https://github.com/AndresDvst/dayana/labels/help%20wanted).
2. Lee [`CONTRIBUTING.md`](CONTRIBUTING.md) ([English](CONTRIBUTING.en.md)) y la [guía de desarrollo](docs/desarrollo/README.md) para compilar.
3. Abre un PR con su issue. Las contribuciones requieren firmar el **CLA**. Si algo se hizo con IA, se declara.

- 🤲 [Código de conducta](CODE_OF_CONDUCT.md)
- 🔐 [Seguridad: cómo avisar de un fallo en privado](SECURITY.md)

## 🙏 Agradecimientos

<details>
<summary><b>Proyectos de terceros que hacen posible Dayana</b></summary>

<br>

whisper.cpp y Whisper (reconocimiento de voz) · Piper (voz de respuesta) · Silero VAD · ONNX Runtime · Slint · GTK y libadwaita · SQLite · Tokio y zbus. Y todos los crates de [`Cargo.lock`](Cargo.lock), con sus licencias.

</details>

## 📜 Licencia

[GPL-3.0](LICENSE), con el término adicional de atribución de la sección 7(b) de la GPL ([`NOTICE`](NOTICE)).

<p align="center"><sub>Basado en Dayana, de Andrés Campos</sub></p>

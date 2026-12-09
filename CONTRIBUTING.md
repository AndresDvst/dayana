# Contribuir a Dayana

English: [CONTRIBUTING.en.md](CONTRIBUTING.en.md)

Gracias por querer ayudar. Antes de empezar, lee el [código de conducta](CODE_OF_CONDUCT.md). Los fallos de seguridad se avisan en privado, según [SECURITY.md](SECURITY.md).

## Idioma

- Nombres del código: en inglés.
- Comentarios, documentación y textos para el usuario: en español.
- Issues y PR: en español o en inglés.

## Todo cambio empieza por un issue

Nada se trabaja sin issue. Busca uno existente o abre uno nuevo, y cita su número en el PR. Un error nuevo que sale del trabajo de otro issue no abre issue: se anota como subtarea (`- [ ]`) en ese issue.

Los números `#n` de los commits y documentos anteriores a la publicación son del repositorio original y no corresponden a los issues de este.

Etiquetas (en inglés):
- `type:` bug, feature, design, docs, security, performance, chore, accessibility;
- `status:` todo, in progress, in review, waiting, blocked (una sola a la vez);
- `priority:` critical, high, medium, low;
- `os:` common, windows, linux, macos;
- `desktop:` gnome;
- `area:` providers, voice, tools, approvals, window, island, google, data, installer;
- `needs real test`, `good first issue`, `help wanted`.

## Normas de código

**Prohibido en código de producción**, salvo justificación escrita en el propio código:
- `unwrap()` y `expect()`;
- descartar un `Result` con `let _ =` o `.ok()`;
- valores por defecto que oculten un fallo.

**Pruebas automáticas obligatorias:** seguridad (qué es crítico y qué no), respaldo entre proveedores y cada requisito nuevo.
- Sin red real: los proveedores se simulan.
- Sin efectos reales en el sistema: nada de `sudo`, borrados ni D-Bus reales. Usa dobles de prueba.

**Dependencias (crates):** solo si están justificadas en el issue, se usan mucho, se mantienen y su licencia es compatible. `Cargo.lock` va en el repositorio.

## Puertas antes de enviar

```
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
cargo deny check
```

Además:
- si tocas `dayana-voice`: `cargo test -p dayana-voice --features bench`;
- si tocas `dayana-ui` o `extension/`: las pruebas de la isla, desde `extension/dayana@andresdvst.github.io/`: `( for t in tests/*.test.js; do gjs -m "$t" || exit 1; done )`.

## Seguridad

**Acciones críticas (RF-05):** requieren aprobación del usuario. Ninguna se ejecuta sin ella, y debe haber pruebas que lo demuestren.
- `sudo`, siempre con su ventana: comando exacto y qué hace;
- escribir código en archivos;
- instalar software;
- borrar archivos;
- cambios en GitLab o GitHub;
- apagar, reiniciar y cerrar sesión.

Lo de solo lectura se hace sin preguntar.

**Secretos:** nunca en issues, commits, PR ni logs. Las API keys no se piden por el chat ni se muestran. La contraseña de `sudo` nunca pasa por el modelo de IA.

## Varios sistemas operativos

Dayana es multi-SO. El orden es Windows, después Linux y después macOS. Un cambio para un SO no debe romper otro. El progreso está en [PROGRESO-GENERAL.md](PROGRESO-GENERAL.md), [PROGRESO-WINDOWS.md](PROGRESO-WINDOWS.md), [PROGRESO-LINUX.md](PROGRESO-LINUX.md) y [PROGRESO-MACOS.md](PROGRESO-MACOS.md).

## Commits

En español:

```
tipo(ámbito): descripción [RF-xx] (#n)
```

Tipos: `feat`, `fix`, `test`, `docs`, `refactor`, `chore`. `#n` es el issue.

## Contribuciones hechas con IA

Se permiten si se declaran: con la casilla del PR o con `Co-Authored-By` en el commit. Pasan las mismas puertas que las demás, y quien las envía responde de ellas.

## Licencia y CLA

Dayana se distribuye bajo GPL-3.0-or-later (ver [LICENSE](LICENSE) y [NOTICE](NOTICE)). Para contribuir hay que firmar el [acuerdo de licencia de colaborador (CLA)](CLA.md): conservas tu copyright y permites que tu aporte se distribuya bajo la GPL y también bajo otras licencias, incluida una comercial. Un bot lo pide en tu primer PR.

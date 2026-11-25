# PN1 · Burbuja «escribiendo» en la Conversación (RF-06.1)

**Fecha:** 2026-11-25 · **Fase:** petición nueva PN-1 (carril 2, interfaz) · **Requisitos:** RF-06.1 (PN.1 del diseño, `docs/arquitectura.md`). **Plan:** `docs/planes/peticiones-nuevas.md`, PN1. **Código:** `89e6396` y `a7512ca`, fusionados en `main` en `c8d479b`.

**Estado:** RED, GREEN, ronda de arreglos de G2 y G1 ×3 ✅ en `main`. G3 en el PC pendiente.

**Quién lo construyó:** opencode (sesión `ses_deb950b2fffe5TLbDQ1s3frPR8`, modelo GLM 5.2), encargado por Claude (sesión aa, CLAUDE.md §12). Su revisión interna no contó como puerta; las puertas G1, G2 y G3 las pasó Claude.

## Qué se construyó y por qué

Petición del usuario: mientras Dayana piensa, la Conversación de la ventana debe mostrar que está escribiendo, para no dejar la pantalla muda.

- Con el estado `thinking`, aparece una burbuja con el avatar quieto y tres puntos.
- `typing_visible(state)` (`view/conversation.rs`) devuelve `true` solo para `Some("thinking")`. `approval` y `speaking` tapan la burbuja, igual que en `combined` del demonio.
- La burbuja es hermana de `turns` dentro del `ScrolledWindow`, con `halign(Start)` y márgenes 18/12, para que quede alineada con las respuestas.
- La caja lleva `AccessibleRole::Status` y el nombre «Dayana está pensando». Los puntos llevan `Presentation`, para que el lector de pantalla no los anuncie por separado.
- El parpadeo es CSS (`@keyframes dayana-typing-blink`) y solo se activa con `gtk-enable-animations`, mediante la clase `dayana-typing-animated`. El estado base es `opacity: 1`, así que con las animaciones apagadas los puntos siguen visibles.

## Archivos

- `crates/dayana-ui/src/view/conversation.rs`: `typing_visible`.
- `crates/dayana-ui/src/window/conversation.rs`: la burbuja, su accesibilidad y el manejador de `gtk-enable-animations`.
- `crates/dayana-ui/src/window/style.css`: los puntos y el `@keyframes`.
- `crates/dayana-ui/tests/typing.rs` (nueva): la burbuja solo se ve mientras piensa.
- `crates/dayana-ui/tests/window_view.rs`: la prueba del CSS admite dos `@keyframes` (el del personaje y el de la burbuja) y exige exactamente dos `animation:`.

## Decisiones y desvíos

- Los puntos no se dejan en `opacity: 0.3` como estado base: a esa opacidad el contraste sería de unos 2,5:1, por debajo del 3:1 de WCAG 1.4.11. El 0,3 va solo dentro del `@keyframes`.
- Contraste alto: la burbuja muestra «•••» sin el CSS propio.

## Pruebas y verificación

- **RED de opencode:** `unresolved import dayana_ui::typing_visible`, que es el fallo esperado. Después, GREEN.
- **G1 de Claude en la rama:**
  - `cargo fmt` ✅ y `cargo clippy --all-targets --all-features -- -D warnings` ✅;
  - `cargo deny check` ✅;
  - `cargo tree -p dayana-ui` sin dependencias prohibidas;
  - 4 465 pruebas ×3 sin fallos;
  - `git ls-files -o -i --exclude-standard crates/` vacío;
  - 3 `allow(unsafe_code)`.

## Hallazgos de la revisión y cómo se resolvieron

G2 con riesgo bajo: `rust-reviewer`, `silent-failure-hunter` y `pr-test-analyzer`. Los tres APTO, sin CRÍTICO ni ALTO.

- **MEDIO, arreglados por opencode en una ronda (`a7512ca`) y verificados por Claude con `git diff` y G1:**
  - márgenes y alineación de la burbuja (`halign(Start)`, márgenes 18/12);
  - puntos con `opacity: 0.3` sin animación, por debajo de 3:1: la base pasa a 1;
  - rol `Status` para el lector de pantalla;
  - la prueba del CSS había perdido el conteo de `animation:`: vuelve a exigir 2.
- **BAJO sin arreglar:**
  - el manejador de `gtk-enable-animations` no se desconecta. Es el mismo patrón que `character.rs`, y la ventana vive una sola vez;
  - no hay prueba automática del ciclo de vida GTK (`reload` y `clear`). Va a la G3.

## Atajos (`shortcut:`) y pendientes

- Ninguno.
- Pendiente de G3: el ciclo de vida GTK (`reload` y `clear`) y que Orca anuncie «Dayana está pensando».

## Cómo comprobarlo a mano

1. En el PC, envía un mensaje desde la ventana: salen los tres puntos y la vista baja hasta el final.
2. Con una aprobación pendiente, la burbuja se oculta y sale la tarjeta de aprobación.
3. Con `gsettings set org.gnome.desktop.interface enable-animations false`, los puntos quedan quietos y visibles.
4. Con Contraste alto activado, la burbuja muestra «•••» sin el CSS propio.
5. Con Orca activo, al aparecer la burbuja se lee «Dayana está pensando».
6. Habla por voz con la ventana abierta: la burbuja también aparece mientras Dayana piensa.

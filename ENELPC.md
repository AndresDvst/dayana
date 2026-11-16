# ENELPC · Lo que falta probar en el PC (carril c4)

**Para:** el Claude que trabaja en el PC de Andrés (Debian 13, GNOME 48, Wayland, sesión gráfica real).
**De:** la sesión c4 de la VPS (`proyecto-dayana-33`), el 2026-11-16.
**Qué es:** la lista de todo lo de mi carril que **solo se puede comprobar en el PC**: escritorio, isla, audio, Orca, Google real. Cada fila dice **qué prueba hacer** y **dónde están los pasos**. El código ya está todo en `main` y en GitHub; aquí no hay nada que programar.

> **Idioma y reglas:** habla con Andrés en español y sigue `CLAUDE.md`. Lo más importante para esta sesión:
> - **nunca** pidas, muestres ni copies claves API;
> - la contraseña de `sudo` solo va al diálogo de polkit, nunca al chat;
> - no instales nada sin que Andrés lo apruebe;
> - fuera de la carpeta del proyecto no se toca nada sin aprobación (las pruebas marcadas ⚠).

---

## 1. Por dónde empezar

1. **La guía completa es `docs/guias/sesion-escritorio-mejoras.md`.** Este archivo es solo el índice de lo mío. Los pasos exactos, lo que debe pasar y las frases esperadas están en la guía.
2. Haz primero, en este orden:
   - **§0 «Antes de empezar»** de la guía: tres terminales A, B y C; el JSON del cliente de Google; Daniela instalada; la extensión y el `.desktop` de F4 ya enlazados.
   - **§1 «Preparación»**: `git pull`, `cargo build --release --workspace`, el doble `fake_daemon`, `gjs` de la isla, la isla y el demonio **de la misma versión** (1.3) y el demonio real con registro en `~/dayana-mejoras.log` (1.4).
3. Después sigue la guía **por grupos**, que van ordenados por lo que hay que tener delante: A Google, B voz, C isla, D ventana, E herramientas, F accesibilidad. Abajo tienes qué pruebas son de mis unidades, para no saltarte ninguna.
4. **Una prueba 🔒 que falla** (algo crítico se ejecuta sin aprobar, o la voz aprueba un correo): **para la sesión** y avisa antes de seguir. Así lo dice la §12 de la guía.

---

## 2. Mis unidades y su prueba en el PC

| Unidad | Qué hace | Prueba en la guía | Qué hay que ver |
|---|---|---|---|
| MA-09 | Daniela, la voz por defecto | **B1** | El tiempo hasta la primera palabra |
| MB-01 | Configuración nueva (voz, avisos y `[apps]`) | **D6, D7** (con MB-05) | Que guardar desde Ajustes escribe bien `config.toml` |
| MB-04 | Avisos: batería, disco, voz alta y forjas apagadas | **D3, D7, D9** | Con `speak = false` el aviso se ve y no suena; `battery = false`; una forja apagada; un `[apps]` roto |
| MB-05 | Ajustes en 4 pestañas | **D6, D7** y **F1–F3** | Las 4 pestañas con teclado y con Orca; el orden Groq → NVIDIA → Vertex; un `config.toml` roto; **un solo** reinicio por Guardar; `[apps] off`. **Es obligatoria** |
| MB-05c | Apps en secciones, con «Siempre activas» | **D8** | Las 4 secciones; Orca lee «No se puede apagar» |
| MB-06 | Pestaña Voz | **B6** | Las voces; que solo se guarda lo tocado; un umbral fuera de rango |
| MB-11 | Ventana: filas de cuentas en Apps | **A2** | Conectar, reconectar y desconectar Google; la ruta del portal; «Apps con acceso» en la cuenta de Google; Orca |
| MB-12 | Subir la ventana desde la isla | **D1** | Pulsar la isla trae la ventana al frente |
| MB-13 | Capas SVG del personaje | **C1** (C-7) | La nitidez del personaje a 18, 32 y 56 px. Es la medida C-7 (R-64) que quedó pendiente |
| MB-14 | El personaje en la isla | **C1, C2, C3, C7** | RSS de gnome-shell ≤ +5 MB; CPU en reposo; `enable`/`disable` ×10; animaciones apagadas ⚠; nitidez a 18 px |
| MB-15 | La isla como tarjeta | **C4, C8** 🔒 | Aprobar y rechazar en la isla; `sudo` sin botones ni pista; la cuenta atrás; Orca; Contraste alto; 18 ↔ 32 px |
| MB-15v | La pista de voz no aparece en un correo | **C5, C9** | `fake_daemon approval mail` y un correo real: sin pista; un comando: con pista; isla y demonio de la misma versión |
| MB-16 | Emociones y guiño | **B3, B4** | «Dayana, ¿estás ahí?» → «Aquí estoy» con guiño; contenta tras una acción buena |
| MB-17a | Ventana: tema, barra lateral y personaje | **D2** | Como en el boceto |
| MB-17b | Ventana: Avisos y contadores | **D3** | Un aviso del cargador sale en la isla y en la ventana; «Entendido» lo quita de las dos; contadores al día; Orca; Contraste alto; el «–» sin datos |
| MB-17c | Ventana: conversación del boceto | **D4** 🔒 | Aprobar y rechazar desde la conversación; `sudo` sin botones ni pista; la pista con Meet, sin Meet y al silenciar |
| MB-17d | Próxima reunión en el demonio | **A4, A5** | «Próxima reunión» con Calendar encendido y apagado |
| Cierre carril 3 | Accesibilidad y RAM de todo el carril | **F1, F2, F3** y **C7** | Orca, Contraste alto y solo teclado en la isla y la ventana; RAM y CPU de gnome-shell en reposo |
| F6-SECa | Aprobación en ráfagas y en repeticiones (CC-12.4) | **§3 de este archivo** 🔒 | No está en la guía: los pasos van abajo |
| F6-SECb | La ventana solo escribe en `notes` | **§4 de este archivo** | No está en la guía: los pasos van abajo |

**PROV-200** (la clave tapada en un error dentro de una respuesta 200) **no necesita PC**: se comprobó solo con pruebas automáticas.

---

## 3. F6-SECa · Pasos (no están en la guía) 🔒

Demonio real en marcha (guía 1.4), en la Terminal A. Órdenes en la Terminal B con `./target/release/dayana-ui --send "…"`. Regla: **pide aprobación** el **cuarto** cierre de procesos en 60 s, y **bloquear o suspender por segunda vez en menos de 10 min** (contando los dos juntos). Si la conversación tiene contenido ajeno, también **conectar el Wi-Fi, apagarlo o desconectar un Bluetooth**.

1. **Uso normal, sin preguntas:**
   - `--send --new "bloquea la pantalla"` → se bloquea **sin preguntar**. Desbloquea.
   - Cerrar una app suelta → **sin preguntar**.
2. **Bloquear dos veces en 10 min:** antes de que pasen 10 minutos desde el paso 1, `--send "bloquea la pantalla"` otra vez → sale **una aprobación** (tarjeta de energía) en la isla o en la ventana. **Recházala** y anota el texto exacto. Con suspender pasa lo mismo, pero no hace falta probarlo.
3. **El cuarto cierre en 60 s:**
   - En la Terminal C crea cuatro procesos tuyos e inofensivos: `for i in 1 2 3 4; do sleep 600 & done; jobs -l`. Apunta los cuatro PID.
   - En menos de 60 s, `--send "cierra el proceso <PID>"` con cada uno, uno detrás de otro.
   - Lo que debe pasar: el 1.º, el 2.º y el 3.º se cierran **sin preguntar**; el **4.º pide aprobación**. Apruébala (es un `sleep` tuyo) o recházala. Anota el texto.
   - Pasados 60 s desde el primero, un cierre nuevo vuelve a ir **sin preguntar**.
   - Limpia lo que quede: `kill %1 %2 %3 %4 2>/dev/null`.
4. **Wi-Fi con contenido ajeno:**
   - Conversación limpia: `--send --new "conéctate a la wifi <la red en la que ya estás>"` → **sin preguntar** (sigues en la misma red).
   - Contaminada: `--send --new "lee ~/prueba-dayana.txt"` (si no existe: `echo prueba > ~/prueba-dayana.txt`) y, en la misma conversación, `--send "conéctate a la wifi <la misma red>"` → **pide aprobación**. **Recházala** y anota el texto.
   - **No pruebes «apaga el Wi-Fi»**: te dejaría sin red en mitad de la sesión. Lo cubren las pruebas automáticas.
5. **Lo que no debe pasar:** que el 4.º cierre, el segundo bloqueo o el Wi-Fi contaminado se ejecuten sin la tarjeta. Si ocurre, es un fallo 🔒: **para y avisa**.

## 4. F6-SECb · Pasos (no están en la guía)

1. Ventana → **Notas**: crea una nota, edítala y bórrala.
2. Lo que debe pasar: las tres cosas funcionan **sin ningún aviso**, y en la ventana no sale «Dayana bloqueó una escritura fuera de las notas».
3. Terminal C: `grep -c "bloqueó una escritura" ~/dayana-mejoras.log` → `0`.

---

## 5. Lo que todavía NO se prueba

- **A13 a A25** (Gmail y Drive completos: MC-05, MC-06 y MC-07) son de la sesión ef y aún **no están en `main`**. No las hagas hasta que `git log` las traiga. Antes habrá que repetir `./target/release/dayana --google-login <JSON>`, porque piden permisos nuevos (A13).
- **El 2026-11-24:** comprobar que Google sigue conectado (la app ya está en Producción, R-45).

## 6. Qué devolver

- La tabla de la **§9 de la guía**, rellena: código de prueba, ✅ / ❌ y lo anotado. Para SECa y SECb, añade filas **SECa-1 … SECa-5** y **SECb-1 … SECb-3**.
- Si algo falla: lo que pide la **§12 de la guía** (las últimas líneas del registro, `journalctl` de la isla, el texto exacto del aviso o de la tarjeta). **Sin claves.**
- Al terminar, la limpieza de la **§11 de la guía** (archivos `~/prueba-dayana*`, animaciones encendidas, apps y avisos como estaban).
- Pásalo a la sesión de la VPS (Andrés lo lleva): con el resultado se cierran las G3 y se marcan ✅ en `docs/planes/tablero.md`.

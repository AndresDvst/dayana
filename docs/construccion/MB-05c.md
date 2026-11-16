# MB-05c · Pestaña Apps en secciones (CC-11.8)

**Fecha:** 2026-11-16 · **Fase:** Mejoras PC, carril 1 (`proyecto-dayana-ef`) · **Riesgo:** medio · **Plan:** `docs/planes/mejoras-pc-plan.md` (decisión del G0 sobre MB-05 y MB-11). **Requisitos:** RF-06.7; decisión del usuario CC-11.8 (`REQUERIMIENTOS.md`, CC-11, punto 8). **Rama:** `mb-05c` (worktree `.worktrees/MB-05c`). Commits: `752415a` (RED), `2fe6a81` (GREEN) y `4840537` (arreglos de la G2). La fusión en `main` la hace el orquestador.

**Estado:** terminada en la rama. G1 pasada y G2 cerrada sin CRÍTICO ni ALTO abiertos. **G3 en el PC pendiente** (ver «Cómo comprobarlo a mano»).

**Por qué existe:** MB-05 dejó la pestaña Apps como una lista plana, y CC-11.8 pide secciones. Lo detectó el orquestador después de fusionar MB-05. Ningún revisor ni la G3 de requisitos lo vieron.

## Qué se construyó y por qué

- **Secciones (CC-11.8):** `AppSection { Media, Desktop, Google, Dev }` con `AppSection::ALL` y `section_title`, en `crates/dayana-ui/src/view/settings.rs`.
- **Una sola tabla app → sección:** `section_of` (match exhaustivo, sin `_ =>`) y `DISPLAY_ORDER`, el orden de CC-11.8. Su longitud la comprueba el compilador. `apps_in(section)` sale de esas dos cosas, sin otra tabla.
- **Nombres nuevos (CC-11.8):** `app_label` (match exhaustivo) sustituye a la función privada `label()` de `apps.rs`. Cambian a «Música y YouTube», «Abrir y cerrar apps», «Mirar la pantalla» y «Calendar» (antes «Música», «Abrir apps», «Pantalla» y «Calendario»).
- **«Siempre activas»:** `ALWAYS_ON`, con 10 nombres: Archivos, Abrir carpetas, Notas, Fondo de pantalla, Webs, Portapapeles, Volumen, Energía, Procesos y Batería. «Fondo de pantalla» se llama así porque CC-11.8 dice «fondo».
- **Ventana (`crates/dayana-ui/src/window/settings/apps.rs`):** un grupo con título por sección, y un grupo «Siempre activas» con filas sin interruptor: `activatable(false)` y subtítulo «No se puede apagar». Las filas fijas son accesibles con Orca.
- **Interruptores:** se colocan con `switches[app as usize]`. El `Vec` sigue en el orden de `App::ALL`, así que `set_apps`, `apps_shown` y el borrador no cambian. El índice es seguro porque la lista es la misma que la macro `apps!` y hay una prueba en `config.rs`.

## Archivos

- `crates/dayana-ui/src/view/settings.rs`: `AppSection`, `DISPLAY_ORDER`, `section_of`, `section_title`, `apps_in`, `app_label` y `ALWAYS_ON`.
- `crates/dayana-ui/src/window/settings/apps.rs`: grupos por sección, «Siempre activas» y colocación de los interruptores por posición.
- `crates/dayana-ui/tests/window_view.rs`: 6 pruebas nuevas (orden de secciones, agrupación según CC-11.8, `DISPLAY_ORDER` completa y sin repetidos, nombres en el orden de `App::ALL`, ninguna app en «Siempre activas» y la lista de 10 nombres).

## Decisiones y desvíos respecto al plan

- **Una sola fuente de verdad:** al principio había dos (`apps_of` y `section_of`). En la G2 se unificaron en `DISPLAY_ORDER` + `section_of`.
- **Sin interruptores sin colocar en silencio:** al principio se buscaba el interruptor con `find` + `if let`, y si no aparecía quedaba sin colocar sin avisar. Ahora se indexa por posición.
- **Gmail y Drive, aún sin `App`:** ninguna sección los tiene. Cuando la unidad que añada `App::Gmail` (MC-02) entre, no compilará hasta que tenga su sección (`AppSection::Google`). Es lo que se quiere.
- **Se descartó:** un `Vec` nuevo ordenado por sección, y guardar los interruptores por nombre.

## Pruebas y verificación

- **G1:** `cargo fmt --all -- --check` y `cargo clippy --all-targets --all-features -- -D warnings`, sin avisos. `cargo test --workspace`: 3 595 pruebas en verde.
- **G2:** R, SF, PT y TD. 0 CRÍTICO y 0 ALTO.
- **Arreglos de la ronda (MEDIO):** dos fuentes de verdad, unificadas (R, SF y TD); un interruptor que podía quedar sin colocar en silencio, indexado por posición (R, SF y TD).
- **Arreglos de la ronda (BAJO):** las 10 etiquetas de las apps atadas con un `assert_eq!`; ninguna `app_label` en `ALWAYS_ON`; prueba de `AppSection::ALL`; filas fijas accesibles.
- **BAJO sin arreglar:** el grupo de solo descripción (SF, B3) y partir `widgets()` (R, B4). Se dejan para la limpieza de la fase.

## Hallazgos de la revisión y cómo se resolvieron

- Fuentes de verdad duplicadas (R, SF, TD): **arreglado**, una sola tabla.
- Interruptor sin colocar sin aviso (R, SF, TD): **arreglado**, colocación por posición.
- Etiquetas y `ALWAYS_ON` sin prueba (PT): **arreglado**, con `assert_eq!` y pruebas nuevas.
- Filas fijas no accesibles con Orca (PT): **arreglado**, con subtítulo «No se puede apagar».

## Atajos (`shortcut:`) y pendientes

- Ningún `shortcut:` nuevo en este cambio.
- **Pendiente:** la G3 en el PC (ver abajo).
- **Pendiente para MC-02:** `App::Gmail` y `App::Drive` necesitan su sección (`AppSection::Google`) y su nombre en `app_label`. Si no, no compila.

## Cómo comprobarlo a mano

**G3 en el PC, obligatoria:**
1. Ver las 4 secciones en el orden de CC-11.8 y el grupo «Siempre activas».
2. Las filas de «Siempre activas» no se activan, y Orca lee «No se puede apagar».
3. Apagar y encender una app de cada sección, guardar, y comprobar `[apps] off` en `~/.config/dayana/config.toml`.

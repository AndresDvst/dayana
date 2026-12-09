# Plan: instalador (#145), cierre del #152 y publicación (#96, #99)

> Escrito por `planner` el 2026-12-09. **Falta el G0 de Andrés: no se implementa nada antes.**
>
> El #145 sigue a D4-T10 (`docs/planes/cierre-D4.md:28`), con lo que Andrés decidió el 2026-12-09:
> - va después de cerrar Windows;
> - la lista de modelos es fija y se regenera desde models.dev en cada versión;
> - para corregir respuestas hay un solo resumen final, con «corregir».

## 0. Qué hay y qué falta

### #145, instalador

**Hecho:**
- `Read-Answer`, en `install.ps1:763`.
- Las claves se piden sin eco y con 3 intentos (`:810-829`).
- La ayuda de Vertex (`:885`).
- El guardado por stdin (`:947`).

**Falta:**
1. **El orden.** Hoy se piden primero los 3 proveedores y al final las claves (`:871-903`). Debe ser proveedor → modelo → clave seguidos; en Vertex, además proyecto y región.
2. **Los 3 proveedores son obligatorios** en el bucle (`:871`) y en `setup.rs:261`. `config.rs:730` ya acepta de 1 a 3, y Ajustes acepta 1 (`dayana-win-ui/src/settings.rs:229`).
3. **El proveedor se elige escribiendo su nombre** (`:875`). Debe elegirse por número.
4. **El modelo también se escribe** (`:880`). Debe elegirse por número, con una opción «otro».
5. **No hay pasos numerados** ni un resumen final con «confirmar / corregir».
6. **Vertex «no deja salir»**: 3 respuestas inválidas acaban en `throw` (`:886`). Lo decide D1.

Con la fase 6, `install.sh` (#57) copiará el mismo flujo. Solo se le añade una subtarea al #57.

### #152, pruebas y G1

**Hecho:** de 54 ejecutables se pasa a 8, y `scripts/g1.sh` tiene resumen.

**Abierto en `g1.sh`:**
- Un paso con 0 pruebas pasadas tiene que contar como fallo (`:33-40`, `:65`).
- El paso `unsafe` debe compararse con una lista de excepciones (`:81-83`).
- Esperar a tener RAM, con `/proc/meminfo` y un tope (`:28-30`).
- `timeout` en cada paso.
- Quitar el `2>/dev/null` y comprobar que existe `Cargo.toml` (`:9`).
- `flock` (`:17`).
- Quitar `build-L` (`:76`).
- Un `trap` que avise de «FIN INTERRUMPIDO».
- Un mínimo de pruebas por paso.
- Avisar si un paquete de Wine sale con 0 ejecutables.

**Abierto en `tests/it`:**
- El `allow(expect_used)` de `it/main.rs:16` debe ir en cada archivo.
- Hay comentarios con rutas viejas: `command.rs:234`, `voice_loop.rs:1815`, `meet.rs:14`, `turn.rs:4476`, y los que salgan con `grep`.
- Las comprobaciones «NO contiene» deben llevar también una positiva o `pin_dispatchers()`.

**Documentos:** `--test it -- <módulo>::` y el aviso del filtro por subcadena.

**Verificación:**
- `it` ×10 con carga.
- Los módulos de Windows, uno a uno en Wine.
- `cargo deny` en `main`.

**Descartado:** quitar los 5 ejecutables vacíos en Windows.

### #99, README público

**Hecho:**
- README en español y en inglés.
- Donaciones, redes y `FUNDING.yml`.
- El aviso «Próximamente».

**Falta:**
- **Capturas reales** de la isla y de la ventana.
- **La URL del instalador.** Hoy `irm … | iex` **no puede funcionar**, porque `install.ps1` espera un paquete local con `SHA256SUMS` (`:7`, `Get-VerifiedPackage` en `:1281`). Hace falta una *release* de GitHub (D2). Mientras tanto se queda «Próximamente».

### #96, publicación

**Hecho:**
- El repositorio es público y la historia está limpia.
- Los ajustes del repositorio están puestos.
- Los issues están migrados y los avisos, en borrador.
- La solicitud a Codex está enviada.

**Falta:**
- El CLA obligatorio en la regla de `main`.
- Archivar `Dayana-Agent` y cambiar los `origin`.
- Las URL `Dayana-Agent` que quedan (`publicacion.md:13`).
- Poner al día `publicacion.md` (`:51-58`).
- La consulta legal del CLA: solo bloquea los PR externos.

## 1. Unidades

### I-T1 · #145 · `--init-config` acepta de 1 a 3 proveedores
- **Cambio:** `setup.rs:261` pasa a `!(1..=3).contains(..)`.
- **Pruebas** en `tests/it/setup_cli.rs`: se acepta 1 y 2; se rechaza 0 y 4; Vertex sigue exigiendo proyecto y región.
- **Quién:** Grok composer-2.5.
- **Riesgo:** bajo.
- **G2:** RR, SFH y PTA.

### I-T2 · #145 · Script que regenera la lista de modelos
- **Qué hace** `scripts/models-list.sh` (nuevo):
  - lee models.dev **en la VPS**, al preparar la versión;
  - se queda con unos 10 modelos por proveedor con herramientas;
  - escribe `$ModelChoices` en `install.ps1`, entre marcas;
  - valida cada nombre con la regex de `:880`.
- **Pruebas:** un `test-models-list.sh` con un JSON de *fixture*, sin red.
- **Quién:** gan-generator.
- **Riesgo:** medio.
- **G2:** shell-reviewer, SFH, PTA y SEC.

### I-T3 · #145 · Rehacer `Get-InstallAnswers` (`:849-907`)
- **El flujo nuevo:**
  1. «Paso N de M».
  2. `Read-Choice`, con lista numerada.
  3. Por cada proveedor: proveedor → modelo (con «otro») → en Vertex, proyecto y región → clave con `Read-ApiKey`.
  4. «¿Añadir otro de respaldo?», hasta 3 proveedores.
  5. El STT.
  6. Un resumen sin claves («clave: sí/no»), con «confirmar o corregir».
- **Al corregir** se vuelve a empezar y se desechan los `SecureString` (`Dispose`).
- **Los colores**, solo con `Write-Host -ForegroundColor`.
- **Contratos en Rust:**
  - cada clave se pide con `-AsSecureString`;
  - el resumen no contiene ninguna variable de clave;
  - hay entre 1 y 3 `provider=`;
  - las listas salen de `$ProviderKinds` y `$ModelChoices`;
  - ninguna lectura usa cmdlets que respeten `-WhatIf`.
- **En el PC:**
  - antes, una sonda de una línea (`ParseFile` y `Write-Host -ForegroundColor`);
  - después, `-WhatIf` sin elevar;
  - la instalación real con UAC (con 1 proveedor, con 3 y con un «corregir») **con Andrés**.
- **Quién:** gan-generator.
- **Riesgo:** alto (secretos).
- **G2:** completa, con SEC.

### I-T4 · #99/#96 · Instalación de un comando (solo si D2 = a)
- **Qué:**
  - una *release* con el zip y `SHA256SUMS`;
  - un arranque `get.ps1` que descarga de una URL fija, comprueba el sha256 fijado (con el `Get-Sha256Hex` de .NET, `install.ps1:202`), descomprime en `%TEMP%` y ejecuta `install.ps1`.
- **Archivos:** `get.ps1`, `scripts/build-windows.sh` y los dos README.
- **Contratos:**
  - solo HTTPS;
  - el sha256 se comprueba antes de descomprimir;
  - sin `Invoke-Expression` de nada descargado.
- **Quién:** gan-generator.
- **Riesgo:** alto.
- **G2:** SEC, SFH y PTA.

### I-T5 · #152 · Los arreglos de `g1.sh` del §0
- **Comprobación:** 7 líneas `== EXIT` como mínimo, y una rotura temporal tiene que dar fallo.
- **Quién:** Grok composer-2.5.
- **Riesgo:** bajo.
- **G2:** shell-reviewer y SFH.

### I-T6 · #152 · Lo abierto en `tests/it`
- **Qué:** el `allow` por archivo, las rutas viejas y las comprobaciones negativas con su positiva.
- **Comprobación:** G1 completa y una rotura temporal.
- **Quién:** Grok composer-2.5.
- **Riesgo:** bajo.
- **G2:** RR y PTA.

### I-T7 · #152 · Verificación y documentos
- **Qué:** `it` ×10, Wine módulo a módulo, `cargo deny` y las guías.
- **Quién:** la sesión.
- **Riesgo:** bajo.
- **Al terminar:** se cierra el #152.

### I-T8 · #96 · Las URL `Dayana-Agent` → `dayana`
- **Qué:** cambiar las URL y marcar en `publicacion.md` lo que ya está hecho.
- **Comprobación:** `git grep -n Dayana-Agent -- NOTICE README*.md .github docs/guia docs/en` sale vacío.
- **Quién:** doc-updater.
- **Riesgo:** bajo.

## 2. Orden y choques

- **`install.ps1`:** I-T2 (el bloque entre marcas) → I-T3 → I-T4.
  - Antes tienen que estar en `main` todas las ramas que tocan `install.ps1`; hoy, D4-T3, D4-T4, D4-T12 y W1-T7 ya lo están.
  - I-T3 no empieza mientras quede abierta una rama que toque `install.ps1`.
- **I-T1 va antes que I-T3.**
- **El #145 entero va después de cerrar Windows.**
- **I-T5 a I-T8** son independientes y pueden ir ya.
  - I-T6 choca con cualquier rama que toque `tests/it/*.rs`: va lo más tarde posible.

## 3. Lo que bloquea cerrar el #96

1. El CLA obligatorio en la regla de `main`: **Andrés**.
2. Archivar `Dayana-Agent` y cambiar los `origin`: lo prepara la orquestadora y lo hace **Andrés**.
3. I-T8: una sesión.
4. Las capturas del README: **Andrés**, o la orquestadora con su permiso.
5. La consulta legal del CLA: **Andrés**. Solo bloquea los PR externos.
6. I-T4: no bloquea.

## 4. Decisiones de Andrés

| # | Pregunta | Recomendación |
|---|---|---|
| D1 | Vertex sin proyecto en el instalador: ¿Enter vacío deja Vertex fuera y avisa de que se ponga en Ajustes, o sigue como hoy? | Dejarlo fuera y avisar |
| D2 | Instalación de un comando en Windows: ¿una *release* con `get.ps1` y el sha256 fijado, o «Próximamente» hasta tener firma de código? | La *release* con `get.ps1` |
| D3 | ¿La lista de modelos solo con los que admiten herramientas? | Sí |
| D4 | Al corregir, ¿se vuelven a pedir también las claves? | Sí |
| D5 | ¿Se cierran el #96 y el #99 con los puntos 1-4 del §3, sin esperar a la consulta legal? | Sí |

## 5. Descartado

- Volver atrás paso a paso en el instalador.
- Consultar models.dev durante la instalación.
- Quitar los 5 ejecutables vacíos en Windows.
- Rehacer `fase-6.md`.
- Menús con flechas.

## Decidido por Andrés (2026-12-09)

- D1: Vertex sin proyecto queda fuera y se avisa.
- D2: *release* de GitHub y `get.ps1` (I-T4 entra).
- D3: solo modelos con herramientas.
- D4: «corregir» pide de nuevo las claves.
- D5: el #96 y el #99 se cierran sin esperar a la consulta legal.
- **G0 aprobado (2026-12-09).** Se implementa en sesiones nuevas que da Andrés.

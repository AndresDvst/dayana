# Código abierto · decisiones y reglas para contribuir

**Fecha:** 2026-12-03. **Quién decide:** Andrés. **Estado:** ⬜ anotado. Se construye cuando Andrés dé la señal.

El repositorio **sigue privado** (CC-04). Hacerlo público es otra decisión de Andrés, que necesita su aprobación (CLAUDE.md §3.6).

## 1. Decisiones de Andrés

- **Objetivo:** Dayana será de código abierto. Las reglas para contribuir se ponen **desde ahora**, aunque hoy solo trabaja Andrés.
- **Licencia: GPL-3.0-or-later, con un término adicional de atribución.** La sección 7(b) de la GPL-3.0 permite exigir que se conserve la atribución del autor.
  - Toda obra que contenga Dayana o se base en ella conserva la atribución a Andrés y el enlace al proyecto en sus avisos legales (por ejemplo, en «Acerca de»).
  - El texto exacto está en las dudas de §4.
- **Uso comercial:**
  - Lo permite la GPL y **no se obliga a pagar**.
  - Andrés quiere que se **reconozca** que el producto nace de Dayana. Eso es obligatorio por la atribución.
  - Se invita a hacer una **donación voluntaria**.
- **CLA** (decidido el 2026-12-04): [`CLA.md`](../../CLA.md). La licencia comercial aparte sigue para después.
- **CLAUDE.md se divide en dos** (hecho en el #20, 2026-12-04):
  - **Uno público**, con las reglas para cualquier colaborador: normas de código, puertas, seguridad y commits.
  - **Uno privado fuera del repositorio**, que Claude también carga, con lo de Andrés: el rol de orquestador, la VPS, opencode, las sesiones y el `push` directo.
- **Idioma: bilingüe en la entrada.**
  - README y CONTRIBUTING, en español y en inglés.
  - Issues y PR, en cualquiera de los dos idiomas.
  - Lo demás sigue en español; CC-03 no cambia.
- **Contribuciones hechas con IA:** se permiten si **se declaran**, en el PR o con `Co-Authored-By`. Pasan las mismas puertas que las demás, y quien las envía responde de ellas.

## 2. Qué se entrega (cuando Andrés dé la señal)

| Archivo | Qué | Quién |
|---|---|---|
| `LICENSE` | El texto íntegro de la GPL-3.0, tal cual lo publica gnu.org | `doc-updater` |
| `NOTICE` | El copyright de Andrés y el término 7(b) de atribución | `doc-updater`; lo revisa Andrés |
| `CONTRIBUTING.md` y `CONTRIBUTING.en.md` | Cómo contribuir. Ver la lista de contenidos debajo | `doc-updater` |
| `README.md` y `README.en.md` | Entrada bilingüe: licencia, atribución, donaciones y enlaces a los `PROGRESO-*.md` | `doc-updater` |
| `SECURITY.md` | Cómo avisar en privado de un fallo de seguridad (Dayana ejecuta comandos en el PC) | `doc-updater` |
| `.github/` | Plantilla de PR (casilla de IA y puertas pasadas) y `FUNDING.yml` | `doc-updater` |
| `Cargo.toml` de cada crate y `metadata.json` de la isla | `license = "GPL-3.0-or-later"`, sin que falle `cargo deny check` | `gan-generator` o `build-error-resolver`, con su G1 |
| `CLAUDE.md` público y privado | Dividir el actual | El orquestador |

**Qué lleva `CONTRIBUTING`:**
- el idioma;
- las normas de código (CC-03);
- las puertas: `fmt`, `clippy`, `test` y `deny`;
- la seguridad: RF-05 y los secretos;
- multi-SO: no romper otro SO;
- el formato de los commits;
- cómo declarar la IA.

También lleva el CLA.

## 3. Antes de hacer público el repositorio (más adelante)

- **Auditar el historial**, que tiene 1 156 commits. Lo encontrado el 2026-12-03:
  - la IP de Tailscale en 2 archivos;
  - la ruta de la carpeta personal en 8;
  - direcciones `@gmail.com` en 7, por revisar si son de Andrés o de pruebas;
  - ids de sesiones de opencode en las bitácoras y los planes (el «72» de antes contaba palabras como `uses_`).
  - Quitados de los archivos actuales en el #21 (2026-12-04); queda el historial.

  Todo esto está en el #21.
  
  Además hay que buscar secretos con una herramienta como `gitleaks`, cuya instalación necesita aprobación.
- **Se publica la historia limpiada:** ver [`publicacion.md`](publicacion.md).
- **Consulta legal recomendada** sobre el CLA, la licencia comercial y el copyright del código escrito con IA. En algunos países, lo generado por IA sin suficiente aporte humano puede no tener copyright.
- **CC-04 en REQUERIMIENTOS:** cambiado en la v0.41.

## 4. Dudas para Andrés

Ninguna abierta.

**Resuelta (2026-12-04):** **CLA**, no DCO.

**Resueltas (2026-12-03):**
- **Donaciones** (cambiado el 2026-12-04): GitHub Sponsors, Buy Me a Coffee y Patreon; los enlaces, en [`.github/FUNDING.yml`](../../.github/FUNDING.yml).
- **Código de conducta:** Contributor Covenant 2.1.
- **Contacto** (2026-12-04): correo de contacto (provisional; después, uno corporativo), en `CODE_OF_CONDUCT.md`, `SECURITY.md` y los README (para empresas y colaboraciones). Ya no bloquea la publicación: solo falta el visto bueno final de Andrés.
- **Atribución:** «Basado en Dayana, de Andrés Campos (https://github.com/AndresDvst/dayana)».

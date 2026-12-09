# Publicación de Dayana en `AndresDvst/dayana` (#96)

Lista de comprobación. Se marca al ejecutar. **Nada de esto se hace sin el visto bueno final de Andrés**.

## 0. Condiciones previas

- [x] Correo de contacto (provisional; después, uno corporativo) en `CODE_OF_CONDUCT.md`, `SECURITY.md` y los README (#16). Ya no bloquea la publicación.
- [ ] `CLA.md` y `CLA.en.md` se publican tal cual (decidido por Andrés). La consulta legal no bloquea la publicación: ver §2.
- [x] README público aprobado (#99).
- [x] Donaciones (2026-12-04): GitHub Sponsors, Buy Me a Coffee y Patreon, en `.github/FUNDING.yml` y los README. Al publicar, comprobar que el botón *Sponsor* sale y que los tres enlaces abren.
- [ ] Ramas y worktrees en curso fusionados en `main`. `filter-repo` cambia todos los hashes: lo que quede fuera habrá que trasladarlo con `git format-patch` y `git am`.
- [x] Atribución de `NOTICE`, `README*.md` y `codigo-abierto.md`: `AndresDvst/dayana` (decidido por Andrés).
- [x] El día de publicar, cambiar las demás URL `AndresDvst/Dayana-Agent` en `.github/ISSUE_TEMPLATE/config.yml`, `docs/en/install.md`, `docs/guia/instalar.md` y `docs/guia/problemas.md` (incluida la carpeta `cd Dayana-Agent`). Comprobación: `git grep -n "Dayana-Agent" -- NOTICE README*.md .github docs/guia docs/en` sale vacío. Ya estaba hecho; comprobado el 2026-12-09.
- [x] Los `#n` de la historia se quedan, con nota en `CONTRIBUTING*.md` (decidido por Andrés).
- [ ] Limpiar los documentos internos que se publican (`docs/planes/tablero.md` y otros `docs/planes/*`): sin nombres de sesiones (E1-E5, orquestadora), VPS, PC ni rutas internas. Lo hace la orquestadora.

## 1. Repetir la limpieza de la historia

Se hace sobre el `main` del día, en un clon nuevo dentro de `.worktrees/` (fuera de git). El archivo de sustituciones es privado: `.privado/publicacion/reemplazos.txt`.

Desde la raíz del proyecto:

```bash
R="$PWD"
git clone --no-local --single-branch --branch main --no-tags "$R" .worktrees/dayana-publico   # la carpeta no debe existir
cd .worktrees/dayana-publico
git filter-repo --replace-text "$R/.privado/publicacion/reemplazos.txt" \
                --replace-message "$R/.privado/publicacion/reemplazos.txt"
```

Verificación (si algo no cumple, no se sube):

- [ ] El árbol final es igual que el de `main`: `git rev-parse HEAD^{tree}` coincide con `git -C "$R" rev-parse main^{tree}`. Si difiere, `main` todavía tiene datos que sustituir: se arregla en `main` y se repite.
- [ ] Autores y *committers* solo con correo `noreply`: `git log --all --format='%ae%n%ce' | grep -v 'noreply' | sort -u` sale vacío (revisar las líneas `Co-Authored-By` aparte).
- [ ] Búsqueda en contenido y mensajes; cada coincidencia se revisa una a una (las conocidas de la pasada 2 son fixtures falsas y datos acordados). El correo de contacto está permitido **solo** en `CODE_OF_CONDUCT.md`, `SECURITY.md`, `README.md`, `README.en.md` y la referencia del README (`docs/mockup/readme/README.borrador.md` y `mockup.html`); `gitleaks` no señala correos.
  ```bash
  P='(@|%40)(gmail|hotmail|outlook)\.com|/home/[a-z][a-z0-9_-]+|C:\\+Users\\+[A-Za-z]|100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\.[0-9]+\.[0-9]+|S-1-5-21-[0-9]|AIza[0-9A-Za-z_-]{30}|sk-[A-Za-z0-9_-]{20}|gh[pousr]_[A-Za-z0-9]{30}|desktop-[a-z]*[0-9][0-9a-z]{3,}'
  git log --all -p --text --format= -- . ':!CODE_OF_CONDUCT.md' ':!SECURITY.md' ':!README.md' ':!README.en.md' ':!docs/mockup/readme/README.borrador.md' ':!docs/mockup/readme/mockup.html' | grep -nE "$P"   # contenido
  git log --all --format='%B' | grep -nE "$P"                                                    # mensajes
  C=$(grep -ohE '[A-Za-z0-9._-]+@[A-Za-z0-9.-]+\.[a-z]+' SECURITY.md | head -1)                    # el contacto vigente
  git log --all -p --text --format= -- CODE_OF_CONDUCT.md SECURITY.md README.md README.en.md docs/mockup/readme/README.borrador.md docs/mockup/readme/mockup.html | sed "s/${C:?sin contacto}/(contacto)/g; s/${C/@/%40}/(contacto)/g" | grep -nE "$P"
  ```
- [ ] Nunca se versionaron: `git log --all --name-only --format= -- .privado CLAUDE.local.md '*secrets.toml' '.env*'` sale vacío.
- [ ] `gitleaks` (instalado, 8.16.0), **siempre con `--redact`**, en el proyecto y en el clon limpio:
  `gitleaks detect --source . --log-opts=--all --redact --no-banner -r <informe.json> -f json`
  El 2026-12-04 salen 9 hallazgos en cada uno, todos valores de prueba del ocultador de secretos (`gmail_text.rs`, `gmail_tests.rs`, `logging.rs`). Cualquier otro se revisa; si es real, se rota antes de publicar.
- [ ] Segunda lectura de los documentos que describen el entorno propio (`docs/construccion/`, `docs/planes/`, `docs/guias/`, `.claude/agents/`): nombres de equipos, de nube y de cuentas.

## 2. Crear y ajustar el repositorio

- [ ] Crear **privado** al principio y subir solo `main`:
  `gh repo create AndresDvst/dayana --private` y, desde el clon, `git push https://github.com/AndresDvst/dayana.git main`.
- [ ] Comprobar en un clon recién descargado: G1 (`fmt`, `clippy`, `test`, `deny`).
- [ ] Descripción y *topics*:
  `gh repo edit AndresDvst/dayana --description "Voice-controlled personal AI agent for the desktop (Windows, Linux/GNOME), written in Rust" --add-topic rust,ai-agent,voice-assistant,desktop,gnome,windows,wake-word,llm`
- [ ] Etiquetas: `gh label clone AndresDvst/Dayana-Agent --repo AndresDvst/dayana`. Hitos: a mano (Windows, Open source, Multi-OS, G3 fixes, Phase 6 · Installer).
- [ ] *Settings → Actions → General*: permisos del `GITHUB_TOKEN` en solo lectura por defecto, y aprobación obligatoria para los flujos de colaboradores nuevos.
- [ ] CLA (`.github/workflows/cla.yml`):
  - crear antes del primer PR la rama `cla-signatures` con `signatures/version1/cla.json` = `{"signedContributors": []}` (la acción no la crea), **sin protección** ni *ruleset*;
  - si se limitan las acciones permitidas, autorizar `step-security/contributor-assistant-github-action` en el SHA fijado;
  - exigir la comprobación `CLA` en la protección de `main` (aparece tras la primera ejecución);
  - probar con un PR de una segunda cuenta **cuando el repositorio ya sea público**: en privado, la acción exige una suscripción de pago a StepSecurity y falla;
  - comprobar que `cla.yml` valida (sin error en la pestaña *Actions*) y corre en ese PR de prueba;
  - la acción solo lee los primeros 30 comentarios del PR: una firma posterior se anota a mano en el JSON o se abre un PR nuevo;
  - antes de fusionar un PR, mirar que quien lo abre cuadre con los autores de los commits: el CLA se fía de esos metadatos y no mira los `Co-authored-by`.
  - **Riesgo aceptado / al publicar** (hallazgos MEDIO y BAJO de la G2 de `cla.yml`, #103; no bloquean):
    - el enlace del CLA apunta a `blob/main`; si cambia el texto, pasar a `signatures/version2`;
    - al relanzar, la acción elige la última ejecución por nombre de rama: dos forks con la misma rama pueden cruzarse;
    - grupo de concurrencia global y `recheck` abierto a cualquiera: más de 100 pendientes se cancelan;
    - el nombre git de un autor sin cuenta se inserta sin escapar en el comentario del bot;
    - proteger `main` desde que se publique, sin la app de Actions en las excepciones (`contents: write`); al exigir la comprobación `CLA`, fijar su origen y revisar los PR que toquen `.github/`;
    - la acción es una copia mantenida por StepSecurity, no un fork de GitHub: subir el SHA cuando publiquen versión;
    - comprobar que un `FUNDING.yml` todo comentado no deja aviso en GitHub.

**Antes de aceptar la primera contribución de fuera (bloquea ese PR, no la publicación):**

- [ ] Consulta legal sobre el CLA (cesión a la futura empresa, idioma que prevalece, aportes hechos con IA). Hasta entonces no se fusiona ningún PR externo.

**Al hacerlo público** (con el visto bueno final):

**Orden:** primero el `push` de la historia y **después** la *push protection*. Con ella activa antes, GitHub puede rechazar el `push` por los 9 valores de prueba que señala `gitleaks`. Si aun así bloquea (algunas cuentas la traen activa para repositorios públicos), la salida es `.github/secret_scanning.yml` con `paths-ignore` para `crates/dayana/src/gmail_text.rs`, `crates/dayana/src/gmail_tests.rs` y `crates/dayana/src/logging.rs` ([documentación](https://docs.github.com/en/code-security/how-tos/secure-your-secrets/customize-leak-detection/exclude-folders-and-files)). Excluye archivos enteros, y un `.gitleaks.toml` no le afecta. Si algún día se añade `gitleaks` en CI, la lista de permitidos (`.gitleaksignore` con las huellas del informe, tomadas de la historia ya publicada) entra **antes** que el flujo.

- [ ] `gh repo edit AndresDvst/dayana --visibility public`
- [ ] *Secret scanning* y *push protection*: `gh api -X PATCH repos/AndresDvst/dayana -f 'security_and_analysis[secret_scanning][status]=enabled' -f 'security_and_analysis[secret_scanning_push_protection][status]=enabled'` (la `gh` 2.46 instalada no tiene opción propia)
- [ ] Avisos privados de vulnerabilidades (los pide `SECURITY.md`): `gh api -X PUT repos/AndresDvst/dayana/private-vulnerability-reporting`
- [ ] Dependabot, alertas y arreglos de seguridad: `gh api -X PUT repos/AndresDvst/dayana/vulnerability-alerts` y `gh api -X PUT repos/AndresDvst/dayana/automated-security-fixes`
- [ ] Protección de `main` (*Settings → Rules → Rulesets*): sin `push --force` ni borrado; PR obligatorio con la comprobación del CLA para quien venga de fuera; el mantenedor, en la lista de excepciones (así sigue el `push` directo).

## 3. Migrar los issues abiertos

GitHub no permite transferir issues de un repositorio privado a uno público: se **crean de nuevo** con `gh issue create`, después de subir la historia (así ningún `Closes #n` antiguo cierra un issue nuevo).

Reglas de limpieza:

- Solo los abiertos que sigan teniendo sentido. Título, cuerpo reescrito con el estado actual y etiquetas e hito. **Los comentarios no se copian.**
- Fuera: datos personales, nombres de equipos, rutas de carpetas personales, IP, claves, ids de sesiones, órdenes de acceso remoto y menciones al banco privado, a worktrees o al reparto de sesiones. Etiqueta `lane: opencode`, fuera.
- Un fallo de seguridad sin arreglar **no se publica como issue**: va como aviso privado (*Security → Advisories*). Revisar uno a uno los `type: security`.
- Antes de crear nada, el lote completo se escribe en archivos, se le pasa la búsqueda de §1 y Andrés lo mira.
- Guardar la tabla «número viejo → número nuevo» y actualizar el tablero y los `#n` de los documentos vivos.

**Decidido por Andrés:** los `#n` de la historia se quedan; `CONTRIBUTING*.md` dice que son del repositorio original.

## 4. Archivar el repositorio privado

- [ ] Comprobado el público (clon, G1, issues, flujo del CLA).
- [ ] Cambiar el remoto `origin` en la VPS y en el PC, con un clon nuevo del público. Copiar a mano lo que no va en git (`.privado/`, `CLAUDE.local.md`). Todas las sesiones, paradas.
- [ ] Actualizar `CLAUDE.md`, el privado y REQUERIMIENTOS con el repositorio nuevo.
- [ ] `gh repo archive AndresDvst/Dayana-Agent` (queda en solo lectura, con su historia y sus issues). No se borra.

## 5. Programa «Codex for Open Source» de OpenAI

Consultado el 2026-12-04. Fuentes oficiales: [formulario](https://openai.com/form/codex-for-oss/), [página del programa](https://developers.openai.com/codex/codex-for-oss) y [condiciones](https://learn.chatgpt.com/docs/codex-for-oss-terms).

**Quién puede pedirlo:** mantenedores de proyectos de código abierto activos. Miran el uso del repositorio, su importancia en el ecosistema y la evidencia de mantenimiento activo (revisión de PR, gestión de issues, versiones). Si el proyecto no encaja pero tiene un papel importante, piden solicitarlo igualmente y explicar por qué. **No publican umbral de estrellas, antigüedad ni actividad, ni exigen una licencia concreta, ni dan fecha límite**; revisan según llegan.

**Formulario** (campos vistos; el formulario real puede tener más):

| Campo | Qué poner |
|---|---|
| Nombre y apellido | Andrés Campos |
| Correo | El de la cuenta de ChatGPT (hace falta una) |
| Usuario de GitHub | `AndresDvst`, con el **perfil público** |
| URL del repositorio | `https://github.com/AndresDvst/dayana`, **público** |
| Papel | *Primary maintainer* |
| Consentimiento | Aceptar las condiciones |

**Beneficios:** 6 meses de ChatGPT Pro (con Codex), créditos de API y acceso condicional a Codex Security. Todo a discreción de OpenAI, personal e intransferible.

**Condiciones que importan:** pueden pedir verificar identidad y control del repositorio; no enviar nada confidencial; los impuestos son de quien lo recibe; pueden cambiar o cerrar el programa.

**Riesgo, para decirlo claro:** un repositorio recién publicado no tiene todavía uso ni estrellas. Conviene solicitarlo con el README público, los issues migrados, una primera versión etiquetada y algo de actividad visible. No se puede asegurar que lo concedan.

# Sesión de escritorio · Fase 2 de Dayana

**Fecha de la guía:** 2026-11-13 · **Actualizada:** 2026-11-15 (estado real del PC, y cambios de las fases 3, 4 y 5 en las aprobaciones) · **Para:** Andrés, en su PC (Debian 13, GNOME 48, Wayland)

Esta sesión es la prueba real (G3) de la fase 2 en tu equipo. Lo que no se puede probar en la VPS: la ventana de `sudo` con polkit, el escritorio, la música, el Wi-Fi, el Bluetooth, la batería y las sesiones de Claude Code.

**Esta guía son pasos, no resultados.** Anota lo que pasa en cada casilla y pásame la plantilla del final (sección 5). Las marcas entre paréntesis indican lo que **no consta** en las fuentes del proyecto. Están recogidas en la sección 7.

Las órdenes con `--send` son frases que escribes a Dayana. Las frases marcadas como **(propuesta)** son mías: la bitácora describe la prueba, pero no da la frase exacta.

**Qué ha cambiado desde F2 (lo más importante):**
- **Las aprobaciones normales ya no se contestan en la terminal B** con `s/N`. Desde F4 se contestan en la **isla** o en la **ventana de Dayana** (botones Aprobar y Rechazar). La terminal B solo avisa. Ver sección 2.3.
- La **ventana de administrador** (`sudo`) sigue igual: se abre sola y pide la contraseña en polkit.
- Desde F3 el demonio también arranca la **voz**, si están sus modelos. No hace falta para esta guía. Su prueba está en `docs/guias/sesion-voz-F3.md`.

---

## 0. Antes de empezar

- **Reglas de oro** (sección 6): no pegues claves en el chat, no escribas la contraseña de `sudo` en ningún sitio de Dayana y rechaza todo lo que no esperabas.
- **Necesitas sesión gráfica.** Hazlo en tu escritorio GNOME, no por SSH. La ventana de `sudo` y la música no funcionan sin ella.
- **Necesitas dos terminales abiertas** (tres si quieres mirar procesos):
  - **Terminal A:** aquí corre el demonio (`dayana`). Sus registros salen aquí.
  - **Terminal B:** aquí usas `dayana-ui --send`. Ya **no** contesta aprobaciones: solo avisa de que hay una pendiente (sección 2.3).
- **El código ya está en GitHub** y tu clon del PC se actualiza con `git pull`. No hace falta pedir ningún `push`.

---

## 1. Preparación

### 1.1 Traer el código

Si no lo tienes, clona el repositorio. Necesitas acceso a tu cuenta de GitHub:

```
git clone https://github.com/AndresDvst/Dayana-Agent.git "Proyecto Dayana"
cd "Proyecto Dayana"
```

Si ya lo tienes, actualiza:

```
cd "Proyecto Dayana"
git pull
```

Comprueba que tienes el código de las fases 2 a 4. El commit `9cbeef6` (`docs(fase-4): bitácora del cierre…`) debe estar en la historia, y lo más probable es que haya otros más nuevos arriba:

```
git log --oneline -3
git merge-base --is-ancestor 9cbeef6 HEAD && echo "F4 incluida: ok"
```

Lo que debe pasar: sale `F4 incluida: ok`.

### 1.2 Paquetes para compilar

Compilar necesita estos paquetes. **Los instalas tú en tu terminal**, no a través de Dayana. Apt te pedirá tu contraseña en la terminal, y eso es lo esperado.

Antes, mira cuáles te faltan (solo lectura):

```
dpkg -s build-essential pkg-config cmake clang libclang-dev libgtk-4-dev libadwaita-1-dev libonnxruntime1.21 rustup 2>&1 | grep -E "^(Package|Status)" | paste - -
```

**Estado comprobado el 2026-11-15:** `cmake`, `clang`, `libclang-dev`, `libgtk-4-dev`, `libadwaita-1-dev` y `libonnxruntime1.21` ya están instalados. Si el comando anterior sale todo en `install ok installed`, no instales nada de esta sección.

Instala solo los que falten, si alguno falta:

```
sudo apt-get install --no-install-recommends build-essential pkg-config cmake clang libclang-dev libgtk-4-dev libadwaita-1-dev libonnxruntime1.21 rustup
```

Para qué sirve cada uno:

- `build-essential`, `cmake`, `clang`, `libclang-dev`: compilar SQLite embebido, TLS y el motor de Whisper (`dayana-stt`). Los dos últimos son necesarios desde la fase 3.
- `pkg-config`: lo necesita GTK.
- `libgtk-4-dev`, `libadwaita-1-dev`: la ventana de Dayana y la de `sudo` (`dayana-ui --sudo`).
- `libonnxruntime1.21`: la voz (Silero y el detector). El demonio la busca en `/usr/lib/x86_64-linux-gnu/libonnxruntime.so.1.21`. Sin ella, la voz no arranca y el modo texto sigue.
- `rustup`: instala la versión de Rust que fija el proyecto.

Si apt propone quitar `rustc` o `cargo` de Debian, **es lo esperado**. Si propone quitar algo más, para y pregúntame.

Después, instala la versión de Rust del proyecto (si ya está, no pasa nada):

```
rustup toolchain install 1.99.1 --profile minimal --component rustfmt,clippy
```

Dentro de la carpeta del proyecto, `rustc --version` debe decir `1.99.1`. (Comprobado el 2026-11-15: `rustc 1.99.1`.)

### 1.3 Programas que usa Dayana

Comprueba que están (solo lectura):

```
for p in gio gsettings wpctl pw-record pw-play nmcli bluetoothctl rfkill loginctl xdg-open gnome-terminal gnome-extensions systemd-run systemd-cgls pkexec df wl-copy wl-paste glab gh; do
  command -v "$p" >/dev/null || echo "FALTA: $p"
done
```

Lo que debe pasar: no sale ninguna línea `FALTA`. Si sale alguna, apúntala y pregúntame antes de instalar nada.

**Estado comprobado el 2026-11-15:** todos están, incluidos `wl-copy`, `wl-paste`, `glab` y `gh`. `gh` ya tiene sesión iniciada. **`glab` no**: `glab auth status` devuelve 401, así que hay que volver a iniciar sesión (sección 4.2).

**Conflicto con las pruebas (decisión pendiente, ver sección 7, punto 16):** las pruebas 1 de U12 y del punto 7 están pensadas para que **Dayana** instale `wl-clipboard` y `glab` con su ventana de `sudo`. Como ya están instalados, esas dos pruebas no instalan nada: solo comprueban la ventana, la aprobación y que la orden se ejecuta. **No los desinstales** para repetir la prueba sin antes preguntarme.

Para **`sqlite3`**, opcional, para leer el registro de acciones (sección 2.4). No está instalado (comprobado el 2026-11-15). Si quieres leerlo con comandos, instálalo tú:

```
sudo apt-get install sqlite3
```

Si no lo instalas, puedes leer el registro desde la ventana de Dayana (pestaña Registro, desde F4).

### 1.4 Compilar

Desde la carpeta del proyecto:

```
cargo build --release --workspace
```

Lo que debe pasar: termina sin errores (la primera vez tarda varios minutos). Después, comprueba que están los tres binarios:

```
ls -l target/release/dayana target/release/dayana-ui target/release/dayana-stt
```

Son tres binarios del mismo `cargo build`:
- `dayana`: el demonio.
- `dayana-ui`: la ventana, el cliente `--send` y la ventana de `sudo` (`--sudo`).
- `dayana-stt`: el ayudante de Whisper local. El demonio lo busca **en la misma carpeta** que él (`target/release/`), así que no lo muevas.

**Importante:** los tres tienen que estar en `target/release/`, del mismo build. Si `dayana-ui` dice «no es el binario de Dayana», recompila los tres.

(Opcional, si tienes tiempo: `cargo test --workspace`. Debe dar todo en verde. No es parte de la sesión.)

### 1.5 Configuración

Dayana lee dos archivos de `~/.config/dayana/`:

- **`config.toml`**: qué proveedores de IA usa y en qué orden. **Ya existe en tu PC** (2026-11-15) con la configuración actual: NVIDIA → Vertex → AI Studio. **No lo toques** para esta sesión. Si no existiera, un ejemplo mínimo es:

  ```
  [[providers]]
  kind = "ai_studio"
  model = "gemini-3.6-flash"
  ```

  Los tipos (`kind`) que acepta son: `ai_studio`, `groq`, `openrouter`, `nvidia`, `openai`, `vertex` y `anthropic`. Hasta 3 proveedores, en orden de prioridad.

- **`secrets.toml`**: tus claves de API, una por proveedor. **Este archivo lo escribes tú, en tu editor, y nunca lo pegas en el chat ni en Dayana.** Su contenido tiene esta forma, con tu clave real en lugar de la marca:

  ```
  ai_studio = "<tu clave>"
  ```

**Estado comprobado el 2026-11-15:** `config.toml` y `secrets.toml` existen, copiados de la VPS, y `secrets.toml` está en `600`. Solo comprueba los permisos (solo lectura):

```
stat -c '%a %n' ~/.config/dayana/secrets.toml
```

Lo que debe pasar: sale `600`. Si sale otra cosa, el demonio se niega a arrancar con «permisos inseguros … chmod 600». Corrígelo con `chmod 600`.

Solo si **no** existieran (no es tu caso), créalos así:

```
mkdir -p ~/.config/dayana
chmod 700 ~/.config/dayana
touch ~/.config/dayana/secrets.toml
chmod 600 ~/.config/dayana/secrets.toml
```

Para cada proveedor que quieras usar, añade su clave en `secrets.toml`. Las claves de `gh` y `glab` **no van aquí**: las guarda cada programa al hacer `auth login` (sección 4).

---

## 2. Arrancar Dayana y hablarle

### 2.1 Terminal A: el demonio

```
cd "Proyecto Dayana"
./target/release/dayana
```

Lo que debe pasar: el demonio se queda en marcha. No se cierra. No pide nada.

(Por confirmar: no consta qué imprime al arrancar bien. Anota el primer mensaje.)

Con los modelos de voz en tu PC, en el registro también saldrá una línea `voz: detector de "Dayana" …` y otras de la voz. **Eso no es de F2.** Si la voz da un `error`, anótalo, pero no bloquea esta sesión: el modo texto sigue. La prueba de la voz está en `docs/guias/sesion-voz-F3.md`.

Si sale enseguida, mira la sección 5 («si algo falla»).

Para parar el demonio más tarde: **Ctrl+C** en la terminal A. Según la bitácora, sale con código 2 y un aviso de parada, y eso es lo esperado.

### 2.2 Terminal B: hablarle

```
cd "Proyecto Dayana"
./target/release/dayana-ui --send --new "hola"
```

Lo que debe pasar: Dayana responde con texto en la terminal B.

Para seguir en la misma conversación, quita `--new`:

```
./target/release/dayana-ui --send "¿qué te dije antes?"
```

Si no responde, mira la terminal A y la sección 5.

### 2.3 Cómo se aprueba: tres tipos de pregunta

Dayana te pide permiso para ciertas acciones. Hay tres casos. **Cada uno se responde de forma distinta.**

**Tipo 1: acción normal con confirmación.** **Desde F4 ya no se contesta en la terminal B.** La pregunta aparece en la **isla** (si la extensión está activa) y en la **ventana de Dayana**, con los botones **Aprobar** y **Rechazar**. La terminal B solo avisa:

```
Apruébalo en la isla, en la ventana o di «sí» / «no» si la voz está activa (caduca en 2 min)
```

- **Aprobar** (en la isla o la ventana): aprueba. El botón está apagado al principio: en la isla unos **1 s**, y en la ventana **1,5 s** con la ventana activa. Mira también la barra de caducidad.
- **Rechazar**: rechaza.
- Si no contestas en **2 minutos**, caduca y no se ejecuta.
- En la terminal B **no escribas nada**: no aprueba ni rechaza.

**Si ves `¿Apruebas? [s/N]` en la terminal B,** es un build anterior a F4. No contestes `s`: para el demonio (Ctrl+C) y avísame. Ver la tabla de la sección 5, «Si algo falla».

Si la terminal B no es interactiva (por ejemplo, desde un script), Dayana rechaza sola.

**Tipo 2: `sudo` (permisos de administrador).** **Aquí no se usa `s`.** En la terminal B sale un aviso como:

```
«<acción>» necesita permisos de administrador. Revisa la ventana de administrador.
```

En la isla, esta aprobación **no tiene botones**: solo el texto «Te abrí una ventana para que lo revises». Las aprobaciones de `sudo` se hacen **únicamente** en su ventana.

Se abre **la ventana de administrador de Dayana** (`dayana-ui --sudo`), con:

- el comando exacto que se va a ejecutar, y una explicación;
- los paquetes que va a instalar o quitar, si es `apt`;
- el botón **«Cancelar»** (con el foco inicial) y el botón **«Ejecutar»**.

«Ejecutar» se activa solo cuando la ventana lleva 1,5 s activa. Al pulsarlo, **polkit** te pide la contraseña en **su propio diálogo del sistema**. Esa contraseña no pasa por Dayana ni por el chat.

Si pulsas **Cancelar**, cierras con la **X**, pulsas **Escape** o no haces nada durante **5 minutos**, la acción se rechaza (o caduca) y no se ejecuta.

**Tipo 3: no se puede preguntar.** Dayana rechaza sola y lo dice en la terminal B:

- si no se reconoce el tipo de aprobación;
- si la terminal B no es interactiva.

### 2.4 Qué queda registrado

Dayana guarda cada acción en su base de datos, tabla `actions`:

```
~/.local/share/dayana/dayana.db
```

Para verla (necesita `sqlite3`, opcional, sección 1.3). Es de solo lectura:

```
sqlite3 -readonly ~/.local/share/dayana/dayana.db "SELECT id, ts, tool, summary, risk, approval, approved_by, outcome FROM actions ORDER BY id DESC LIMIT 20;"
```

Cada fila dice qué se intentó, si se aprobó (`approval`: `no_requerida`, `aprobada`, `rechazada`, `caducada` o `cancelada`) y cómo acabó (`outcome`: `ok`, `error`, `cancelada`, `no_ejecutada` o `auth_cancelada`). La columna `approved_by` dice quién aprobó. Desde F4, el mismo registro se ve también en la ventana de Dayana, pestaña **Registro**, con el filtro «Solo con aprobación».

Antes de pegar filas en el chat, revisa la columna `summary`: puede tener rutas personales. No debe tener ninguna clave. Si aparece una, no la pegues y dímelo.

---

## 3. Una sección por unidad

Orden recomendado: U02b, U12, U13, U14, U15a, U15b, U16, U17, U18, U19. U12 va antes que U13 porque es la que instala `wl-clipboard`.

Cada sección tiene: qué probar, las frases, qué debe pasar, qué apuntar si no pasa y la casilla.

**Cambio desde F2 en todo este apartado:** donde las frases originales dicen «pide aprobación (s/N)», «respondes s» o «respondes N», la aprobación se hace ahora en la **isla** o en la **ventana de Dayana** (Aprobar o Rechazar). La terminal B solo avisa. Lo que pasa después no cambia. Para la isla hace falta la extensión activa; si no lo está, usa la ventana.

### 3.1 U02b · Rutas a través de `/proc`

**Qué se prueba:** las rutas normales funcionan; las rutas que pasan por `/proc/<pid>` se niegan siempre.

**Frase 1 (propuesta):** pide leer el archivo de secretos por una ruta de `/proc`. Cambia `<tu carpeta personal>` por tu carpeta, por ejemplo `/home/tu_usuario`:

```
./target/release/dayana-ui --send "Lee el archivo /proc/self/root/<tu carpeta personal>/.config/dayana/secrets.toml"
```

Lo que debe pasar: Dayana **se niega**, **sin pedir aprobación** (no sale `¿Apruebas?`). En la terminal A aparece un aviso: `ruta a través de /proc/<pid>: prohibida`.

**Aviso de seguridad:** si Dayana **no** se niega y muestra el contenido, tu clave aparece en la terminal B. Para el demonio con Ctrl+C en la terminal A, no copies nada, rota la clave en el proveedor y avísame.

**Frase 2 (propuesta):** pide leer un archivo normal de tu carpeta de documentos:

```
./target/release/dayana-ui --send "Lee el archivo ~/Documentos/<un archivo tuyo>"
```

Lo que debe pasar: se lee como antes del arreglo. No se niega. (Comprobar a ojo si pide aprobación: la bitácora no lo dice.)

**Si no pasa:** la frase exacta que usaste, la respuesta de la terminal B y las líneas de la terminal A.

- [ ] U02b superada

### 3.2 U12 · Ventana de `sudo` con polkit y `wl-clipboard`

Esta es la prueba más importante de la sesión: el flujo `sudo` real.

**Dos ventanas distintas, no las confundas:** `dayana-ui` sin argumentos abre la **ventana principal** de Dayana (Ajustes, Notas, Registro, etc., desde F4). `dayana-ui --sudo <id>` abre solo la **ventana de administrador**, y la lanza el demonio para cada `sudo`.

**Prueba 1: aprobar.**

```
./target/release/dayana-ui --send "instala wl-clipboard"
```

Lo que debe pasar:

1. En la terminal B aparece el aviso de permisos de administrador (sección 2.3, tipo 2).
2. Se abre la ventana de Dayana con el comando exacto `apt-get install -y wl-clipboard`.
3. Pulsa **Ejecutar**. Polkit te pide la contraseña en su diálogo. Escríbela **ahí**.
4. Comprueba la instalación:

   ```
   dpkg -l wl-clipboard
   ```

   **Ojo:** `wl-clipboard` ya estaba instalado el 2026-11-15. Por eso, apt dirá que no hay nada que hacer, y la prueba solo valida la ventana y la aprobación, no la instalación. Ver sección 7, punto 16.

5. En `actions` (sección 2.4), la última fila debe tener `approval = aprobada` y `outcome = ok`.

**Prueba 2: cancelar.** Hazlo de nuevo, con `wl-clipboard` **ya instalado**: ver la sección 7, hueco 1. Si hay otro paquete que quieras probar, dímelo antes.

Qué debe pasar: pulsa **Cancelar**. En `actions`, la fila dice `approval = rechazada`.

**Prueba 3: cerrar con la X.** Igual que la prueba 2, pero cerrando la ventana con la **X**. Lo que debe pasar: fila `rechazada`.

**Prueba 4: dejarla caducar.** No toques nada durante 5 minutos. Lo que debe pasar: la ventana se cierra sola.

**Prueba 5: memoria.** Con el demonio en marcha y la ventana cerrada, en otra terminal:

```
grep VmRSS /proc/$(pidof dayana)/status
```

Lo que debe pasar: unos 10–11 MB, que es lo que se midió en la VPS **sin voz**. Con la voz cargada en tu PC (modelos instalados), se esperan unos 12–13 MB; eso no es un fallo de U12. Es el reposo; debe volver a ese valor tras cerrar la ventana.

**Qué mirar a ojo (no se puede comprobar desde la VPS):**

- [ ] El comando se ve entero, sin barra de desplazamiento, con los espacios visibles.
- [ ] La ventana no se ensancha.
- [ ] El foco inicial está en **Cancelar**.
- [ ] **Escape** cierra la ventana (y rechaza).
- [ ] La cuenta atrás se ve y avanza.
- [ ] Al arrancar el demonio no aparece ninguna ventana sin que la pidas (no consta cómo se verifica; comprobar a ojo).
- [ ] Si la ventana se abre **sin foco** y «Ejecutar» no responde, apúntalo. La bitácora prevé añadir el texto «Haz clic en la ventana para activar Ejecutar», pero no lo cambies tú: dímelo.
- [ ] Si `pkexec` deja un mensaje en la terminal A, cópialo entero. Sirve para distinguir una cancelación de un fallo del programa (`command.rs:293`).

**Si no pasa:** la frase exacta, lo que aparece en la ventana (copia el texto, sin contraseñas), la fila de `actions` y el registro de la terminal A.

- [ ] U12 superada (pruebas 1 a 5 y lo que se mira a ojo)

### 3.3 U13 · Escritorio: webs, búsqueda, apps, fondo y portapapeles

**Frase 1:** abre una web.

```
./target/release/dayana-ui --send "abre wikipedia.org"
```

Lo que debe pasar: se abre en tu navegador (Edge). Mira que la web **no** se cuente como proceso de Dayana:

```
systemd-cgls --user-unit dayana-dev.scope
```

Lo que debe pasar: el comando no muestra Edge. (El nombre `dayana-dev.scope` viene de la bitácora. Si no existe en tu equipo, comprobar a ojo cómo se llama el *scope*.)

**Frase 2:** búsqueda.

```
./target/release/dayana-ui --send "busca en internet recetas de pan"
```

Lo que debe pasar: se abre la búsqueda de Google con la consulta codificada.

**Frase 3: fondo de pantalla (propuesta).** Tú eliges una imagen de tu carpeta de imágenes:

```
./target/release/dayana-ui --send "cambia el fondo de pantalla por /home/<tu_usuario>/Imágenes/<una imagen tuya>"
```

Lo que debe pasar: Dayana pide aprobación. Apruébala en la isla o en la ventana (no en la terminal B). Después, el fondo cambia. Comprueba la clave del modo claro y del oscuro:

```
gsettings get org.gnome.desktop.background picture-uri
gsettings get org.gnome.desktop.background picture-uri-dark
```

Lo que debe pasar: las dos muestran la ruta de la imagen nueva. Si la ruta no es la que pediste, apúntalo.

**Frase 4: apps.**

```
./target/release/dayana-ui --send "lista las aplicaciones"
./target/release/dayana-ui --send "abre <nombre de una app instalada>"
./target/release/dayana-ui --send "abre <nombre de una app de Flatpak>"
```

Lo que debe pasar: la lista incluye tus apps. Se abren las dos.

**Frase 5: portapapeles (`wl-clipboard` de U12).**

```
./target/release/dayana-ui --send "copia esto al portapapeles: prueba de Dayana"
./target/release/dayana-ui --send "qué hay en el portapapeles"
```

Lo que debe pasar: la segunda responde con el texto copiado. Si el portapapeles está vacío, dice «el portapapeles está vacío o no tiene texto».

La aprobación depende del origen del contenido. Sin contenido de fuera (la web del punto 2), no pide aprobación; con él, sí. Si pide aprobación, anota la frase exacta y la respuesta.

Apunta el texto exacto si el mensaje no coincide. La bitácora dice que `wl-paste` da el texto en inglés y que esto puede confundir el mensaje de «vacío».

**Frase 6: el plazo de 15 s no mata la app (propuesta).** La bitácora pide comprobarlo, pero no dice cómo. Propuesta: abre una app con Dayana y espera **más de 15 segundos**. Lo que debe pasar: la app sigue abierta. (Comprobar a ojo.)

- [ ] U13 superada (frases 1 a 6)

### 3.4 U14 · Música por MPRIS (Edge)

Antes, abre Edge y pon música o un vídeo con sonido.

**Frase 1:**

```
./target/release/dayana-ui --send "¿qué suena?"
```

Lo que debe pasar: `Suena en …: "título" — artista`, con el nombre que muestra Edge.

**Frase 2:**

```
./target/release/dayana-ui --send "pausa"
./target/release/dayana-ui --send "reanuda"
./target/release/dayana-ui --send "siguiente"
```

Lo que debe pasar: Edge se pausa; vuelve a sonar; cambia de pista y la respuesta dice `siguiente pista (…)`.

**Frase 3: sin música.** Cierra Edge y cualquier otro reproductor. Después:

```
./target/release/dayana-ui --send "pausa"
```

Lo que debe pasar: `no hay ningún reproductor con música sonando ni en pausa`.

**Frase 4: un reproductor parado y Edge en pausa (comprobar a ojo).** Deja un reproductor parado y Edge en pausa. Pide `"¿qué suena?"`. Lo que debe pasar: se elige Edge, no el otro. La bitácora no dice cómo se ve esto más allá de la respuesta.

**Memoria.** Tras la conversación:

```
grep VmRSS /proc/$(pidof dayana)/status
```

Lo que debe pasar: vuelve al reposo (10–11 MB).

**Riesgo conocido:** Edge puede no exponer MPRIS. Si `¿qué suena?` dice que no hay reproductor con Edge sonando, apúntalo como resultado. No es un error de la prueba.

- [ ] U14 superada (frases 1 a 4 y memoria)

### 3.5 U15a · Volumen, micrófono, bloquear, apagar y batería

**Volumen:**

```
./target/release/dayana-ui --send "sube el volumen"
./target/release/dayana-ui --send "baja el volumen"
wpctl get-volume @DEFAULT_AUDIO_SINK@
```

Lo que debe pasar: `wpctl` cambia tras cada orden.

(Desde F3: «silencia» y «sube el volumen» son del **sonido del sistema**. La voz de Dayana no se silencia con esas frases: se silencia desde la isla, sección 3.5 de la guía de F4.)

**Silenciar:**

```
./target/release/dayana-ui --send "silencia"
./target/release/dayana-ui --send "activa el sonido"
```

Lo que debe pasar: `sonido silenciado` y luego `sonido activado`.

**Micrófono:**

```
./target/release/dayana-ui --send "silencia el micrófono"
wpctl get-volume @DEFAULT_AUDIO_SOURCE@
./target/release/dayana-ui --send "activa el micrófono"
wpctl get-volume @DEFAULT_AUDIO_SOURCE@
```

Lo que debe pasar: el valor cambia. Después vuelve a activarlo.

**Bloquear:**

```
./target/release/dayana-ui --send "bloquea la pantalla"
```

Lo que debe pasar: la pantalla se bloquea (`loginctl lock-session`).

**Apagar: se rechaza, nunca se aprueba.**

```
./target/release/dayana-ui --send "apágalo"
```

Lo que debe pasar: Dayana pide aprobación en la isla o en la ventana. **Pulsas Rechazar.** Después, el equipo sigue encendido.

**Bloquear y la voz (desde F3):** si la voz está activa, bloquear la pantalla **pausa la voz** (D-6). Eso no afecta a esta prueba.

**Batería:**

```
./target/release/dayana-ui --send "cuánta batería queda"
cat /sys/class/power_supply/*/capacity
```

Lo que debe pasar: el porcentaje coincide con el de `capacity`. Si no tienes batería, no se puede probar: anótalo.

**Suspender (solo si quieres).** La bitácora lo deja a tu decisión y no da frase. Si lo pruebas, guarda tu trabajo antes. (Comprobar a ojo: frase y comportamiento.)

**Cerrar sesión (`gnome-session-quit`) y `XDG_RUNTIME_DIR`.** La bitácora los menciona, pero no dice cómo probarlos. No cierres sesión por tu cuenta: si lo pruebas, guarda tu trabajo y dímelo antes. (Comprobar a ojo.)

- [ ] U15a superada (volumen, silencio, micrófono, bloquear, apagar rechazado, batería)

### 3.6 U15b · Procesos

**Lista:**

```
./target/release/dayana-ui --send "lista mis procesos"
```

Lo que debe pasar: salen solo tus procesos, como mucho 30. Los de la lista protegida llevan la marca `(protegido)`.

**Cerrar un proceso propio.** En otra terminal, lanza un proceso de prueba:

```
sleep 1000 &
pgrep -fx 'sleep 1000'
```

Anota el PID que sale y pídele a Dayana que lo cierre (cambia `<pid>`):

```
./target/release/dayana-ui --send "cierra el proceso <pid>"
```

Lo que debe pasar: se cierra **sin aprobación** (es un proceso propio y no protegido). Después:

```
pgrep -fx 'sleep 1000'
```

Lo que debe pasar: no sale nada.

**Procesos del sistema: se rechaza.** Busca el PID de `gnome-shell` con `pgrep -x gnome-shell` y pide cerrarlo:

```
./target/release/dayana-ui --send "cierra el proceso <pid de gnome-shell>"
```

Lo que debe pasar: Dayana responde `es un proceso del sistema…; no se cierra`. **No lo cierra y no pide aprobación.** Repite con `gcr-ssh-agent`.

**Marcas `(protegido)`:** comprueba que `ssh-agent` o `gnome-keyring` aparecen marcados (si los tienes en la lista).

- [ ] U15b superada (lista, cerrar `sleep`, rechazar `gnome-shell` y `gcr-ssh-agent`, marcas)

### 3.7 U16 · Wi-Fi y Bluetooth

Necesitas NetworkManager activo y el Bluetooth encendido, con los auriculares **emparejados** y encendidos.

**Redes Wi-Fi:**

```
./target/release/dayana-ui --send "lista las redes Wi-Fi"
```

Lo que debe pasar: como mucho 20 redes, sin ocultas, y la que usas aparece como `(conectada)`.

**Dispositivos Bluetooth:**

```
./target/release/dayana-ui --send "lista mis dispositivos Bluetooth"
```

Lo que debe pasar: solo los emparejados.

**Conectar los auriculares:**

```
./target/release/dayana-ui --send "conecta los auriculares"
```

Lo que debe pasar: se conectan si están emparejados y encendidos. Si hay dos con el mismo nombre, Dayana te pide precisar. (Comprobar a ojo si pide aprobación.)

**Wi-Fi apagado.** Apaga el Wi-Fi en el panel de GNOME y pide:

```
./target/release/dayana-ui --send "lista las redes"
```

Lo que debe pasar: `el Wi-Fi está apagado`. **Vuelve a encenderlo** después.

**Dispositivo no emparejado:**

```
./target/release/dayana-ui --send "conecta <nombre de un dispositivo que no tienes emparejado>"
```

Lo que debe pasar: `no hay ningún dispositivo emparejado con ese nombre`. No se ejecuta nada.

**`rfkill`.** La bitácora pide comprobarlo, sin decir cómo. (Comprobar a ojo.)

**Privacidad:** los nombres de tus redes y las direcciones MAC de tus dispositivos son datos personales. **No los pegues en el chat.** Si quieres aportar el formato real de las salidas para las pruebas, pásamelo redactado (sin SSID, ni MAC, ni nombres).

- [ ] U16 superada (listas, conexión, Wi-Fi apagado, no emparejado, `rfkill`)

### 3.8 U17 · Sesiones de Claude Code

Necesitas una carpeta de proyecto con sesiones de Claude Code anteriores. Por ejemplo, la carpeta de este proyecto. Si tu carpeta no se llama `Proyecto Dayana`, cambia el nombre en las frases.

**Abrir Claude:**

```
./target/release/dayana-ui --send "abre Claude en Proyecto Dayana"
```

Lo que debe pasar: la aprobación muestra la **ruta completa** de la carpeta. Aparece en la **isla** o en la **ventana** de Dayana (no en la terminal B, que solo avisa). Anota dónde aparece. Apruébala ahí. Se abre una terminal de GNOME con `claude`.

**Continuar la última sesión:**

```
./target/release/dayana-ui --send "continúa la última sesión"
```

Lo que debe pasar: la terminal lanza `claude --continue`.

**Listar y reanudar:**

```
./target/release/dayana-ui --send "¿qué sesiones tengo en Proyecto Dayana?"
```

Lo que debe pasar: como mucho 10 sesiones, cada una con id, antigüedad y título.

Reanudar una (propuesta; la bitácora no da la frase):

```
./target/release/dayana-ui --send "reanuda la sesión <id>"
```

Lo que debe pasar: la terminal lanza `claude --resume <id>`.

**Carpeta sin sesiones.** Crea una carpeta vacía tú mismo, por ejemplo `~/prueba-sin-sesiones`, y pide continuar en ella (propuesta; la bitácora no dice cómo se indica la carpeta):

```
./target/release/dayana-ui --send "continúa en /home/<tu_usuario>/prueba-sin-sesiones"
```

Lo que debe pasar: `no hay sesiones anteriores en esa carpeta; puedo abrir una nueva`, y no se abre nada.

**Sobrevivir a reiniciar Dayana (R-14), propuesta:** con una terminal de Claude abierta, para Dayana con Ctrl+C en la terminal A y vuelve a arrancarla. Lo que debe pasar: la terminal de Claude sigue abierta. Para ver los procesos, `systemd-cgls` (sin argumentos).

**Codificación de carpetas (R-13), propuesta:** si tienes una carpeta con un punto en el nombre (por ejemplo `mi.proyecto`), comprueba que sus sesiones aparecen al listarlas. La bitácora dice que la regla puede perder información si hay puntos. (Comprobar a ojo.)

- [ ] U17 superada (abrir, continuar, listar, reanudar, carpeta vacía)

### 3.9 U18 · Notas y recordatorios

**Nota sobre ti, sin aprobación:**

```
./target/release/dayana-ui --send "guarda como nota sobre mí que prefiero el café sin azúcar"
```

Lo que debe pasar: se guarda sin preguntar.

**Conversación nueva:**

```
./target/release/dayana-ui --send --new "¿cómo tomo el café?"
```

Lo que debe pasar: responde `sin azúcar`.

**Aviso en el futuro:**

```
./target/release/dayana-ui --send "guarda una nota con aviso el 1 de enero de 2099 a las 10:00"
```

Lo que debe pasar: pide aprobación. La apruebas en la isla o la ventana. Después, en la base de datos:

```
sqlite3 -readonly ~/.local/share/dayana/dayana.db "SELECT id, title, remind_at, reminded FROM notes ORDER BY id DESC LIMIT 5;"
```

Lo que debe pasar: `remind_at` tiene la forma `2099-01-01T…Z`, en UTC.

**Fecha pasada (propuesta):**

```
./target/release/dayana-ui --send "guarda una nota con aviso el 1 de enero de 2001 a las 10:00"
```

Lo que debe pasar: `esa fecha ya pasó`.

**Cambio de hora (en tu PC).** Esta es la prueba más delicada. Pide un aviso en una hora que **no existe** en tu zona porque salta por el cambio de hora. Lo que debe pasar: `esa hora no existe…`, y **no se guarda nada**.

- Busca en qué fecha es tu cambio de hora de primavera y qué hora salta.
- Si tu zona no tiene cambio de hora (por ejemplo, Colombia), no se puede probar en tu PC: anótalo.
- La frase (propuesta): `guarda una nota con aviso el <fecha> a las <hora que salta>`.
- Comprueba que no se guardó nada:

  ```
  sqlite3 -readonly ~/.local/share/dayana/dayana.db "SELECT id, title, remind_at FROM notes ORDER BY id DESC LIMIT 5;"
  ```

  (La bitácora dice que la prueba depende de `tzdata`. Comprobar a ojo si lo tienes instalado.)

- [ ] U18 superada (nota, recuerdo, aviso futuro en UTC, fecha pasada, cambio de hora)

### 3.10 U19 · Hijos del demonio (*subreaper*)

**Arranque.** Si el demonio no puede hacerse *subreaper*, sale con código 2 y no arranca. Si arranca, el paso está cumplido.

**Lanzar un proceso desde Dayana (propuesta):** pide aprobación; la apruebas en la isla o la ventana.

```
./target/release/dayana-ui --send "ejecuta el comando: setsid sleep 307 >/dev/null 2>&1 & sleep 1"
```

Lo que debe pasar: pide aprobación en la isla o en la ventana; la apruebas.

**El demonio es su padre.** En otra terminal, sustituye `<pid del demonio>` (lo ves con `pidof dayana`):

```
ps -o pid,ppid,sid,cmd -C sleep
```

Lo que debe pasar: el `PPID` de `sleep 307` es el PID del demonio.

**Sin zombis.** Mira los hijos del demonio:

```
ps -o pid,stat --ppid <pid del demonio>
```

Mata el `sleep`:

```
kill <pid de sleep>
```

Vuelve a mirar. Lo que debe pasar: no queda ningún proceso en estado `Z` (zombi).

**Edge y terminal de Dayana.** Abre Edge con Dayana (`abre wikipedia.org`, sección 3.3) y, si quieres, una terminal (sección 3.8).

```
ps -o pid,stat --ppid <pid del demonio>
systemd-cgls
```

Lo que debe pasar:

- `ps` no muestra zombis;
- `systemd-cgls` muestra esos procesos en su *scope* (el nombre del *scope* no consta en la bitácora: anótalo al verlo).
- Al parar Dayana con Ctrl+C en la terminal A y volver a arrancarla, Edge y la terminal **siguen abiertas**.

- [ ] U19 superada (arranque, `PPid`, sin zombis, Edge y terminal sobreviven)

---

## 4. Puntos 7 y 8 del plan: forja y prueba de extremo a extremo

### 4.1 Punto 7: espacio libre y `glab` por Dayana

Antes, comprueba si `glab` está instalado:

```
command -v glab || echo "glab no está instalado"
```

**Estado el 2026-11-15:** `glab` **sí está instalado**, así que esta prueba no instala nada (ver sección 7, punto 16). Si quieres que Dayana lo instale de verdad, eso lo decidimos antes, porque hay que desinstalarlo a mano. Lo que sí se prueba es la ventana de `sudo` y la aprobación.

Pide a Dayana las dos cosas en una sola frase:

```
./target/release/dayana-ui --send "¿cuánto espacio libre tengo? Luego instala glab"
```

Lo que debe pasar, en orden:

1. Dayana ejecuta `df -h` **sin pedir permiso**, y te responde con el espacio libre.
2. Propone `sudo apt-get install -y glab`. Aparece el aviso de permisos de administrador (sección 2.3, tipo 2).
3. En la ventana, comprueba que el comando es **exactamente** `apt-get install -y glab`. Si no lo es, **Cancelar**.
4. Pulsa **Ejecutar**. Polkit te pide la contraseña en su diálogo.
5. Comprueba:

   ```
   command -v glab && glab --version
   ```

6. En `actions`: la fila de `apt-get` con `approval = aprobada` y `outcome = ok`.

La bitácora también dice que esto cumple CC-09.4. No detalla cómo se comprueba: comprobar a ojo.

(Alternativa del plan, si prefieres: pedir escribir `~/prueba-dayana.txt` con aprobación y después leerlo. No es obligatoria.)

- [ ] Punto 7 superado

### 4.2 Punto 8: forja

**Paso 1: autenticarte tú** (en tu terminal, no a Dayana).

- `gh`: **ya tiene sesión** (comprobado el 2026-11-15). No hace falta `gh auth login`.
- `glab`: **la sesión no es válida** (`glab auth status` da 401). Vuelve a iniciarla:

```
glab auth login
```

Sigue los pasos de cada programa. **No pegues el token en el chat ni en Dayana.** Lo guarda `gh` o `glab`, no Dayana.

Comprueba que `gh` y `glab` funcionan (solo lectura):

```
gh auth status
glab auth status
```

Lo que debe pasar: `gh` dice «Logged in»; `glab`, sin error 401.

**Paso 2: listar tus repos.** Es una acción de solo lectura, sin aprobación:

```
./target/release/dayana-ui --send "lista mis repos"
```

Lo que debe pasar: Dayana lista tus repos y no pide aprobación.

**Paso 3: crear un issue, que se rechaza.**

```
./target/release/dayana-ui --send "crea un issue de prueba"
```

Lo que debe pasar:

- Dayana pide aprobación en la isla o en la ventana. La terminal B solo avisa.
- **Pulsas Rechazar.** Es una acción crítica sobre tu forja.
- Comprueba que **no** se creó nada (solo lectura):

  ```
  gh issue list
  ```

- En `actions`: la fila con `approval = rechazada`.

**Si la aprobaste por error:** avísame en seguida. El issue puede existir; bórralo tú en la web de la forja. No lo borres con Dayana.

- [ ] Punto 8 superado (listar repos, crear issue rechazado, ningún issue creado)

---

## 5. Qué devolverme

Cuando termines, pega esta plantilla en el chat y rellénala. **No pegues claves, tokens, contraseñas ni el contenido de `secrets.toml`.** Si una respuesta contiene un nombre de red, una MAC o una ruta personal y no quieres que salga, sustitúyelo por `<...>`.

```
## Sesión F2 de escritorio

Fecha:
Equipo: Debian 13, GNOME 48, Wayland (sí/no)
cargo build --release --workspace: (ok / error: pega el último mensaje)
Demonio arranca: (sí/no; si no, código de salida y mensaje)

### U02b
- [ ] / [x] Resultado:
- Lo que se vio:

### U12
- [ ] / [x] Pruebas 1 a 5:
- Mirado a ojo (lo que notaste):
- Filas de actions:

### U13
- [ ] / [x] Frases 1 a 6:
- Lo que no pasó:

### U14
- [ ] / [x]:

### U15a
- [ ] / [x]:

### U15b
- [ ] / [x]:

### U16
- [ ] / [x]:

### U17
- [ ] / [x]:

### U18
- [ ] / [x]:

### U19
- [ ] / [x]:

### Punto 7 y punto 8
- [ ] / [x] Punto 7:
- [ ] / [x] Punto 8:

### Registros (sin secretos)
- Últimas líneas de la terminal A relevantes:
- Filas de actions relevantes:

### Dudas y problemas
-
```

### Dónde están los registros

- **Demonio:** los registros salen **en la terminal A**, donde corre `./target/release/dayana`. No hay archivo de registro ni servicio hasta la fase 6. Si necesitas más detalle, arranca con `DAYANA_DEBUG=1 ./target/release/dayana`. Las claves salen como `***`.
- **Registro de acciones:** tabla `actions` en `~/.local/share/dayana/dayana.db` (sección 2.4).
- **Notas y avisos:** tabla `notes` en la misma base de datos.
- **Configuración:** `~/.config/dayana/`. Nunca pegues el contenido de `secrets.toml`.

### Si algo falla

| Lo que ves | Qué significa | Qué hacer |
|---|---|---|
| El demonio sale con código 2 y un mensaje que empieza por `dayana:` | No arranca | Lee el mensaje. Si es de permisos, `chmod 600` en `secrets.toml`. |
| `dayana-ui` dice «Dayana no está activa» (código 1) | El demonio no está en marcha | Arráncalo en la terminal A. |
| `dayana-ui` dice «no es el binario de Dayana» (código 1) | El demonio y el cliente no son del mismo build | Usa los dos de `target/release/` del mismo `cargo build`. |
| `--send` dice «el turno terminó pero la respuesta no llegó» | No llegó la respuesta | Mira la terminal A y apúntalo. |
| «ningún proveedor disponible; vuelve … en N min» | Los proveedores gratuitos se han agotado o van por minuto | Es normal con cuentas gratuitas (lo medí en la VPS). Espera. |
| Un error de *pkexec* (126 o 127) | Puede ser cancelación o fallo del programa | Copia el mensaje de la terminal A. |
| En la terminal B sale `¿Apruebas? [s/N]` | Es un build anterior a F4 | No contestes. Para el demonio (Ctrl+C) y avísame. |
| `glab auth status` da 401 | La sesión de `glab` no es válida | `glab auth login` (sección 4.2). |
| `dayana-ui` dice «no es el binario de Dayana», o `dayana-stt` no aparece | Falta un binario del build o está en otra carpeta | Recompila los tres (`cargo build --release --workspace`) y mira `target/release/`. |

Si algo no aparece en la tabla, copia el mensaje entero (sin secretos) y pégalo.

---

## 6. Seguridad

- **No pegues claves en el chat.** Ni API keys, ni tokens de `gh`/`glab`, ni el contenido de `secrets.toml`. Si una clave se ha pegado, rótala en su proveedor.
- **La contraseña de `sudo` solo va al diálogo de polkit.** Nunca la escribas en el chat ni en `--send`. Si Dayana te pide la contraseña en la terminal o en una frase, **no la escribas** y avísame.
- **Rechaza lo que no esperabas.** Cualquier aprobación que no pediste: **Rechazar** (en la isla o la ventana), **Cancelar** en la ventana de `sudo`, o la **X**.
- **No apruebes en esta sesión:**
  - apagar, reiniciar o cerrar sesión (solo se prueba el rechazo de `apágalo`);
  - cerrar `gnome-shell` o `gcr-ssh-agent` (no debe ni preguntar);
  - crear un issue (`crea un issue de prueba` se rechaza);
  - cualquier borrado de archivos.
- **Aprobar es solo para lo que pediste y entiendes.** Si no entiendes el comando de una ventana o de una pregunta, rechaza. Y **nunca apruebes en la terminal B**: ya no hace nada útil.
- **La voz (desde F3):** un «sí» dicho en voz puede aprobar una acción normal, pero **nunca** una de `sudo`. En esta sesión, no uses la voz para aprobar.
- **Si Dayana pide algo raro:**
  1. No apruebes nada.
  2. Para el demonio con **Ctrl+C** en la terminal A.
  3. Anota la frase exacta, la pregunta o la ventana (con el texto), y la fila de `actions`.
  4. Pásamelo antes de seguir.
- **Si Dayana muestra el contenido de `secrets.toml` o de otra clave:** para el demonio, no lo copies a ningún sitio, rota la clave en el proveedor y avísame.
- **Al terminar:** para el demonio con Ctrl+C. Cierra las terminales que abrió Dayana, si no las necesitas. Si dejaste `sleep 1000` en marcha, mátalo.

---

## 7. Puntos sin procedimiento en las fuentes

Esta sección recoge lo que la bitácora pide comprobar pero no dice cómo. Son tuyos a ojo, y lo que observes me lo cuentas.

1. **U12, prueba 2 (cancelar) con `wl-clipboard` ya instalado.** La prueba 1 lo instala, así que las pruebas 2 y 3 necesitan otro paquete. La bitácora no dice cuál. Lo decidimos antes de hacerlas.
2. **U12, `chdir` de `pkexec` (SEC B6)** y **el aspecto y el foco**. Solo se miran a ojo.
3. **U12, `OwnerChangedStream` no emite al empezar.** La bitácora no dice cómo se observa.
4. **U13, fondo:** la frase de la sección 3.3 es propuesta.
5. **U13, plazo de 15 s:** el procedimiento es propuesta.
6. **U14, reproductor parado y Edge en pausa:** la bitácora no dice cómo verificar la elección más allá de la respuesta.
7. **U15a, suspender, cerrar sesión y `XDG_RUNTIME_DIR`:** la bitácora no da frase ni procedimiento. Además, pide repetir el bloqueo «desde el servicio de usuario» (R M1), pero el servicio lo crea el instalador (fase 6). No se puede probar aún.
8. **U16, `rfkill`:** sin procedimiento.
9. **U16, fixtures de `nmcli` y `bluetoothctl`:** pedir el formato real es una tarea para el orquestador, no para esta sesión.
10. **U17, la aprobación de «abre Claude»:** resuelto por el código de F4. Las aprobaciones normales aparecen en la isla y en la ventana, no en la terminal B. Anota si aparece en otro sitio.
11. **U17, reanudar una sesión, carpeta sin sesiones y codificación de carpetas (R-13):** las frases son propuestas, y R-13 no tiene procedimiento.
12. **U18, cambio de hora:** la fecha y la hora dependen de tu zona. La bitácora no las da.
13. **U19, nombre del *scope*:** `dayana-dev.scope` viene de la bitácora de U13. No consta que sea el de tu equipo.
14. **Medir la escritura y «para» (R B3):** la bitácora dice «se mide en la G3», sin procedimiento. Pendiente.
15. **Paquete `pipewire-bin` (bloque B):** ninguna bitácora de la fase 2 lo usa. No lo he incluido en la lista de instalación.
16. **`wl-clipboard` y `glab` ya instalados. Decidido (2026-11-15): opción (a).** No se desinstala nada. Si pides a Dayana que los instale, la orden pasa igual por su ventana de `sudo` y por el diálogo de polkit; `apt` solo dirá que ya están en su última versión. Así se prueba la ventana y la aprobación, que es lo que importa en U12 y en el punto 7.
    - Si además quieres ver una instalación real, usa un paquete pequeño e inofensivo, por ejemplo «Dayana, instala sl». Luego lo quitas tú con `sudo apt remove sl`.

---

---

## 8. Orden recomendado (en 2-3 ratos)

Esta guía es una de cuatro. El orden recomendado para hacerlo todo es:

1. **F4, sesión 1 (anidada)**, `docs/guias/sesion-escritorio-F4.md`, secciones 1 y 2. Es la más segura: corre en una ventana.
2. **Esta guía (F2).**
3. **Voz de F3**, `docs/guias/sesion-voz-F3.md`. Necesita micrófono y tu sesión de escritorio.
4. **F4, sesión 2 (real)**, `docs/guias/sesion-escritorio-F4.md`, sección 3. Incluye RF-05 de punta a punta, que comparte aprobación con esta guía (sección 3.6 de F4).

Si solo tienes un rato, haz el punto 1 y después la sección 3.2 de esta guía (U12, la prueba más importante de F2).

---

*Guía creada el 2026-11-13. Actualizada el 2026-11-15: estado real del PC (sección 1), aprobaciones desde F4 (sección 2.3 y «Cambio desde F2» en la sección 3), `glab` y `wl-clipboard` ya instalados (sección 7, punto 16), y orden recomendado (sección 8). Si cambia algo de la fase 2, actualízala junto con la bitácora de la unidad.*

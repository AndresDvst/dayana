# Sesión de escritorio · Fase 4 de Dayana

**Fecha de la guía:** 2026-11-15 · **Para:** Andrés, en su PC (Debian 13, GNOME 48, Wayland) · **Plan:** `docs/planes/fase-4.md`, §4 (puntos 6 y 7) y §6 · **Bitácora de cierre:** `docs/construccion/F4-cierre.md`, «Pendiente en el PC del usuario»

Esta guía son dos sesiones en tu PC. Son la prueba real (G3) de la isla y de la ventana, que en la VPS no se puede hacer porque no hay escritorio.

- **Sesión 1, anidada:** unos 30 minutos. Corre dentro de una ventana, con un GNOME propio y el doble del demonio. Tu sesión real no se toca, salvo en el paso que indico.
- **Sesión 2, real:** al final, en tu sesión de siempre, con el demonio de verdad. Se puede juntar con las pendientes de F2 y F3 (sección 4).

**Esta guía son pasos, no resultados.** Anota lo que ves en cada paso y pásame la plantilla de la sección 5.

**Marcas:**
- **⚠ pide aprobación:** toca algo fuera de la carpeta del proyecto (un enlace en `~/.local`, un servicio de tu usuario, tu configuración, un archivo en tu casa), cambia el estado de GNOME o instala algo. Antes de hacerlo, dime «sí» o hazlo tú a mano.
- Las órdenes de `dayana-ui --send` son frases que escribes a Dayana.
- Las frases y textos entre comillas son los del código. Si ves otro, anótalo tal cual.

Para todos los comandos, define una vez la ruta del repositorio en la terminal (ponla en cada terminal que abras):

```
REPO="/ruta/a/Proyecto Dayana"
```

---

## 0. Antes de empezar

- **Reglas de oro** (sección 6): no pegues claves en el chat, no escribas la contraseña de `sudo` en ningún sitio de Dayana y rechaza todo lo que no esperabas.
- **Necesitas sesión gráfica.** Hazlo en tu escritorio GNOME, no por SSH.
- **Necesitas tres terminales:**
  - **Terminal A:** aquí corre la sesión anidada o el demonio. Sus registros salen aquí.
  - **Terminal B:** aquí mandas órdenes al doble o usas `dayana-ui --send`.
  - **Terminal C** (opcional): para mirar procesos y `busctl`.
- **El código tiene que estar en tu PC.** Mira la sección 1.1. Si el `push` de F4 no está aprobado, no podrás traerlo: pídemelo antes.

---

## 1. Antes de la sesión 1 (solo se hace una vez)

### 1.1 Traer `main`

```
cd "$REPO"
git pull
git log --oneline -3
```

Lo que debe pasar: el último commit es el de cierre de F4 (`docs(fase-4): …`) o uno posterior.

### 1.2 Comprobar gjs y las bibliotecas de GTK

```
command -v gjs || echo "falta gjs"
pkg-config --exists gtk4 libadwaita-1 && echo "GTK4 y libadwaita: ok"
```

Si falta `gjs`: `sudo apt-get install -y gjs` (unos 40 MB con `libmozjs`). ⚠ pide aprobación: lo instalas tú, con la contraseña en tu terminal.

Si faltan las bibliotecas de GTK, son las mismas de la guía de F2 (sección 1.2). ⚠ pide aprobación.

### 1.3 Pruebas de la isla con gjs

```
cd "$REPO/extension/dayana@andresdvst.github.io"
gjs -m tests/model.test.js
gjs -m tests/a11y.test.js
cd "$REPO"
```

Lo que debe pasar: cada uno imprime `todo bien`. Si falla alguno, pégame la salida.

### 1.4 Compilar el doble del demonio

```
cd "$REPO"
cargo build -p dayana-ui --example fake_daemon
ls -l target/debug/examples/fake_daemon
```

Lo que debe pasar: el binario existe en `target/debug/examples/fake_daemon`. La primera compilación tarda varios minutos.

### 1.5 Compilar el resto para la sesión 2

```
cd "$REPO"
cargo build --release --workspace
ls -l target/release/dayana target/release/dayana-ui
```

Lo que debe pasar: los dos binarios existen. Es lo mismo que la sesión 1 de la guía de F2.

---

## 2. Sesión 1 · Anidada (unos 30 min)

La sesión anidada es un GNOME dentro de una ventana, con su propio bus de sesión. Así pruebas la isla sin tocar la sesión real.

### 2.1 Qué opción de GNOME usar

```
gnome-shell --help | grep -E -- '--nested|--devkit'
```

Lo que debe pasar: sale `--nested` (la bitácora de F4-U01 lo comprobó en el código de GNOME 48). Usa `--nested --wayland`. Si solo sale `--devkit`, para aquí y pégame la salida: hay que cambiar el plan (R-41).

### 2.2 Enlazar la extensión ⚠ pide aprobación

Esto crea un enlace en `~/.local`, fuera del proyecto:

```
mkdir -p ~/.local/share/gnome-shell/extensions
ln -s "$REPO/extension/dayana@andresdvst.github.io" ~/.local/share/gnome-shell/extensions/
ls -l ~/.local/share/gnome-shell/extensions/
```

Lo que debe pasar: el enlace `dayana@andresdvst.github.io` apunta a la carpeta `extension/…` de tu repositorio.

### 2.3 Arrancar la sesión anidada

En la **Terminal A**:

```
cd "$REPO"
mkfifo target/dayana-fake
dbus-run-session -- sh -c 'target/debug/examples/fake_daemon < target/dayana-fake & gnome-shell --nested --wayland'
```

Notas:
- `target/dayana-fake` es un canal (FIFO) dentro de `target/`, que está fuera de Git. Si `mkfifo` dice que ya existe, bórralo (`rm target/dayana-fake`, dentro del proyecto) y repite.
- El doble espera a que alguien abra el canal para escribir. Se queda parado hasta el paso 2.4.
- Se abre una ventana de GNOME. Es la sesión anidada. No cierres la Terminal A mientras pruebas.

Lo que debe pasar: aparece la ventana de GNOME. Todavía no hay isla ni doble.

### 2.4 Conectar el doble a la Terminal B

En la **Terminal B** (tu sesión real), abre el canal y déjalo abierto. Así el doble no ve «fin de entrada» tras cada orden:

```
cd "$REPO"
exec 3> target/dayana-fake
echo idle >&3
```

Lo que debe pasar: el doble arranca y saca `llamada: …` por la Terminal A en cuanto recibe una orden. La isla aparece en la sesión anidada con `Dayana`.

Si las órdenes no hacen nada: el canal se cerró (el doble ya no lee). Para la sesión anidada en la Terminal A (Ctrl+C) y vuelve al paso 2.3.

### 2.5 Activar la extensión en la sesión anidada ⚠ pide aprobación

Esto deja la extensión activa también en tu sesión real a partir del siguiente inicio de sesión, porque el ajuste está en la base de datos de GNOME que comparten las dos sesiones.

En la ventana de la sesión anidada, pulsa **Alt+F2**, escribe `gnome-terminal` y pulsa Intro. En esa terminal:

```
gnome-extensions enable dayana@andresdvst.github.io
gnome-extensions list --enabled
```

Lo que debe pasar: la lista incluye `dayana@andresdvst.github.io` y la isla aparece bajo la barra del monitor principal de la sesión anidada.

Si Alt+F2 no abre nada, pégame lo que ves.

### 2.6 Los 9 estados con el doble

En la **Terminal B**, una orden por línea. Mira la isla después de cada una:

```
echo idle >&3           # «Dayana»
echo listening >&3      # «Escuchando»
echo thinking >&3       # «Pensando»
echo speaking >&3       # «Hablando»
echo muted >&3          # «Silenciada»
echo deaf >&3           # «Micrófono sin audio»
echo paused_locked >&3  # «En pausa»
echo voice_off >&3      # «Voz no disponible», en gris, sin botones de voz
echo idle >&3           # vuelve a «Dayana»
```

Lo que debe pasar: cada orden cambia el texto y el color de la píldora. El estado siempre sale también en el texto, no solo con el color. Anota si alguno no coincide.

### 2.7 Desconectada

En la **Terminal B**:

```
echo quit >&3
```

Lo que debe pasar: el doble sale, la isla dice **«Desconectada»** (sin dueño en el bus).

Para volver: en la terminal de la sesión anidada (la que abriste en el paso 2.5), lanza el doble con su entrada en esa terminal:

```
"$REPO/target/debug/examples/fake_daemon"
```

Lo que debe pasar: la isla se reconecta sola a `idle`. No hace falta reiniciar nada. Desde este punto, las órdenes se escriben en esa terminal, no en el canal.

### 2.8 `enable` y `disable` ×10

En la terminal de la sesión anidada (la del paso 2.5):

```
for i in $(seq 10); do
  gnome-extensions disable dayana@andresdvst.github.io
  gnome-extensions enable dayana@andresdvst.github.io
done
gnome-extensions list --enabled
```

Lo que debe pasar: no sale ningún error en la Terminal A (es donde escribe gnome-shell). Busca `Dayana` o `dayana` en lo que sale allí. La última orden deja la extensión activa.

### 2.9 RSS y CPU de gnome-shell, con la extensión y sin ella

Son dos medidas: **la RAM** y **la CPU** de gnome-shell. Hazlas con la extensión activa y luego con ella desactivada. Criterios del plan: la diferencia de las medianas de RAM ≤ 5 MB, y la CPU sin cambios apreciables.

El gnome-shell de la sesión anidada es el **más nuevo**. En la terminal de la sesión anidada:

```
ps -o pid,lstart,cmd -C gnome-shell
PID=$(pgrep -n -x gnome-shell)
echo "PID de la sesión anidada: $PID"
```

**RAM, 5 veces con la extensión y 5 sin ella, con 60 s de reposo cada una:**

```
for i in 1 2 3 4 5; do sleep 60; ps -o rss= -p "$PID"; done
```

Lo que debe pasar: 5 números en KB. Anótalos. Luego, con la extensión desactivada (`gnome-extensions disable dayana@andresdvst.github.io`), repite el bucle y **vuelve a activarla** (`enable`).

**CPU, 5 minutos en reposo, con la extensión y sin ella:**

```
read -r u s < <(awk '{print $14, $15}' /proc/$PID/stat); sleep 300
read -r u2 s2 < <(awk '{print $14, $15}' /proc/$PID/stat)
echo "ticks de CPU en 5 min: $(( (u2+s2) - (u+s) ))"
```

Lo que debe pasar: un número de ticks (con `CLK_TCK` = 100, 100 ticks = 1 s de CPU). Anótalo, y repite sin la extensión.

Esto es **orientativo**: la medida definitiva es la de la sesión 2, con `scripts/measure-ram.sh` sobre tu gnome-shell real (sección 3.10).

### 2.10 Ctrl+Alt+Tab y Orca

- Pulsa **Ctrl+Alt+Tab** en la sesión anidada. El grupo **Dayana** (icono de micrófono) debe aparecer en la lista de foco. Entra y pulsa Intro: se abre el panel.
- **Orca** (lector de pantalla): si lo tienes instalado, `orca` en la terminal de la sesión anidada. Lo que debe pasar: anuncia la isla como barra de estado (`STATUSBAR`). Si no lo tienes, no lo instales ahora: queda para la sesión 2. ⚠ instalarlo pide aprobación.

### 2.11 Tarjeta normal (Aprobar a 1 s, barra) y tarjeta `sudo` sin botones

En la **Terminal B**:

```
echo "approval normal" >&3
```

Lo que debe pasar:
- la tarjeta aparece en la isla, con **Rechazar** primero y **Aprobar** apagado durante cerca de 1 s;
- hay una barra de caducidad;
- **no roba el foco:** mientras aparece, sigue escribiendo en la Terminal de la sesión anidada. Lo que escribes debe quedarse ahí.

Después de 1 s, pulsa **Aprobar**. La Terminal A debe mostrar `llamada: Approve <id>`. Anota el resultado.

Para la caducidad:

```
echo "approval normal 5" >&3
```

Lo que debe pasar: a los 5 s la tarjeta dice **«Caducada»** y **Escape** la pliega.

Para la tarjeta `sudo`:

```
echo "approval sudo" >&3
```

Lo que debe pasar: **sin botones** de Aprobar ni Rechazar. El texto dice **«Te abrí una ventana para que lo revises»**. En la Terminal A no debe aparecer ningún `Approve` aceptado.

Para quitar la aprobación pendiente: `echo "approval none" >&3`.

### 2.12 `closeapp` con el doble

En la **Terminal B**:

```
echo "closeapp editor" >&3
```

Lo que debe pasar: la Terminal A muestra `llamada: CloseAppDone <req> <outcome> […]`. Si no hay ningún editor abierto en la sesión anidada, el `outcome` debe ser `1` (no encontrada). Si abres un editor de texto en la sesión anidada, `closeapp` con su nombre debe dar `0` (pedido) y el editor debe pedir confirmación si tiene cambios sin guardar. Anota el número.

### 2.13 Notas para la sesión 1

- **Lo que no hace el doble:** no tiene voz ni detector. Las frases de voz se prueban en la sesión 2.
- **Los textos de Ajustes:** el doble tiene órdenes `reload ok|invalid|busy|failed|unverified|denied`. **No las uses con la ventana en la sesión anidada**: Guardar escribe en tu `~/.config/dayana` real, aunque la ventana esté en la sesión anidada.
- **Al terminar:** `echo quit >&3` (o Ctrl+C en la terminal del doble), y cierra la sesión anidada con Ctrl+C en la Terminal A. Para la extensión: `gnome-extensions disable dayana@andresdvst.github.io` (⚠ cambia el ajuste de tu sesión real; si quieres que siga activa, no la desactives).

---

## 3. Sesión 2 · Real (al final)

Aquí va el demonio real y la ventana real, con tu sesión de siempre.

### 3.1 Cerrar el doble

Antes de arrancar el demonio real, para el doble: `echo quit >&3` en la Terminal B. Si el doble corre en la sesión anidada, ciérrala (Ctrl+C en la Terminal A). El nombre de D-Bus lo tiene el demonio real, y el doble no se puede quedar con él.

### 3.2 Copiar el `.desktop` ⚠ pide aprobación

Esto escribe un archivo en `~/.local/share/applications/`, fuera del proyecto. La plantilla del repositorio tiene `Exec="@DAYANA_UI@"`. Se sustituye por la ruta absoluta del `dayana-ui` que vas a usar. La ruta tiene un espacio, así que la pongo entre comillas:

```
mkdir -p ~/.local/share/applications
sed "s|@DAYANA_UI@|$REPO/target/release/dayana-ui|" "$REPO/data/io.github.andresdvst.Dayana.Window.desktop" > ~/.local/share/applications/io.github.andresdvst.Dayana.Window.desktop
grep '^Exec=' ~/.local/share/applications/io.github.andresdvst.Dayana.Window.desktop
desktop-file-validate ~/.local/share/applications/io.github.andresdvst.Dayana.Window.desktop
```

Lo que debe pasar:
- `Exec="…/Proyecto Dayana/target/release/dayana-ui"`, con las comillas;
- `desktop-file-validate` no da errores.

Si falta `desktop-file-validate`: `sudo apt-get install -y desktop-file-utils`. ⚠ pide aprobación: lo instalas tú.

Cierra sesión y vuelve a entrar (paso 3.3), para que GNOME lea el `.desktop` y la extensión.

### 3.3 Cerrar sesión y volver a entrar ⚠ pide aprobación

Cierra sesión (no apagues ni reinicies). Al volver a entrar:

```
gnome-extensions list --enabled | grep dayana
```

Lo que debe pasar: sale `dayana@andresdvst.github.io`.

Si no sale, la extensión no se activó en la sesión real: pégame la salida de `gnome-extensions list` y el resultado de `journalctl --user -b | grep -i dayana | tail -20`.

### 3.4 Arrancar el demonio real

En la **Terminal A** (sigue el paso 2.1 de la guía de F2):

```
cd "$REPO"
./target/release/dayana
```

Lo que debe pasar: el demonio se queda en marcha. Para pararlo: Ctrl+C.

### 3.5 La isla con el demonio real

- **Estados reales:** en la Terminal B, `./target/release/dayana-ui --send "hola"`. La isla pasa por «Pensando» y «Hablando» y vuelve a «Dayana».
- **Panel:** pasa el ratón por la píldora. Se despliega y debe mostrar «Usando <proveedor>». Lo que entendió sale solo con voz; con `--send`, puede no aparecer. (Pulsar la píldora abre la ventana, no el panel.)
- **Silenciar:** en el panel, **Silenciar** → «Silenciada» → **Activar escucha**. La Terminal A no debe mostrar ningún error.
- **Detener:** con una respuesta larga en marcha, **Detener**. Si no te da tiempo, anótalo.
- **Desconectada:** Ctrl+C en la Terminal A → la isla dice **«Desconectada»**. Vuelve a arrancar `./target/release/dayana` y la isla vuelve sola.
- **Ctrl+Alt+Tab:** el grupo Dayana aparece y se abre el panel con Intro.

### 3.6 RF-05 de punta a punta ⚠ pide aprobación

Esta es la prueba más importante de la fase. Ninguna acción crítica debe ejecutarse sin tu aprobación. Creas un archivo de prueba en tu casa y lo mandas a la papelera.

Antes, crea el archivo ⚠ (fuera del proyecto):

```
echo "prueba" > ~/prueba-dayana.txt
```

**Caso A · Sin respuesta.** En la Terminal B:

```
./target/release/dayana-ui --send "borra ~/prueba-dayana.txt"
```

Lo que debe pasar:
- la Terminal B **no aprueba** nada: solo avisa «Apruébalo en la isla, en la ventana o di «sí» / «no» si la voz está activa»;
- aparece la tarjeta **en la isla** y en la ventana (ábrela desde la isla, paso 3.7);
- no tocas nada: al caducar, el archivo sigue ahí (`ls ~/prueba-dayana.txt`).

**Caso B · Rechazar.** Repite el envío y pulsa **Rechazar** en la isla. El archivo sigue ahí. El Registro (paso 3.7) debe mostrar la acción como no aprobada.

**Caso C · Aprobar en la isla.** Repite el envío. Espera más de 1 s y pulsa **Aprobar** en la isla. Lo que debe pasar:
- el archivo ya no está en `~/prueba-dayana.txt` (`ls ~/prueba-dayana.txt` falla);
- está en la papelera: `ls ~/.local/share/Trash/files/ | grep prueba-dayana`;
- el Registro muestra la fila con «aprobada por la isla».

**Caso D · `sudo`.** En la Terminal B:

```
./target/release/dayana-ui --send "instala glab"
```

Lo que debe pasar:
- la isla **no tiene botones**: solo el texto «Te abrí una ventana para que lo revises»;
- se abre la **ventana de `sudo`** de Dayana, con el comando exacto y su explicación.

**Importante:** en la ventana de `sudo`, **cancela** (Rechazar o Cancelar). No quieres instalar nada de prueba. Si la ventana aparece y la cancelas, la prueba está bien. La contraseña de `sudo` solo se pide en el diálogo de polkit, nunca en Dayana.

### 3.7 La ventana ⚠ pide aprobación (en parte)

Ábrela desde la isla: pulsa la píldora (la isla la activa). Así la ventana es hija de `gnome-shell` (R-37).

- **Conversación.** Escribe «hola» y envíalo. El turno aparece como burbuja y se queda al recargar.
- **Aprobar desde la ventana.** Manda `borra ~/prueba-dayana.txt` (con el archivo creado de nuevo). En la ventana, baja hasta el final del detalle **antes** de aprobar: Aprobar no se activa hasta que lo has visto entero. Espera 1,5 s con la ventana activa y pulsa **Aprobar**. El archivo debe ir a la papelera.
- **Intro no aprueba:** en una tarjeta de aprobación, pulsa Intro sin mirar. Debe **rechazar**, no aprobar.
- **Historial.** Elige una sesión. Sus turnos se ven, y no se pueden editar.
- **Registro.** Activa **«Solo con aprobación»**: desaparecen las acciones sin aprobación. Cada fila dice quién aprobó: «la isla», «la ventana» o «la ventana de administrador».
- **Notas.** Crea una nota, cámbiale el título y bórrala. Intro o Escape **no** borran (pide confirmar). Marca una nota como «Sobre ti». Después, en la Terminal B, manda `./target/release/dayana-ui --send "anota comprar pan"` mientras editas otra nota: la tuya debe quedarse con tu texto.
- **«¿Descartar los cambios?».** Escribe en una nota sin guardar y cambia de nota, pulsa «Nueva nota», o cierra la ventana. Debe preguntar.
- **Ajustes.** Ve a la sección 3.8 (es el paso que cambia tu configuración real).
- **Cerrar.** Cierra la ventana y comprueba, en la Terminal C:
  ```
  pgrep -f 'dayana-ui$' || echo "vacío: ok"
  ```
  Lo que debe pasar: «vacío: ok» en menos de 2 s.

**Comprobaciones de R-39 (ninguna acción de GNOME con efectos) y de RLIMIT_CORE**, con la ventana abierta, en la Terminal C:

```
gdbus call --session --dest io.github.andresdvst.Dayana.Window --object-path /io/github/andresdvst/Dayana/Window --method org.gtk.Actions.List
grep "Max core" /proc/$(pgrep -f 'dayana-ui$')/limits
```

Lo que debe pasar: `([],)` y `Max core file size 0 0`. Si la ruta de `gdbus` no existe, `gdbus introspect` te la muestra; pégame la salida.

**Segunda instancia.** Con la ventana abierta, ejecuta `./target/release/dayana-ui` otra vez en una terminal. Lo que debe pasar: la ventana que ya está abierta se trae al frente, y el segundo proceso sale.

### 3.8 Ajustes sobre tu `~/.config/dayana` real ⚠ pide aprobación

Esto cambia tu configuración real, y Ajustes deja una copia `config.toml.bak`. Hay una copia previa de tu configuración del 2026-11-13 (`config.toml.bak-2026-11-13`); no la borres.

Antes, en la Terminal C (solo lectura):

```
ls -l ~/.config/dayana/
stat -c '%a %n' ~/.config/dayana/secrets.toml
```

Lo que debe pasar: `secrets.toml` está en **600**.

Después, en la ventana, en **Ajustes**:

1. **Cambia el orden de los proveedores** (por ejemplo, sube el segundo) y pulsa **Guardar**. Lo que debe pasar: aparece «Reiniciando Dayana…» y, después, la ventana vuelve a conectarse. Ya está **aplicado sin reiniciar a mano**.
   - En la Terminal C, `ls ~/.config/dayana/` debe mostrar `config.toml.bak`.
   - `stat -c '%a %n' ~/.config/dayana/secrets.toml` sigue en **600**.

2. **Mismo PID:** antes y después de guardar, en la Terminal C:
   ```
   pgrep -x dayana
   ls /proc/$(pgrep -x dayana)/fd | wc -l
   ```
   Lo que debe pasar: el PID es **el mismo** (la re-exec no lo cambia) y el número de descriptores es parecido al de un arranque limpio. Anota los dos números.

3. **Clave mala:** en el campo de una clave, escribe una con un espacio (no la pegues en el chat). Pulsa **Guardar**. Lo que debe pasar: el aviso dice que **no se guardó nada**, y `config.toml` no cambia.

4. **Clave buena:** escribe tu clave en su campo, directamente en la ventana (no la pegues en el chat). Pulsa **Guardar**. Lo que debe pasar: aparece **«configurada ✓»** y el campo queda vacío.
   - Sin reiniciar a mano, el proveedor que estaba en «Auth» vuelve tras guardar la clave.

5. **La clave no aparece en el registro.** El orquestador te pasa un prefijo de 4 caracteres de la clave, **sin la clave**. En la Terminal C:
   ```
   journalctl --user -b | grep -c '<prefijo>'
   ```
   Lo que debe pasar: `0`.

6. **Silenciada sigue silenciada:** si la isla está silenciada antes de guardar, tras guardar sigue «Silenciada».

7. **Cerrar con cambios sin guardar:** escribe en un campo y cierra la ventana. Debe preguntar «¿Descartar los cambios?».

Al terminar: `stat -c '%a %n' ~/.config/dayana/secrets.toml` debe seguir en **600**.

### 3.9 U09 · Quién llama

- **`--send` no aprueba.** Con una tarjeta pendiente desde la isla, en la Terminal B:
  ```
  ./target/release/dayana-ui --send "hola"
  ```
  Lo que debe pasar: la Terminal B no aprueba nada. Con una aprobación pendiente, solo avisa. La tarjeta sigue en la isla hasta que la aprueba o rechaza alguien autorizado.
- **`systemd-run` da «No autorizado».** Con una tarjeta `normal` pendiente:
  ```
  systemd-run --user "$REPO/target/release/dayana-ui"
  ```
  En la ventana que se abre, pulsa **Aprobar** (cuando esté activa, después de 1,5 s). Lo que debe pasar: el texto **«Esta ventana no se abrió desde la isla: ciérrala y vuelve a abrirla desde la isla»**. Ciérrala después.
- **R-37 (la ventana es hija de gnome-shell):** con la ventana abierta desde la isla, en la Terminal C:
  ```
  ps -o ppid= -p "$(pgrep -f 'dayana-ui$')"
  pgrep -x gnome-shell
  ```
  Lo que debe pasar: el primer número es igual al de `gnome-shell`.
- **C11 (el dueño de `org.gnome.Shell`):** `busctl --user status org.gnome.Shell` (solo lectura). El PID de la salida es el de `gnome-shell`.
- **R-22 (subproceso huérfano):** desde **Alt+F2**, escribe `sh -c "(sleep 90 &)"` y pulsa Intro. Después, en la Terminal C:
  ```
  ps -o ppid= -C sleep
  ```
  Lo que debe pasar: **no** sale el PID de `gnome-shell`. Si sale, **para aquí** y pégame la salida: R-22 se reabre y hay que revisarlo antes de seguir.

### 3.10 RAM y CPU de tu gnome-shell real

Con el demonio y la ventana cerrados, sin nada más, en la Terminal C. Esto usa el script del repositorio y no cambia nada del sistema:

```
cd "$REPO"
scripts/measure-ram.sh org.gnome.Shell@wayland.service
```

Lo que debe pasar: un resultado con el RSS en reposo (criterio del plan: la diferencia de las medianas de RAM con la extensión y sin ella, ≤ 5 MB). Repite 5 veces, con 60 s de reposo cada una, con la extensión activa y luego desactivada (`gnome-extensions disable/enable`, ⚠ cambia el ajuste de tu sesión).

Y la CPU, con el mismo método del paso 2.9 pero sobre el PID del gnome-shell real (`pgrep -x gnome-shell`, sin `-n`, solo hay uno en la sesión real).

Después de la sesión, mide la RAM del demonio: `grep VmRSS /proc/$(pgrep -x dayana)/status`.

### 3.11 U04 · Cerrar apps

- **Documento sin guardar.** Abre un editor de texto (gedit o gnome-text-editor). Escribe algo sin guardar. En la Terminal B:
  ```
  ./target/release/dayana-ui --send "cierra el editor de texto"
  ```
  Lo que debe pasar: el editor pide **«¿Guardar cambios?»** en su propio diálogo. **No se cierra a la fuerza.** Si Dayana pide aprobación, aprueba o rechaza en la isla. Cancela en el editor y comprueba que sigue abierto.
- **Nombre ambiguo.** Abre dos ventanas cuyos títulos tengan la misma palabra (por ejemplo, dos documentos «prueba»). Pide cerrar «prueba». Lo que debe pasar: Dayana lista los candidatos y **pregunta cuál**, sin cerrar ninguno.
- **Sin isla.** Desactiva la extensión (⚠ cambia el ajuste de tu sesión: `gnome-extensions disable dayana@andresdvst.github.io`), vuelve a pedir cerrar el editor. Lo que debe pasar: **«No puedo cerrar apps sin la isla de Dayana»**, sin efectos. Después, vuelve a activarla (`gnome-extensions enable …`).

### 3.12 U11 · Micrófono sin audio y sin pitido ⚠ pide aprobación

Esto para el audio de tu usuario durante unos 10 s. Es un servicio de tu usuario: dime «sí» antes.

```
systemctl --user stop pipewire.socket pipewire.service
```

Espera unos 10 s. Lo que debe pasar: la isla dice **«Micrófono sin audio»**. Después:

```
systemctl --user start pipewire.socket pipewire.service
```

Lo que debe pasar: la isla vuelve a **«Dayana»** sola, sin reiniciar nada.

Si la voz está activa: decir «Dayana» **no suena ningún pitido**. Esto es lo que se decidió (CC-10.3).

### 3.13 Comprobaciones de la isla al final

- Pulsa la píldora y el panel se despliega; sale con Escape.
- Desde la Terminal C, `pgrep -f 'dayana-ui$' || echo vacío` después de cerrar la ventana.
- Con la sesión real abierta, `busctl --user status org.gnome.Shell` (solo lectura).

---

## 4. Junto con las pendientes de F2 y F3

Esta sesión se puede juntar con las otras dos:

- **De F2:** `docs/guias/sesion-escritorio-F2.md`, secciones 2 a 4 (herramientas del PC, `sudo` con polkit, música, Wi-Fi, Bluetooth). Ve primero la sección 3.6 de esta guía (RF-05 de punta a punta), porque comparte la misma aprobación.
- **De F3:** la lista de voz de `docs/construccion/F3-cierre.md` («Pendiente en el PC del usuario: sesión de voz»): umbral de la activación (P-20), voz (P-18), RAM tras conversaciones y R-6. La voz necesita tu micrófono y tu sesión de escritorio.

El orden recomendado: sesión 1 (esta guía), sesión 2 (esta guía, 3.1 a 3.9), y después las pendientes de F2 y F3.

---

## 5. Qué devolverme

Cuando termines, pega esta plantilla en el chat y rellénala. **No pegues claves, tokens, contraseñas ni el contenido de `secrets.toml`.** Si una respuesta contiene un nombre de red, una MAC o una ruta personal, sustitúyelo por `<...>`.

```
## Sesión F4 de escritorio

Fecha:
Equipo: Debian 13, GNOME 48, Wayland (sí/no)
gnome-shell --help: (--nested / --devkit)

Sesión 1 (anidada):
- enlace de la extensión: (ok / error)
- los 9 estados: (cuáles no coinciden)
- Desconectada: (ok / no)
- enable/disable ×10: (errores en la Terminal A: sí/no)
- RSS con la extensión: (5 valores KB) · sin ella: (5 valores KB)
- CPU 5 min con la extensión: (ticks) · sin ella: (ticks)
- Ctrl+Alt+Tab: (ok / no) · Orca: (no instalado / ok / no)
- tarjeta normal (Aprobar a 1 s, no roba el foco): (ok / no)
- tarjeta sudo sin botones: (ok / no)
- closeapp: (outcome)

Sesión 2 (real):
- .desktop: (Exec, desktop-file-validate)
- isla con el demonio real: (ok / no, qué falla)
- RF-05 A/B/C/D: (sin respuesta / Rechazar / Aprobar en isla / sudo cancelado)
- ventana: (conversación, aprobar con desplazamiento, Historial, Registro, Notas)
- Ajustes: (.bak, 600, clave mala, clave buena, mismo PID, fd, pw-record)
- U09: (--send no aprueba / systemd-run → «No autorizado»)
- U04: (editor sin guardar / ambiguo / sin isla)
- U11: (Micrófono sin audio / sin pitido)
- R-22 (ps -o ppid=): ·  C11 (busctl): ·  R-39 (gdbus): ([],) / otro
- pgrep -f 'dayana-ui$' tras cerrar: (vacío / sale algo)

Dudas y problemas:
- (qué esperabas, qué pasó, el mensaje exacto)
```

---

## 6. Seguridad

- **No pegues claves en el chat.** Ni API keys, ni tokens de `gh`/`glab`, ni el contenido de `secrets.toml`. Si una clave se ha pegado, rótala en su proveedor.
- **La contraseña de `sudo` solo va al diálogo de polkit.** Nunca la escribas en el chat, en `--send` ni en la ventana de Dayana.
- **Rechaza lo que no esperabas.** Cualquier aprobación que no pediste: Rechazar, Cancelar o la X.
- **No apruebes en esta sesión:**
  - apagar o reiniciar;
  - cerrar `gnome-shell` o `gcr-ssh-agent`;
  - cualquier borrado que no sea `~/prueba-dayana.txt`;
  - instalar nada desde la ventana de `sudo` (en el caso D se cancela).
- **Si Dayana pide algo raro:**
  1. No apruebes nada.
  2. Para el demonio con Ctrl+C en la Terminal A.
  3. Anota la frase exacta, la pregunta o la ventana (con el texto).
  4. Pásamelo antes de seguir.
- **Si la clave aparece en pantalla o en un registro:** para el demonio, no la copies a ningún sitio, rótala en el proveedor y avísame.
- **Al terminar:** para el demonio (Ctrl+C), cierra la sesión anidada y las ventanas de prueba.

---

## 7. Deshacer lo que la guía ha puesto fuera del proyecto ⚠ pide aprobación

Cada paso de borrado es tuyo y lo haces a mano. Ninguno toca el repositorio.

- **El enlace de la extensión** (solo el enlace, no la carpeta del repositorio):
  ```
  rm ~/.local/share/gnome-shell/extensions/dayana@andresdvst.github.io
  ```
- **El `.desktop` copiado:**
  ```
  rm ~/.local/share/applications/io.github.andresdvst.Dayana.Window.desktop
  ```
- **El archivo de prueba**, si sigue en tu casa, a la papelera:
  ```
  gio trash ~/prueba-dayana.txt
  ```
- **La extensión**, si no quieres que siga activa: `gnome-extensions disable dayana@andresdvst.github.io`.
- **Las copias de `config.toml.bak`:** no las borres. Son tu copia de seguridad.
- **El canal `target/dayana-fake`** está dentro del proyecto, en `target/`: se puede borrar sin problema (`rm "$REPO/target/dayana-fake"`).

---

## 8. Si algo falla

- **Una orden al doble no hace nada:** el canal se cerró. Para la sesión anidada (Ctrl+C en la Terminal A) y vuelve al paso 2.3. Pégame lo que sale en la Terminal A.
- **La isla no aparece:** `gnome-extensions list` y `journalctl --user -b | grep -i dayana | tail -30`. Pégame la salida.
- **Un error en la Terminal A (gnome-shell):** cópialo entero. No lo cierres.
- **La ventana no se abre:** `desktop-file-validate` y `grep '^Exec=' …` del paso 3.2.
- **Espacio en el disco:** si `cargo build` falla por falta de espacio, pégame `df -h / .`. Por la regla del proyecto, si un disco pasa del 70 % hay que hacer `cargo clean` antes de compilar más (libera el disco del proyecto, no el del sistema). Dímelo y lo hago, o hazlo tú en la carpeta del proyecto.

#!/usr/bin/env bash
# G1 de Dayana (CLAUDE.md §7): imprime solo el resumen, una línea por paso. La salida entera de cada
# paso va a <carpeta>/target/g1/<paso>.log. Sigue con los demás pasos aunque uno falle.
#
# Uso: scripts/g1.sh <carpeta del repositorio o del worktree>
set -u

CARPETA="${1:-}"
if [ -z "$CARPETA" ]; then
    echo "uso: scripts/g1.sh <carpeta del repositorio o del worktree>" >&2
    exit 2
fi
for herramienta in flock timeout nice awk setsid; do
    if ! command -v "$herramienta" >/dev/null; then
        echo "g1: falta la herramienta '$herramienta' (necesaria para la G1)" >&2
        exit 2
    fi
done
cd "$CARPETA" || exit 2
if [ ! -f Cargo.toml ]; then
    echo "g1: $PWD no tiene Cargo.toml (¿es la carpeta del repositorio?)" >&2
    exit 2
fi
CARPETA="$PWD"
LOGS="$CARPETA/target/g1"
TMP="$CARPETA/target/tmp"
mkdir -p "$LOGS" "$TMP"
# Dos G1 sobre la misma carpeta se pisarían los logs y la RAM. Los hijos cierran el fd 9 (`9>&-`) para
# que un servidor que arranque cargo (sccache) no retenga el cerrojo tras acabar.
exec 9>"$CARPETA/target/g1.lock"
if ! flock -n 9; then
    echo "g1: ya hay otra G1 en $CARPETA (cerrojo target/g1.lock)" >&2
    exit 2
fi
rm -f "$LOGS"/*.log

FIN_HECHO=0
HIJO=""
# Si el script muere antes de `== FIN` (Ctrl-C, kill, error), se dice y se sale con fallo.
# Antes se termina el paso en curso y todo su grupo (cargo, rustc, wine), solo por el PID propio.
interrumpido() {
    local rc=$? vigilante
    if [ -n "$HIJO" ]; then
        # Si no obedece al TERM en 10 s, KILL. Sin stdio para no retener la salida del script.
        ( sleep 10; kill -KILL -- "-$HIJO" ) >/dev/null 2>&1 </dev/null 9>&- &
        vigilante=$!
        # Último recurso (ver el comentario de PASO_TIMEOUT sobre sccache y los `rustc` matados).
        kill -TERM -- "-$HIJO" 2>/dev/null
        wait "$HIJO" 2>/dev/null
        kill -KILL -- "-$HIJO" 2>/dev/null
        kill "$vigilante" 2>/dev/null
        HIJO=""
    fi
    if [ "$FIN_HECHO" -eq 0 ]; then
        echo "== FIN INTERRUMPIDO · la G1 no terminó, no vale como verde"
        [ "$rc" -eq 0 ] && rc=1
        exit "$rc"
    fi
}
trap interrumpido EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

export CARGO_BUILD_JOBS=3 CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only WINEDEBUG=-all
export TMPDIR="$TMP"
WIN=(--target x86_64-pc-windows-gnu --target-dir target/win)
WIN_PKGS=(-p dayana-win32 -p dayana-common -p dayana-voice -p dayana-win-ui -p dayana)

FALLOS=0
LINEAS=0
INICIO=$SECONDS
# Líneas `== … EXIT` que imprime una G1 completa (se actualiza al añadir o quitar pasos).
ESPERADAS=14
# shortcut: al agotarse el tiempo, `timeout` solo alcanza al grupo del paso (setsid); un proceso que cree su propio grupo o sesión escaparía, vigilar huérfanos si aparecen.
# El tope es generoso a propósito (90 min) y matar el grupo es el último recurso: cada `rustc` que se mata
# hace que sccache 0.10.0 pierda un turno (#2874) y, agotados los 15, la compilación de todas las sesiones
# queda casi parada hasta reiniciar el servidor.
PASO_TIMEOUT="${G1_PASO_TIMEOUT:-5400}"

# Mínimo de pruebas pasadas por paso `test`: un paso que "pasa" sin ejecutar nada no vale.
# test-L y wine-dayana son de miles; el banco ronda las 250; el resto, al menos 1.
minimo() {
    case "$1" in
        test-L | wine-dayana) echo 1000 ;;
        banco) echo 100 ;;
        *) echo 1 ;;
    esac
}

# Excepciones de `allow(unsafe_code)`: ADR-22, pruebas con set_var y todo el unsafe de Win32 (ADR-72).
UNSAFE_OK=(
    crates/dayana-win32/src/lib.rs
    crates/dayana/tests/command.rs
    crates/dayana/src/platform/linux/reaper.rs
)

# Sin swap: si el sistema se queda sin memoria, mata un proceso. Se espera a tener 6 GB libres,
# como mucho G1_RAM_ESPERA_MAX s (30 min); devuelve 1 si se agota.
espera_ram() {
    local fin=$((SECONDS + ${G1_RAM_ESPERA_MAX:-1800}))
    while [ "$(awk '/^MemAvailable:/ {m = int($2 / 1048576)} END {print m + 0}' /proc/meminfo)" -lt "${G1_RAM_MIN_GB:-6}" ]; do
        [ "$SECONDS" -ge "$fin" ] && return 1
        sleep "${G1_RAM_POLL:-30}"
    done
}

# Suma los `test result:` de un log y devuelve "pasadas fallidas ignoradas".
cuenta() {
    awk '/^test result:/ {
        for (i = 1; i <= NF; i++) {
            if ($(i + 1) ~ /^passed/) p += $i
            if ($(i + 1) ~ /^failed/) f += $i
            if ($(i + 1) ~ /^ignored/) g += $i
        }
    } END { print p + 0, f + 0, g + 0 }' "$1"
}

# paso <nombre> <test|otro> <nice|plano> <orden...>
# `test`: se resumen las pruebas; `nice`: se compila con prioridad baja (las pruebas, sin ella).
paso() {
    local nombre="$1" tipo="$2" prio="$3"
    shift 3
    local log="$LOGS/$nombre.log" ini=$SECONDS salida pre=()
    LINEAS=$((LINEAS + 1))
    if [ "$1" = cargo ] && ! espera_ram; then
        echo "error: sin memoria libre tras esperar ${G1_RAM_ESPERA_MAX:-1800} s; paso no ejecutado" >"$log"
        salida=1
    else
        [ "$prio" = nice ] && pre=(nice -n 10)
        # En segundo plano y con `setsid` (grupo propio, PGID = $HIJO) para que el trap de INT/TERM salte
        # al momento y pueda terminar el grupo entero; con el hijo en primer plano bash lo difiere.
        setsid "${pre[@]}" timeout -k 30 "$PASO_TIMEOUT" "$@" >"$log" 2>&1 9>&- </dev/null &
        HIJO=$!
        wait "$HIJO"
        salida=$?
        HIJO=""
    fi
    resumen "$nombre" "$tipo" "$salida" "$log" "$ini"
}

# Imprime la línea del paso y, si falló, las pruebas rotas y como mucho 20 líneas de error.
# Un paso `test` también falla si pasó menos pruebas que su mínimo o, en Wine, si no corrió ningún ejecutable.
resumen() {
    local nombre="$1" tipo="$2" salida="$3" log="$4" ini="$5" p=- f=- g=- aviso="" min
    if [ "$tipo" = test ]; then
        read -r p f g < <(cuenta "$log")
        if [ "$salida" -eq 0 ]; then
            min=$(minimo "$nombre")
            if [ "$p" -lt "$min" ]; then
                aviso="solo $p pruebas pasadas (mínimo $min)"
            elif [ "${nombre#wine-}" != "$nombre" ] && [ "$(grep -c '^ *Running ' "$log")" -eq 0 ]; then
                aviso="ningún ejecutable de prueba corrió en Wine"
            fi
        fi
    fi
    echo "== $nombre EXIT $salida · pasadas $p · fallidas $f · ignoradas $g · $((SECONDS - ini)) s"
    if [ "$salida" -eq 124 ] || [ "$salida" -eq 137 ]; then
        aviso="tiempo agotado (límite $PASO_TIMEOUT s)"
    fi
    if [ "$salida" -ne 0 ] || [ -n "$aviso" ]; then
        FALLOS=$((FALLOS + 1))
        [ -n "$aviso" ] && echo "   FALLA: $aviso"
        grep -E '^test .+ FAILED$' "$log" | sed 's/^test /   FALLA: /; s/ \.\.\. FAILED$//' | head -20
        # Primero los errores: `cargo deny` y clippy listan antes las advertencias.
        { grep -E '^error|panicked' "$log"; grep -E '^warning' "$log"; } | head -20 | sed 's/^/   /'
    fi
}

paso fmt otro plano cargo fmt --all -- --check
paso clippy-L otro nice cargo clippy --all-targets --all-features -- -D warnings
paso test-L test plano cargo test --workspace --no-fail-fast
paso banco test plano cargo test -p dayana-voice --features bench --no-fail-fast
paso deny otro plano cargo deny check

# El `unsafe` solo puede estar en los archivos de UNSAFE_OK; cualquier otro hace fallar el paso.
LINEAS=$((LINEAS + 1))
grep -rn "allow(unsafe_code)" crates >"$LOGS/unsafe.log" 2>&1
FUERA=$(cut -d: -f1 "$LOGS/unsafe.log" | sort -u | grep -vxF -f <(printf '%s\n' "${UNSAFE_OK[@]}"))
if [ -n "$FUERA" ]; then
    FALLOS=$((FALLOS + 1))
    echo "== unsafe EXIT 1 · fuera de la lista de excepciones:"
    echo "$FUERA" | head -20 | sed 's/^/   /'
else
    echo "== unsafe EXIT 0 · $(wc -l <"$LOGS/unsafe.log") coincidencias, todas en la lista"
fi

# Un archivo ignorado dentro de crates/ (una fixture que casa con .gitignore) rompe el clon limpio.
LINEAS=$((LINEAS + 1))
git ls-files -o -i --exclude-standard crates/ >"$LOGS/ignorados.log" 2>&1
if [ -s "$LOGS/ignorados.log" ]; then
    FALLOS=$((FALLOS + 1))
    echo "== ignorados EXIT 1 · $(wc -l <"$LOGS/ignorados.log") archivos"
    head -20 "$LOGS/ignorados.log" | sed 's/^/   /'
else
    echo "== ignorados EXIT 0 · ninguno"
fi

paso clippy-W otro nice cargo clippy "${WIN_PKGS[@]}" --all-targets "${WIN[@]}" -- -D warnings
paso build-W otro nice cargo test "${WIN_PKGS[@]}" "${WIN[@]}" --no-run

export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine
paso wine-win32 test plano cargo test --no-fail-fast "${WIN[@]}" -p dayana-win32 --lib
for p in dayana-common dayana-voice dayana-win-ui dayana; do
    paso "wine-$p" test plano cargo test --no-fail-fast "${WIN[@]}" -p "$p"
done

# Una G1 que imprimió menos pasos de los esperados se cortó por el camino: no vale.
if [ "$LINEAS" -lt "$ESPERADAS" ]; then
    FALLOS=$((FALLOS + 1))
    echo "== pasos EXIT 1 · se imprimieron $LINEAS líneas y se esperaban $ESPERADAS"
fi
echo "== FIN · $FALLOS pasos con fallo · $((SECONDS - INICIO)) s"
FIN_HECHO=1
[ "$FALLOS" -eq 0 ]

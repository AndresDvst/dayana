#!/usr/bin/env bash
# Auto-prueba de g1.sh con un `cargo` falso y un repositorio de juguete en un directorio temporal.
# Sin cargo real, sin red. Cada comprobación nueva de g1.sh se demuestra con una rotura temporal.
set -u

G1="${G1_SCRIPT:-$(cd "$(dirname "$0")" && pwd)/g1.sh}"
T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT

# `cargo` falso: imprime lo que imprimiría uno que va bien, y se rompe según FAKE_*.
mkdir "$T/bin"
cat >"$T/bin/cargo" <<'EOF'
#!/usr/bin/env bash
[ "${FAKE_DORMIR_EN:-}" = "$1" ] && { [ -n "${FAKE_PIDFILE:-}" ] && echo $$ >"$FAKE_PIDFILE"; exec sleep "${FAKE_DORMIR:-5}"; }
[ -n "${FAKE_SIN_RUNNING:-}" ] || echo "     Running unittests src/lib.rs (target/x)"
echo "test result: ok. ${FAKE_PASADAS:-1200} passed; 0 failed; ${FAKE_IGNORADAS:-3} ignored; 0 measured"
EOF
chmod +x "$T/bin/cargo"
export PATH="$T/bin:$PATH"

REPO="$T/repo"
mkdir -p "$REPO/crates/dayana-win32/src"
touch "$REPO/Cargo.toml"
git -C "$REPO" init -q

FALLOS=0
SALIDA=""
RC=0
# corre [VAR=valor…]: ejecuta g1.sh sobre el repo de juguete y guarda salida y código.
corre() {
    SALIDA="$(env "$@" bash "$G1" "$REPO" 2>&1)"
    RC=$?
}
# espera <descripción> <código esperado> <texto esperado en la salida>
espera() {
    if [ "$RC" = "$2" ] && [[ "$SALIDA" == *"$3"* ]]; then
        echo "OK     $1"
    else
        echo "FALLO  $1 (código $RC, esperado $2; texto «$3»). Salida:"
        echo "$SALIDA" | sed 's/^/   | /'
        FALLOS=$((FALLOS + 1))
    fi
}
# no_contiene <descripción> <texto que no debe salir>
no_contiene() {
    if [[ "$SALIDA" != *"$2"* ]]; then
        echo "OK     $1"
    else
        echo "FALLO  $1 (salió «$2»)"
        FALLOS=$((FALLOS + 1))
    fi
}

# 1. Camino feliz: igual que siempre, 14 líneas EXIT y FIN sin fallos.
corre G1_RAM_MIN_GB=0
espera "G1 completa y sin fallos" 0 "== FIN · 0 pasos con fallo"
LINEAS=$(grep -c '^== .* EXIT ' <<<"$SALIDA")
[ "$LINEAS" = 14 ] && echo "OK     14 líneas EXIT" || { echo "FALLO  líneas EXIT: $LINEAS"; FALLOS=$((FALLOS + 1)); }
no_contiene "ya no hay paso build-L" "build-L"

# 2. Un paso `test` con 0 pruebas pasadas falla aunque cargo salga con 0.
corre G1_RAM_MIN_GB=0 FAKE_PASADAS=0
espera "0 pruebas pasadas -> fallo" 1 "solo 0 pruebas pasadas"

# 2b. test-L pide >= 1000; el banco (mínimo 100) sí pasa con 500.
corre G1_RAM_MIN_GB=0 FAKE_PASADAS=500
espera "test-L con 500 pruebas -> fallo (mínimo 1000)" 1 "solo 500 pruebas pasadas (mínimo 1000)"
no_contiene "con 500 el banco no falla" "(mínimo 100)"

# 3. `unsafe` fuera de la lista falla; en la lista, no.
echo '#![allow(unsafe_code)]' >"$REPO/crates/dayana-win32/src/lib.rs"
corre G1_RAM_MIN_GB=0
espera "unsafe en una excepción -> pasa" 0 "== unsafe EXIT 0"
mkdir -p "$REPO/crates/otro/src"
echo '#![allow(unsafe_code)]' >"$REPO/crates/otro/src/lib.rs"
corre G1_RAM_MIN_GB=0
espera "unsafe fuera de la lista -> fallo" 1 "crates/otro/src/lib.rs"
rm -rf "$REPO/crates/otro"

# 4. Sin Cargo.toml y carpeta inexistente: exit 2 con mensaje.
mkdir "$T/vacia"
SALIDA="$(bash "$G1" "$T/vacia" 2>&1)"; RC=$?
espera "sin Cargo.toml -> exit 2" 2 "no tiene Cargo.toml"
SALIDA="$(bash "$G1" "$T/no-existe" 2>&1)"; RC=$?
espera "carpeta inexistente -> exit 2" 2 "No such file"
SALIDA="$(bash "$G1" 2>&1)"; RC=$?
espera "sin argumento -> exit 2" 2 "uso:"

# 5. Cerrojo tomado por otra G1: exit 2. (El `flock` externo usa otra descripción de archivo.)
SALIDA="$(
    exec 8>"$REPO/target/g1.lock"
    flock -n 8
    bash "$G1" "$REPO" 2>&1
)"
RC=$?
espera "cerrojo tomado -> exit 2" 2 "ya hay otra G1"

# 6. Timeout de un paso: rc 124 sale como fallo claro, y los demás pasos siguen.
corre G1_RAM_MIN_GB=0 G1_PASO_TIMEOUT=1 FAKE_DORMIR_EN=fmt FAKE_DORMIR=30
espera "paso colgado -> tiempo agotado" 1 "FALLA: tiempo agotado"
espera "tras el timeout sigue hasta FIN" 1 "== FIN · 1 pasos con fallo"

# 7. Espera de RAM con tope: sin memoria suficiente el paso falla, no se cuelga.
corre G1_RAM_MIN_GB=999999 G1_RAM_ESPERA_MAX=0
espera "sin RAM -> el paso falla" 1 "sin memoria libre"

# 8. Wine sin ningún ejecutable de prueba (0 líneas `Running`) falla.
corre G1_RAM_MIN_GB=0 FAKE_SIN_RUNNING=1
espera "wine sin ejecutables -> fallo" 1 "ningún ejecutable de prueba corrió en Wine"

# 9. Interrupción: TERM a media G1 imprime FIN INTERRUMPIDO, sale con 143 sin esperar al paso y no deja
# huérfano al hijo. El cargo falso escribe su PID (el de su `sleep`) para comprobarlo sin pgrep.
rm -f "$T/hijo.pid"
G1_RAM_MIN_GB=0 FAKE_DORMIR_EN=fmt FAKE_DORMIR=30 FAKE_PIDFILE="$T/hijo.pid" bash "$G1" "$REPO" >"$T/int.txt" 2>&1 &
PID=$!
for _ in $(seq 50); do [ -s "$T/hijo.pid" ] && break; sleep 0.1; done
HIJO_PID=$(cat "$T/hijo.pid" 2>/dev/null)
INI=$SECONDS
kill -TERM "$PID"
wait "$PID"
RC=$?
SALIDA="$(cat "$T/int.txt")"
espera "TERM -> FIN INTERRUMPIDO" 143 "== FIN INTERRUMPIDO"
no_contiene "una G1 interrumpida no imprime FIN normal" "== FIN ·"
if [ $((SECONDS - INI)) -lt 6 ]; then
    echo "OK     TERM atendido en menos de 6 s"
else
    echo "FALLO  TERM tardó $((SECONDS - INI)) s (el paso no se cortó)"
    FALLOS=$((FALLOS + 1))
fi
if [ -n "$HIJO_PID" ] && [ ! -e "/proc/$HIJO_PID" ]; then
    echo "OK     el hijo del paso ya no existe"
else
    echo "FALLO  el hijo ($HIJO_PID) sigue vivo o no escribió su PID"
    [ -n "$HIJO_PID" ] && kill "$HIJO_PID" 2>/dev/null
    FALLOS=$((FALLOS + 1))
fi

echo
if [ "$FALLOS" -eq 0 ]; then
    echo "todo bien"
else
    echo "$FALLOS comprobaciones fallaron"
    exit 1
fi

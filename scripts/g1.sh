#!/usr/bin/env bash
# G1 de Dayana (CLAUDE.md §7): imprime solo el resumen, una línea por paso. La salida entera de cada
# paso va a <carpeta>/target/g1/<paso>.log. Sigue con los demás pasos aunque uno falle.
#
# Uso: scripts/g1.sh <carpeta del repositorio o del worktree>
set -u

CARPETA="${1:-}"
if [ -z "$CARPETA" ] || ! cd "$CARPETA" 2>/dev/null; then
    echo "uso: scripts/g1.sh <carpeta del repositorio o del worktree>" >&2
    exit 2
fi
CARPETA="$PWD"
LOGS="$CARPETA/target/g1"
TMP="$CARPETA/target/tmp"
mkdir -p "$LOGS" "$TMP"
rm -f "$LOGS"/*.log

export CARGO_BUILD_JOBS=3 CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only WINEDEBUG=-all
export TMPDIR="$TMP"
WIN=(--target x86_64-pc-windows-gnu --target-dir target/win)
WIN_PKGS=(-p dayana-win32 -p dayana-common -p dayana-voice -p dayana-win-ui -p dayana)

FALLOS=0
INICIO=$SECONDS

# Sin swap: si el sistema se queda sin memoria, mata un proceso. Se espera a tener 6 GB libres.
espera_ram() {
    while [ "$(free -g | awk '/Mem:/{print $7}')" -lt 6 ]; do sleep 30; done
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
    local log="$LOGS/$nombre.log" ini=$SECONDS salida
    case "$1" in cargo) espera_ram ;; esac
    if [ "$prio" = nice ]; then
        nice -n 10 "$@" >"$log" 2>&1
    else
        "$@" >"$log" 2>&1
    fi
    salida=$?
    resumen "$nombre" "$tipo" "$salida" "$log" "$ini"
}

# Imprime la línea del paso y, si falló, las pruebas rotas y como mucho 20 líneas de error.
resumen() {
    local nombre="$1" tipo="$2" salida="$3" log="$4" ini="$5" p=- f=- g=-
    if [ "$tipo" = test ]; then
        read -r p f g < <(cuenta "$log")
    fi
    echo "== $nombre EXIT $salida · pasadas $p · fallidas $f · ignoradas $g · $((SECONDS - ini)) s"
    if [ "$salida" -ne 0 ]; then
        FALLOS=$((FALLOS + 1))
        grep -E '^test .+ FAILED$' "$log" | sed 's/^test /   FALLA: /; s/ \.\.\. FAILED$//' | head -20
        # Primero los errores: `cargo deny` y clippy listan antes las advertencias.
        { grep -E '^error|panicked' "$log"; grep -E '^warning' "$log"; } | head -20 | sed 's/^/   /'
    fi
}

paso fmt otro plano cargo fmt --all -- --check
paso clippy-L otro nice cargo clippy --all-targets --all-features -- -D warnings
paso build-L otro nice cargo test --workspace --no-run
paso test-L test plano cargo test --workspace --no-fail-fast
paso banco test plano cargo test -p dayana-voice --features bench --no-fail-fast
paso deny otro plano cargo deny check

# El `unsafe` solo puede estar en las excepciones de ADR-22 y de `dayana-win32`: se revisa a ojo.
grep -rn "allow(unsafe_code)" crates >"$LOGS/unsafe.log" 2>&1
echo "== unsafe EXIT 0 · $(wc -l <"$LOGS/unsafe.log") coincidencias (revisar target/g1/unsafe.log)"

# Un archivo ignorado dentro de crates/ (una fixture que casa con .gitignore) rompe el clon limpio.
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

echo "== FIN · $FALLOS pasos con fallo · $((SECONDS - INICIO)) s"
[ "$FALLOS" -eq 0 ]

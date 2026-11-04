#!/usr/bin/env bash
# Mide la RAM de todos los procesos de una unidad systemd de usuario, subgrupos incluidos (CC-01.5).
# Uso: scripts/measure-ram.sh [unidad] [límite_MB]
#   unidad     por defecto dayana.service
#   límite_MB  opcional, entero de 0 a 999999; si el RSS total lo supera, termina con código 1
# El límite se aplica al RSS, que es conservador porque cuenta también la memoria compartida;
# el PSS y el swap se muestran solo como información.
# Códigos de salida: 0 bien, 1 límite superado, 2 error o medición incompleta.
set -Eeuo pipefail
# Un fallo inesperado nunca debe salir con 1, que significa "límite superado".
on_error() {
  local rc=$?
  # Dentro de una subshell $(…) solo se propaga el código, para que el aviso salga una vez.
  [[ $BASHPID == "$$" ]] || exit "$rc"
  echo "Error inesperado en la línea $1 (código $rc)." >&2
  exit 2
}
trap 'on_error $LINENO' ERR

if (($# > 2)); then
  echo "Error: sobran argumentos. Uso: scripts/measure-ram.sh [unidad] [límite_MB]" >&2
  exit 2
fi
unit="${1:-dayana.service}"
limit="${2:-}"

# Si se pasa el 2.º argumento debe ser válido: un límite vacío no puede desactivar el control.
if (($# == 2)) && [[ ! "$limit" =~ ^(0|[1-9][0-9]{0,5})$ ]]; then
  echo "Error: el límite debe ser un entero de MB entre 0 y 999999, sin ceros a la izquierda (recibido: '$limit')." >&2
  exit 2
fi

if ! cgroup="$(systemctl --user show -p ControlGroup --value -- "$unit")"; then
  echo "Error: no se pudo consultar a systemd (--user) por la unidad '$unit'." >&2
  exit 2
fi
# systemd deja ControlGroup vacío si la unidad no existe o no está activa.
if [[ -z "$cgroup" ]]; then
  echo "Error: la unidad '$unit' no existe o no está activa (no tiene cgroup)." >&2
  exit 2
fi

cgroup_dir="/sys/fs/cgroup${cgroup}"
if ! procs="$(find "$cgroup_dir" -name cgroup.procs -exec cat {} + 2>/dev/null)"; then
  echo "Error: no se pudieron leer los procesos de $cgroup_dir (¿la unidad '$unit' acaba de pararse?)." >&2
  exit 2
fi
if [[ -z "$procs" ]]; then
  echo "Error: la unidad '$unit' no tiene procesos." >&2
  exit 2
fi
mapfile -t pids <<<"$procs"

# Convierte kB a MB con un decimal.
mb() { awk -v kb="$1" 'BEGIN { printf "%.1f", kb / 1024 }'; }

# Lee la memoria del PID en name, rss_kb, swap_kb y pss_kb; falla si falta algún dato.
read_pid() {
  local status rollup
  status="$(cat "/proc/$1/status" 2>/dev/null)" &&
    rollup="$(cat "/proc/$1/smaps_rollup" 2>/dev/null)" || return 1
  name="$(awk -F'\t' '$1 == "Name:" { print $2 }' <<<"$status")"
  rss_kb="$(awk '$1 == "VmRSS:" { print $2 }' <<<"$status")"
  swap_kb="$(awk '$1 == "VmSwap:" { print $2 }' <<<"$status")"
  pss_kb="$(awk '$1 == "Pss:" { print $2 }' <<<"$rollup")"
  [[ -n "$rss_kb" && -n "$swap_kb" && -n "$pss_kb" ]]
}

# Éxito si el PID ya no cuenta: /proc/PID desapareció (murió) o es zombi.
# Si /proc/PID existe pero status no se puede leer (p. ej. hidepid), no cuenta como muerto.
gone() {
  [[ -e "/proc/$1" ]] || return 0
  [[ "$(awk '$1 == "State:" { print $2 }' "/proc/$1/status" 2>/dev/null)" == Z ]]
}

unmeasured=0
total_rss_kb=0
total_pss_kb=0
total_swap_kb=0
count=0
printf 'Unidad: %s\n%8s  %-16s %10s %10s %10s\n' "$unit" PID NOMBRE "RSS MB" "PSS MB" "SWAP MB"
for pid in "${pids[@]}"; do
  # Un PID 0 (proceso de otro espacio de PID) o no numérico no se puede medir.
  if [[ ! "$pid" =~ ^[1-9][0-9]*$ ]]; then
    echo "Aviso: PID no válido en cgroup.procs: '$pid'." >&2
    unmeasured=$((unmeasured + 1))
    continue
  fi
  # Un proceso que systemd está arrancando (antes del exec) es ilegible unos milisegundos: se reintenta.
  tries=1
  until read_pid "$pid"; do
    if gone "$pid"; then
      continue 2
    fi
    if ((tries >= 5)); then
      echo "Aviso: no se pudo medir el PID $pid tras $tries intentos (¿permisos?)." >&2
      unmeasured=$((unmeasured + 1))
      continue 2
    fi
    tries=$((tries + 1))
    sleep 0.1
  done

  printf '%8s  %-16s %10s %10s %10s\n' "$pid" "$name" "$(mb "$rss_kb")" "$(mb "$pss_kb")" "$(mb "$swap_kb")"
  total_rss_kb=$((total_rss_kb + rss_kb))
  total_pss_kb=$((total_pss_kb + pss_kb))
  total_swap_kb=$((total_swap_kb + swap_kb))
  count=$((count + 1))
done

if ((count == 0 && unmeasured == 0)); then
  echo "Error: la unidad '$unit' no tiene procesos vivos que medir." >&2
  exit 2
fi

printf '%8s  %-16s %10s %10s %10s\n' TOTAL "($count procesos)" \
  "$(mb "$total_rss_kb")" "$(mb "$total_pss_kb")" "$(mb "$total_swap_kb")"
echo "El límite se aplica al RSS, que es conservador porque cuenta la memoria compartida; el PSS es solo informativo."
if ((total_swap_kb > 0)); then
  echo "Aviso: hay memoria en swap: el RSS se queda corto."
fi
if ((unmeasured > 0)); then
  echo "INCOMPLETO: $unmeasured PID sin medir"
  exit 2
fi

if [[ -n "$limit" ]] && ((total_rss_kb > 10#$limit * 1024)); then
  echo "Límite superado: RSS total $(mb "$total_rss_kb") MB > $limit MB." >&2
  exit 1
fi

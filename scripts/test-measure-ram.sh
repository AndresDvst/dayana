#!/usr/bin/env bash
# Auto-prueba de measure-ram.sh contra dos unidades transitorias de usuario que se paran al salir.
set -Eeuo pipefail

dir="$(dirname "$0")"
one="dayana-ramtest-$$-1.service"
two="dayana-ramtest-$$-2.service"
trap 'systemctl --user stop "$one" "$two" 2>/dev/null || true' EXIT
# Type=exec: systemd-run no vuelve hasta que el proceso ha hecho exec. Con Type=simple la unidad ya está
# "running" mientras el proceso aún es el ejecutor de systemd, cuya memoria no se puede leer.
systemd-run --user --quiet --collect -p Type=exec --unit="$one" sleep 60
systemd-run --user --quiet --collect -p Type=exec --unit="$two" sh -c 'sleep 60 & exec sleep 60'
# El sleep en segundo plano puede nacer justo después del exec: se espera a ver los 2 procesos (máx. 5 s).
procs2="/sys/fs/cgroup$(systemctl --user show -p ControlGroup --value "$two")/cgroup.procs"
for _ in {1..50}; do
  [[ "$(wc -l <"$procs2")" == 2 ]] && break
  sleep 0.1
done

fails=0
# check <código esperado> <texto esperado en la salida> <argumentos de measure-ram.sh…>
check() {
  local want="$1" text="$2" got=0 out
  shift 2
  out="$("$dir/measure-ram.sh" "$@" 2>&1)" || got=$?
  if [[ "$got" == "$want" && "$out" == *"$text"* ]]; then
    echo "OK     [$*] → $got"
  else
    echo "FALLO  [$*] → $got (esperado $want y «$text»). Salida:"
    echo "$out"
    fails=$((fails + 1))
  fi
}

check 0 "TOTAL  (1 procesos)" "$one" 1000
check 0 "TOTAL  (2 procesos)" "$two" 1000
check 1 "Límite superado" "$one" 0
check 2 "el límite debe ser" "$one" abc
check 2 "el límite debe ser" "$one" 08
check 2 "el límite debe ser" "$one" 0100
check 2 "el límite debe ser" "$one" ""
check 2 "sobran argumentos" "$one" 5 5
check 2 "no existe o no está activa" "dayana-no-existe-$$.service"
exit $((fails > 0))

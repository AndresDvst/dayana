# Tablero de Dayana

> Se muestra **al final de cada mensaje** al usuario (formato elegido por Andrés el 2026-12-05).
> - **Arriba:** lo que falta para cerrar Windows, una fila por issue.
> - **Debajo:** la deuda MEDIO/BAJO en una línea por área, con su recuento, y Linux y código abierto en una línea cada uno.
> - Cada issue abierto sale una vez (si no coinciden, manda el issue, CLAUDE.md §13). Cuando se cierra, sale del tablero. Lo anterior al 2026-12-04, en [`tablero-historico.md`](tablero-historico.md).
> - Estados: ⬜ pendiente · 🔄 en curso · ⏸ esperando a Andrés · ❌ bloqueado.

## Windows · lo que falta para cerrarlo

**Plan W: 32 de 35 unidades cerradas (91 %).** Las 3 abiertas solo esperan lo de a mano o una LISTA. Lo demás salió de la G3 en el PC.

| Issue | Qué | Quién | Estado |
|---|---|---|---|
| #105 G3-E1 | G3 de la entrega 1 en tu PC | **Tú** (45-60 min, guía `docs/guias/g3-windows-2026-12-06.md`) | 🔄 instalado con UAC; S1, S2, S3, S13 y RAM ✅. Falta lo de a mano y reinstalar con el paquete nuevo |
| #43 W-10a | Isla: siempre visible, personaje y aprobaciones | Tú, en la G3 (ratón real, Narrador, 125/150 %) | 🔄 hecho y probado en el PC |
| #46 W-11a | Ventana: historial y notas | Tú, en la G3 (nota con acentos, X sin guardar) | 🔄 hecho y probado en el PC |
| #45 W-10c | Fondo, captura y cerrar procesos (y #126: `taskkill` pide aprobación) | E6 | 🔄 T1-T3 (`w-10c-a`): G2 hecha (MEDIO y BAJO en #138), falta su LISTA; T4-T5 a medias |
| #142 | **ALTO (seguridad):** `findstr` con prefijo `-` y valor pegado (`-ib/d:.ssh`) no pide aprobación | E10 (Grok) | 🔄 arreglo de una línea en curso; el CRÍTICO #141 ya está cerrado y subido |
| #131 | Archivos: listar, leer, buscar, escribir, mover, copiar | E7 | 🔄 2 de 3 tandas en main; la de escritura, con la sonda del PC ✅ |
| #129 | Proteger hooks, configuraciones de agentes y enlaces colgantes | E7 | 🔄 |
| #137 | Lista de lectura sensible más corta que en Linux | E7 | ⬜ tras el #129 |
| #85 | Órdenes sin aprobación a integridad Baja | E8 | 🔄 PC ✅; entra después de W-10c T1-T3 |
| #135 | Visual C++ Redistributable en `install.ps1` | E8 | ⬜ decidido: instalarlo con aprobación (tras el #85) |
| #128 | `gpupdate /boot`, `/logoff` y `tsdiscon` sin aprobación | E6 | ⬜ tras W-10c |
| #133 | La descripción de `run_command` habla de «~» y de fs write | E6 | ⬜ (el #130 ya está en main) |
| #111 | Aprobar por voz en Windows (hoy solo con clic) | **Tú decides** | ⏸ |
| #114 | Notas «sobre ti»: ¿con aprobación? | **Tú decides** | ⏸ |
| #110 | `--text` en una terminal: ¿lanzador `dayana.com`? (y sus hallazgos) | **Tú decides** | ⏸ |

**Funciones de Windows para después de la entrega 1:** #117 (Ajustes: cuentas de Google y voces), #123 (abrir, cerrar y listar apps), #124 (firma de `claude.exe`), #125 (sesiones de Claude Code). ⬜

## Deuda MEDIO/BAJO (no bloquea)

| Área | Issues | Cuántos | Estado |
|---|---|---|---|
| Barrera y política | #70, #79, #82, #84, #107 | 5 | 🔄 E10 (Grok): 8 entregas en main y probadas en el PC (#84 ×2, #107 ×5, #82, #70 T6 + CRÍTICO #141); en curso #79 (unidades de red); lo que choca con E7 (UNC, comodines, tar/robocopy, `-c core.*`) espera a `i129`/`i131c` |
| Voz | #80, #86, #89, #112, #118, #121 | 6 | ⬜ E8, tras el #85 (#118: el aviso ya en main) |
| Isla y ventana | #94, #100, #113, #116, #120, #127, #134, #139 | 8 | ⬜ E6, tras W-10c (#139: la isla no dice «no hay memoria») |
| Instalador y arranque | #81, #91, #93, #136 | 4 | 🔄 #93 y #136 (E9) fusionados en `main` local; #91 a medias |
| Herramientas, Meet y PDF | #87, #101, #109, #138, #140 | 5 | 🔄 #87 y #109 (E9) en `main` local · #101 reabierto (a medias) · #140: lo que dejó la G2 de 63deed4 · #138: W-10c |
| Otros | #95, #102, #103 | 3 | 🔄 #95 y #102 (E9) fusionados en `main` local |

**Grok (composer-2.5):** E9 terminó sus 10 tareas; E10 lleva 8 de barrera y política (cupo de la semana: ~30 %). **Grok de Andrés en `main`:** #84 r2, #107 t1 y la deuda del #83, #101 y #132, con la G2 de Claude hecha.

## Linux · fase 6 y G3 de Linux
#55-#62 (instalador de Linux, G0 aprobado) ⬜ tras Windows · #10 AR-04 ⏸ **tú:** lanzar la sonda · #11, #12, #13 y #15 ⏸ cuando haya Linux.

## Código abierto
#96 🔄 **público** ✅; faltan el CLA obligatorio, archivar el privado y cambiar los origin · #99 🔄 README en main; faltan la URL del instalador y las capturas.

# Tablero de Dayana

> Se muestra **al final de cada mensaje** al usuario (formato elegido por Andrés el 2026-12-05).
> - **Arriba:** lo que falta para cerrar Windows, una fila por issue.
> - **Debajo:** la deuda MEDIO/BAJO en una línea por área, con su recuento, y Linux y código abierto en una línea cada uno.
> - Cada issue abierto sale una vez (si no coinciden, manda el issue, CLAUDE.md §13). Cuando se cierra, sale del tablero. Lo anterior al 2026-12-04, en [`tablero-historico.md`](tablero-historico.md).
> - Estados: ⬜ pendiente · 🔄 en curso · ⏸ esperando a Andrés · ❌ bloqueado.

## Windows · lo que falta para cerrarlo

**Plan W: 32 de 35 unidades cerradas (91 %).** Las 3 abiertas solo esperan lo de a mano o una LISTA; además entra el #150 (isla vertical en los lados). Lo demás salió de la G3 en el PC.

| Issue | Qué | Quién | Estado |
|---|---|---|---|
| #105 G3-E1 | G3 de la entrega 1 en tu PC | **Tú** (unos 5 min) | 🔄 por SSH ✅: conversación, respaldo, S4, S5, papelera, abrir, notas, X sin guardar, posición de la isla, #122, accesibilidad, **bandeja (abrir y silenciar)** y **escala 125/150 % (simulada; tu pantalla solo admite 100 %)** · antes: instalación, arranque, S1-S3, S7, S13, S15 y RAM ✅ · falla: #148 · **falta contigo:** encender el micro (voz y RAM escuchando), `sudo` + UAC, Tab+Intro, S6 y desbloquear tras Win+L |
| #43 W-10a | Isla: siempre visible, personaje y aprobaciones | Orquestadora, en la G3 | 🔄 S5, foco, Alt+Tab, posición, accesibilidad y escala 125/150 % ✅ en el PC |
| #46 W-11a | Ventana: historial y notas | Orquestadora, en la G3 | 🔄 notas con acentos y X sin guardar ✅ en el PC; falla el #148 |
| #45 W-10c | Fondo, captura y cerrar procesos (y #126: `taskkill` pide aprobación) | E6 | 🔄 T1-T3 (`w-10c-a`): G2 hecha (MEDIO y BAJO en #138), falta su LISTA; T4-T5 a medias |
| #131 | Archivos: listar, leer, buscar, escribir, mover, copiar | E7 | 🔄 2 de 3 tandas en main; la de escritura, con la sonda del PC ✅ |
| #129 | Proteger hooks, configuraciones de agentes y enlaces colgantes | E7 | 🔄 |
| #137 | Lista de lectura sensible más corta que en Linux | E7 | ⬜ tras el #129 |
| #85 | Órdenes sin aprobación a integridad Baja | E8 | 🔄 PC ✅; entra después de W-10c T1-T3 |
| #135 | Visual C++ Redistributable en `install.ps1` | E8 | ⬜ decidido: instalarlo con aprobación (tras el #85) |
| #128 | `gpupdate /boot`, `/logoff` y `tsdiscon` sin aprobación | E6 | ⬜ tras W-10c |
| #133 | La descripción de `run_command` habla de «~» y de fs write | E6 | ⬜ (el #130 ya está en main) |
| #114 | Notas «sobre ti»: crear o cambiar una pide aprobación siempre | Por asignar | ⬜ decidido por ti (falta la nota que me ibas a dar) |
| #147 | **Voz:** falsas activaciones de «Dayana» con el micro sensible (G3) | E8 | ⬜ nuevo |
| #148 | **La ventana deja de abrirse** tras un `dayana-win-ui --sudo` sin *nonce* (G3) | Por asignar | ⬜ nuevo |
| #150 | **Isla vertical** a la izquierda y a la derecha (decidido por ti en la G3; RF-06.12 v0.43) | Por asignar (carril de la isla) | ⬜ nuevo, antes de cerrar Windows |
| #110 | Botón «Grabar "Dayana"» en Ajustes y lanzador `dayana.com` para la terminal | Por asignar | ⬜ decidido por ti |

**Funciones de Windows para después de la entrega 1:** #111 (aprobar por voz; por ahora solo con clic, decidido) · **#146 (la voz sin tener que grabar «Dayana»; grabarla, solo para afinar)**, #117 (Ajustes: cuentas de Google y voces), #123 (abrir, cerrar y listar apps), #124 (firma de `claude.exe`), #125 (sesiones de Claude Code). ⬜

## Deuda MEDIO/BAJO (no bloquea)

| Área | Issues | Cuántos | Estado |
|---|---|---|---|
| Barrera y política | #79, #82, #84, #107, #144 | 5 | 🔄 **#70 cerrado** (7 tandas de `findstr`, `where` y `git`; PC 253/253) y los de seguridad #141, #142 y #143 cerrados · #79: lo de las unidades de red ya en main, quedan MEDIO · #144: lo que espera a `i129`/`i131c` de E7 (UNC, comodines, `tar`/`robocopy`, `-c core.*`) · E10 parada |
| Voz | #80, #86, #89, #112, #118, #121 | 6 | ⬜ E8, tras el #85 (#118: el aviso ya en main) |
| Isla y ventana | #94, #100, #113, #116, #120, #127, #134, #139 | 8 | ⬜ E6, tras W-10c (#139: la isla no dice «no hay memoria») |
| Instalador y arranque | #81, #91, #93, #136, #145 | 5 | 🔄 #93 y #136 (E9) en main; #91 a medias · **#145: tus ideas para el instalador** (proveedor, modelo y clave juntos; 2.º y 3.º opcionales; listas numeradas; modelos de models.dev; más bonito) |
| Herramientas, Meet y PDF | #87, #101, #109, #138, #140 | 5 | 🔄 #87 y #109 (E9) en main · #101 reabierto (a medias) · #140: lo que dejó la G2 de 63deed4 · #138: W-10c |
| Otros | #95, #102, #103, #149 | 4 | 🔄 #95 y #102 (E9) en main · #149: hallazgos menores de la G3 (respaldo, rechazo, MOTW) |

**Grok (composer-2.5):** E9 terminó sus 10 tareas; E10 cerró el #70 y está parada (cupo de la semana: **42 %**, se reinicia el 12-12). **Grok de Andrés en `main`:** #84 r2, #107 t1 y la deuda del #83, #101 y #132, con la G2 de Claude hecha.

## Linux · fase 6 y G3 de Linux
#55-#62 (instalador de Linux, G0 aprobado) ⬜ tras Windows · #10 AR-04 ⏸ **tú:** lanzar la sonda · #11, #12, #13 y #15 ⏸ cuando haya Linux.

## Código abierto
#96 🔄 **público** ✅; faltan el CLA obligatorio, archivar el privado y cambiar los origin · #99 🔄 README en main; faltan la URL del instalador y las capturas.

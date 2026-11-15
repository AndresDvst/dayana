# Exploraciones del carril 1 (mejoras PC)

Informes de `code-explorer` y notas del orquestador (sesión `ef`). Se usan para escribir los encargos de cada unidad. Son de solo lectura y reflejan `main` del 2026-11-15.

## Dónde se quedó el carril 1 (pausa del 2026-11-15, reinicio de la VM)

- **MA-01:** ✅ en `main` (`73e4c1f`).
- **MB-02:** commit WIP `582a73d` en la rama `mb-02` (`.worktrees/MB-02`), sin fusionar.
  - G1 ✅ (3 115).
  - La re-revisión de SEC deja 2 ALTO solo en `run_command`, con aprobación.
  - **Decisión del usuario (CC-11.11):** fusionar con el límite escrito en ADR-43.
  - **Siguiente:**
    1. bitácora `docs/construccion/MB-02.md` (`doc-updater`);
    2. fusión en `main` y G1 ×3;
    3. `push`;
    4. avisar a `7e` (M7 espera MA-02, MB-02 y MA-05).
- **MB-02b:** está por diseñar. Hace falta un `architect` para elegir entre bwrap y Landlock (R-96).
- **Siguientes:** MA-05 (exploración en `MA-05.md`) → MA-03 → MA-02 → MA-04.

# PI-T8 · Publicación: URL del repositorio viejo (#96)

**Qué se hizo:** se comprobó que ya no quedan URL `AndresDvst/Dayana-Agent` en `NOTICE`, `README*.md`, `.github`, `docs/guia` ni `docs/en`, y se marcó como hecho el punto correspondiente de `docs/planes/publicacion.md`. Solo documentación; sin código.

**Comprobación (2026-12-09):**

```
git grep -n "Dayana-Agent" -- NOTICE 'README*.md' .github docs/guia docs/en
```

Resultado: salida vacía (código de salida 1).

**Nota:** las menciones de `gh label clone` y `gh repo archive` en el plan son legítimas: Dayana-Agent es el repositorio viejo.

**Archivos:** `docs/planes/publicacion.md`, `docs/construccion/PI-T8.md`.

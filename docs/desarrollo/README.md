# Guía de desarrollo

Índice de la documentación para quien contribuye con código al proyecto Dayana.

## Contenido

- **[Cómo contribuir](../../CONTRIBUTING.md)** — Normas generales, puertas y seguridad
- **[Estructura del proyecto](estructura.md)** — Workspace de Cargo, crates y responsabilidades
- **[Compilación y pruebas](compilacion.md)** — Comandos, verificación y mediciones
- **[Arquitectura](../arquitectura.md)** — Diagramas, procesos, RAM y componentes
- **[Flujo de trabajo](../planes/tablero.md)** — Unidades, puertas y estados de los issues

## English Documentation

- **[What is Dayana?](../en/what-is.md)** — Features and OS support
- **[Installing Dayana](../en/install.md)** — Linux and Windows installation guides
- **[Using Dayana](../en/use.md)** — Wake word, island, window, providers
- **[Development Guide](../en/development.md)** — Contributing, building, testing

## Normas clave

- **Idioma:** nombres en inglés, comentarios y documentación en español
- **Código:** prohibido `unwrap()`, `expect()` y valores por defecto que oculten fallos
- **Pruebas:** obligatorias para seguridad, respaldo entre proveedores y cada RF nuevo
- **Sin efectos reales:** pruebas con mocks, sin `sudo` real ni D-Bus real

## Herramientas principales

```bash
# Compilar en release
cargo build --release --workspace

# Verificar calidad
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
cargo deny check
```

## Medir la RAM (CC-01)

```bash
# Medir RAM de un servicio systemd
scripts/measure-ram.sh [unidad] [límite_MB]

# Ejemplo: verificar límite de 100 MB
scripts/measure-ram.sh dayana.service 100
```

Ver `scripts/measure-ram.sh` para detalles.
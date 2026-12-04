# Notas del diseño del README público

**Ver:** abrir `mockup.html` (sin red; botón de tema claro/oscuro). El Markdown real es `README.borrador.md`.

## Decisiones
- **Paleta oscura:** fondo `#0E0E10` → `#1A1530`, panel `#17171A`, línea `#26262B`, texto `#F4F4F5`, apagado `#B4B4BC`, acento `#A78BFA`, orbe `#ECE6FA`, escuchando `#34D399`, hablando `#4CC2FF`, aviso `#FFB020`. Salen de la isla y del mockup del rediseño.
- **Paleta clara:** fondo `#FFFFFF` → `#EDE7FF`, texto `#1B1B1F`, apagado `#52525B`, acento `#6D4AE0` (contraste AA sobre blanco), verde `#0F8A5F`, azul `#0B6FA8`.
- **Tipografía:** solo `system-ui, -apple-system, Segoe UI, Roboto, sans-serif` dentro de los SVG (sin fuentes externas).
- **Identidad:** el orbe lila con ojos ovalados y arcos que laten (parpadeo y latido con SMIL) más la píldora «Escuchando» de la isla.
- **Estructura:** cabecera SVG (claro/oscuro con `<picture>`) → insignias → navegación → separador → Qué es + ilustración → funciones (tabla) → estado por SO → instalación (aviso «Próximamente» + `<details>`) → privacidad → documentación → apoyo → contribuir → licencia y atribución.
- **Solo lo permitido por GitHub:** `div/p align`, `picture/source/img`, `details/summary`, `sub`, `br`, tablas, emojis, alerta `> [!NOTE]`. Sin `style`, `class` ni scripts.
- Las insignias de shields.io del borrador cargan de la red en GitHub. En `mockup.html` están dibujadas a mano, así que pueden diferir un poco.

## Ronda 2
- Corregidos los solapes: la píldora de la cabecera pasa arriba a la derecha y el globo de la ilustración se acorta. Todo texto de las ilustraciones es de 17 px o más en su lienzo; se comprobó con `rsvg-convert -w 880` y mirando cada PNG.
- Secciones nuevas: ¿Por qué Dayana?, Cómo funciona (diagrama `flow-*.svg`), Cómo se ve, Lo que puedes decirle, La seguridad primero, Proveedores, Hoja de ruta, Tecnología y calidad, Preguntas frecuentes y Agradecimientos. Lo largo va en `<details>`.
- Ilustraciones nuevas, todas en tema oscuro de la app (una sola versión): `desktop-windows`, `desktop-gnome`, `island-states`, `sudo-window`, `win-conversacion`, `win-notas`, `win-ajustes`, `win-meet`. Las muestras de texto (órdenes, notas, transcripción de Meet) son de ejemplo.
- Proveedores: insignias de texto, sin logotipos. La cifra «más de 5 000 pruebas» sale del último G1; está sin cifras exactas a propósito.
- `mockup.html` se regenera a partir del borrador con un script del scratchpad; si cambia el borrador, hay que volver a pasarlo.

## Hay que rellenar
- Enlaces de **GitHub Sponsors, Ko-fi, PayPal** y de **X, LinkedIn, YouTube, sitio web** (hoy `#`).
- `<url>` de `install.sh` e `install.ps1` cuando existan (hoy «Próximamente»).
- **Capturas o GIF reales** de la isla y la ventana: reemplazar `demo-*.svg` (es una ilustración, no una captura).
- Rutas: `docs/mockup/readme/...` pasan a `docs/assets/...` (o la que se elija) al escribir el README real.
- Existe `CONTRIBUTING.md` pero el CLA todavía no está redactado: confirmar el texto antes de publicar.
- Enlace a la versión en inglés (`README.en.md`) ya existe; el README en inglés debería llevar la misma cabecera.
- Agradecimientos: sin enlaces; añadir los de cada proyecto verificados.
- Los enlaces `good first issue` y `help wanted` apuntan a `AndresDvst/dayana` (el repositorio público previsto): comprobar que existan las etiquetas.
- Confirmar la hoja de ruta (columna Windows) con `PROGRESO-WINDOWS.md` antes de publicar.

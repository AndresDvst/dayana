# Seguridad

Dayana ejecuta comandos en el PC del usuario, así que los fallos de seguridad importan.

## Cómo avisar

**En privado.** Usa «Report a vulnerability» en la pestaña Security del repositorio de GitHub. Si no puedes, escribe a andresjcampos20@gmail.com (correo de contacto provisional). **Nunca** abras un issue público para un fallo de seguridad.

Incluye:
- qué falla y qué impacto tiene;
- pasos para reproducirlo;
- versión o commit, sistema operativo y escritorio;
- un registro o prueba de concepto, **sin secretos** (ni API keys ni contraseñas).

## Qué interesa especialmente

- Ejecución de comandos: salir de los límites (solo lectura, tiempo, salida).
- Aprobaciones (RF-05): cualquier acción crítica que se ejecute sin aprobación.
- Secretos: claves que aparezcan en logs, chat o archivos con permisos laxos.
- D-Bus y comunicación entre procesos: llamadores no verificados.
- El instalador: descargas sin verificar, uso indebido de `sudo`.

Es un proyecto de una persona: no se prometen plazos de respuesta. Se atiende lo antes posible.

---

**English:** report security flaws privately with GitHub's "Report a vulnerability" (Security tab), never in a public issue. If you cannot, email andresjcampos20@gmail.com (provisional contact address). Include impact, steps to reproduce, version or commit, OS and desktop, and logs without secrets. Of special interest: command execution, approvals (RF-05), secrets, D-Bus / IPC and the installer. This is a one-person project, so no response times are promised.

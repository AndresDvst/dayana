# Problemas frecuentes

Esta sección documenta problemas comunes y sus soluciones. Si algo no está aquí, puede ser porque aún no ha ocurrido o porque está pendiente de pruebas reales en el PC.

---

## La isla no aparece

### Síntomas
- La isla no se muestra en la esquina de la pantalla
- El estado muestra "Desconectada" o "Sin conexión con el bus"

### Soluciones

1. **Verifica que la extensión está activa:**
   ```bash
   gnome-extensions list --enabled | grep dayana
   ```
   Si no aparece, habilítala:
   ```bash
   gnome-extensions enable dayana@andresdvst.github.io
   ```

2. **Reinicia sesión de GNOME Shell:**
   ```bash
   # Desde la terminal: Alt+F2 → escribe 'r' → Enter
   # O cierra sesión y vuelve a entrar
   ```

3. **Comprueba el registro de errores:**
   ```bash
   journalctl --user -b | grep -i dayana | tail -30
   ```

4. **Error específico: "Object is of type St.Label - cannot convert to StScrollable"**
   - Causa: versión anterior de la isla incompatible con GNOME Shell 48
   - Solución: recompila desde el código más reciente, reinicia sesión

---

## La voz no funciona

### Síntomas
- Dayana no reconoce "Dayana"
- No responde después de activarse
- "Micrófono sin audio" en la isla

### Soluciones

1. **Comprueba el micrófono:**
   ```bash
   # Verifica que el micrófono está activo
   wpctl status | grep -A 10 "Audio"
   
   # Prueba el micrófono
   parec --file-format=wav ~/prueba.wav
   ```

2. **Verifica PipeWire:**
   ```bash
   systemctl --user status pipewire
   systemctl --user status wireplumber
   ```

3. **Reinicia PipeWire:**
   ```bash
   systemctl --user restart pipewire pipewire-pulse wireplumber
   ```

4. **Ajusta la sensibilidad:**
   - Ve a Ajustes → Voz
   - Ajusta el umbral dentro del rango 0.30–0.95 (el valor por defecto es 0.55)
   - Más alto = menos falsos positivos, pero puede no oírte

5. **Micrófono limpio vs real:**
   - Dayana usa un micrófono virtual (`dayana_microfono_limpio`) para evitar eco
   - Si da problemas, instala la configuración del micrófono real (ver guía [A-1](../guias/grabar-microfono-limpio-P20.md))

---

## Error: "el ayudante dayana-stt no es seguro" (fase actual)

### Síntomas
- Mensaje: "falta el ayudante dayana-stt"
- La voz no arranca pero el binario existe

### Causa y Solución

Los binarios compilados (`target/release/dayana-stt`) pueden tener permisos de grupo u otros, lo que hace que el demonio los rechace por seguridad.

```bash
# Arregla los permisos
chmod go-w target/release/dayana-stt
```

> El instalador de Linux (fase 6) dejará los binarios con los permisos correctos.

---

## El Whisper tarda demasiado

### Síntomas
- "La transcripción tardó demasiado"
- Comando por voz no responde

### Soluciones

1. **Cambia a Whisper remoto:**
   - Ve a Ajustes → Voz
   - Selecciona Groq, NVIDIA o OpenRouter como Whisper

2. **Usa un modelo más pequeño:**
   - Un modelo menor es más rápido que `ggml-small-q5_1.bin`
   - Pero menos preciso

3. **Verifica conectividad:**
   ```bash
   ping google.com
   ```

---

## La aprobación caduca

### Síntomas
- Dices "sí" pero la acción no se ejecuta
- Mensaje: "no se preguntó: otra aprobación caducó"

### Solución

La aprobación tiene un límite de tiempo:
- **2 minutos** para aprobaciones normales
- **5 minutos** para `sudo`

Si la esperas demasiado, caduca y debes pedirla de nuevo.

---

## La isla se ve gris o no responde clics

### Síntomas
- La isla está en color gris
- Los clics en "sí"/"no" no funcionan

### Causas y Soluciones

1. **Conversación contaminada:**
   - Si la conversación tiene resultados de herramientas, la aprobación por voz está deshabilitada
   - Usa el ratón o la ventana para aprobar

2. **Ventana de sudo activa:**
   - Para `sudo`, solo la ventana de administrador puede aprobar
   - La isla muestra "Revisa la ventana de administrador" sin botones

---

## Problemas de permisos

### Síntomas
- "El archivo de configuración no se puede leer"
- "Permisos inválidos en secrets.toml"

### Solución

1. **Verifica los permisos de secrets.toml:**
   ```bash
   ls -la ~/.config/dayana/secrets.toml
   # Debe ser: -rw------- (600)
   ```

2. **Si son incorrectos:**
   ```bash
   chmod 600 ~/.config/dayana/secrets.toml
   ```

3. **Verifica que el archivo existe:**
   ```bash
   ls -la ~/.config/dayana/
   ```

---

## Dayana no arranca al iniciar sesión

### Síntomas
- El demonio no se inicia automáticamente

### Soluciones

1. **Habilita el servicio (en desarrollo para F6):**
   El instalador de la fase 6 (`install.sh`) configurará el autoarranque automáticamente.

2. **Para probar manualmente (fase actual):**
   ```bash
   # Arranca el demonio manualmente
   cargo run --release -p dayana &
   ```

3. **Comprueba errores:**
   ```bash
   journalctl --user -b | grep -i dayana | tail -30
   ```

---

## Consumo de RAM elevado

### Síntomas
- El sistema es lento

### Causas comunes

1. **Whisper local cargado:**
   - Cada conversación carga Whisper bajo demanda
   - Se libera al terminar la conversación

2. **Ventana abierta:**
   - La ventana usa memoria adicional

3. **Meet activo:**
   - Transcripción de Meet usa recursos adicionales

### Solución

- Cierra la ventana si no la necesitas
- Usa Whisper remoto si la RAM es escasa
- Verifica con `scripts/measure-ram.sh` (requiere systemd)

---

## Bluetooth / Wi-Fi no funciona

### Síntomas
- "No puedo conectarme a X"
- Acciones de red fallan

### Solución

1. **Verifica que la conversación está limpia:**
   - Si hablaste de red o usaste herramientas, Dayana pide aprobación extra
   - Di "silencia" y vuelve a intentarlo

2. **Comprueba el estado del sistema:**
   ```bash
   nmcli general status    # Wi-Fi
   bluetoothctl show       # Bluetooth
   ```

---

## Actualización fallida

### Síntomas
- Mensaje de error durante la actualización

### Solución

1. **Reinicia el proceso:**
   - Vuelve a compilar desde el código fuente:
   ```bash
   cd Dayana-Agent
   cargo build --release --workspace
   ```

---

## Preguntas adicionales

Si ninguna de estas soluciones funciona:

1. **Anota el mensaje exacto** que ves
2. **Cópialo** de la isla o de `journalctl --user -b | grep dayana | tail -30`
3. **Abre un issue** describiendo el problema

---

## Información de diagnóstico útil

```bash
# Estado del demonio
cargo run --release -p dayana -- --detect

# Estado de la extensión
gnome-extensions info dayana@andresdvst.github.io

# Estado de PipeWire
systemctl --user status pipewire wireplumber

# Memoria usada (requiere systemd)
scripts/measure-ram.sh
```
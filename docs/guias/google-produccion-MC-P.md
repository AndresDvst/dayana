# Guía: pasar la app de Google a Producción y prueba MC-P

**Para qué:** que el permiso de Google de Dayana deje de caducar cada 7 días (R-45) y saber si Google deja usar los permisos de leer el correo y todo Drive. Decisión del usuario: CC-11.9.

**Dónde:** en tu PC, en el navegador. No hace falta la VPS. Dayana no toca nada de esto: lo haces tú.

**Tiempo:** unos 15 minutos.

**Por qué hace falta publicar:** con la app «En prueba», Google anula el permiso a los 7 días ([documentación de Google](https://developers.google.com/identity/protocols/oauth2)). Para uso personal (menos de 100 usuarios) se puede publicar sin la verificación de Google ([«When is verification not needed»](https://support.google.com/cloud/answer/13464323)), pero antes hay que rellenar la Marca con página principal y política de privacidad.

---

## Parte 1 · Rellenar la «Marca» (Branding)

Google no deja publicar sin esto. Las páginas ya están en **https://andresdvst.github.io/** (repositorio público `AndresDvst/andresdvst.github.io`, solo texto, sin código ni secretos).

1. Abre https://console.cloud.google.com/ con la cuenta del proyecto **`dayana-514816`**.
2. Menú → **Google Auth Platform** → **Marca** (*Branding*).
3. Rellena:
   - **Nombre de la app:** `Dayana` (exactamente así: tiene que coincidir con el título de la página principal).
   - **Correo de asistencia del usuario:** tu correo.
   - **Logotipo:** **no subas ninguno.** Si subes un logo, Google exige verificar la marca.
   - **Página principal de la aplicación:** `https://andresdvst.github.io/`
   - **Política de privacidad:** `https://andresdvst.github.io/privacy.html`
   - **Condiciones del servicio:** `https://andresdvst.github.io/terms.html`
   - **Dominios autorizados:** añade `andresdvst.github.io`
   - **Información de contacto del desarrollador:** tu correo.
4. Pulsa **Guardar**.
   - Si Google dice que tienes que **verificar la propiedad del dominio**, dímelo: te paso cómo sacar la etiqueta en Search Console, la pongo en la página y sigues. Son unos 3 minutos.

## Parte 2 · Publicar la app en Producción

1. **Google Auth Platform** → **Público** (*Audience*).
2. Comprueba que el tipo de usuario es **Externo** y el estado, **En prueba** (*Testing*).
3. Pulsa **Publicar app** y confirma.
   - Si Google ofrece **preparar la verificación**, **no la pidas**: es para uso personal (menos de 100 usuarios) y se queda en Producción **sin verificar**.
   - Aviso esperado: «tu app usa permisos sensibles y no está verificada». Es normal.
4. Anota lo que ves: el estado («En producción») y cualquier aviso.

## Parte 2b · Activar las 3 API del proyecto

Sin esto, Gmail, Drive y Calendar fallan con un 403 aunque el permiso esté dado. En **APIs y servicios → Biblioteca**, con el proyecto de Dayana elegido, activa las tres (botón **Habilitar**):

- Gmail API: https://console.cloud.google.com/apis/library/gmail.googleapis.com
- Google Drive API: https://console.cloud.google.com/apis/library/drive.googleapis.com
- Google Calendar API: https://console.cloud.google.com/apis/library/calendar-json.googleapis.com

Si una falta, Dayana lo dice y da este mismo enlace con el número de proyecto (AR-13).

## Parte 3 · Volver a conectar Calendar (importante)

El token que tienes hoy se emitió en modo de prueba, así que **sigue caducando a los 7 días** aunque la app ya esté en Producción. Hay que pedir uno nuevo.

Se hace **en el equipo donde Dayana usa tu cuenta de Google** (tu PC). En la VPS no hay ninguna cuenta de Google configurada, así que allí no hay nada que renovar.

1. Descarga el JSON del cliente: consola → **Google Auth Platform** → **Clientes** → el cliente «Dayana» → **Descargar JSON**.
2. Con el demonio parado, desde la carpeta del proyecto (`dayana` no está en el `PATH`):
   ```
   ./target/release/dayana --google-login ~/Descargas/client_secret_XXXX.json
   ```
   (sin nombres de apps pide Calendar, Gmail y Drive a la vez; cambia la ruta por la de tu JSON).
3. En el navegador sale «Google no ha verificado esta app». Pulsa **Configuración avanzada** → **Ir a Dayana (no seguro)** y acepta.
4. Reinicia Dayana para que use el token nuevo y pregunta «¿qué reuniones tengo hoy?».
5. **Dentro de 8 días** pregunta otra vez. Si sigue contestando, el token ya no caduca a los 7 días ✅.

## Parte 4 · Prueba MC-P (sin código)

Sirve para saber si Google bloquea los permisos **restringidos** (leer el correo y todo Drive) a una app en Producción sin verificar. **No se canjea nada:** solo se mira la pantalla.

1. Busca tu **Client ID** (no es secreto, pero no hace falta que me lo pases):
   - en la consola: **APIs y servicios** → **Credenciales** → el cliente OAuth «Dayana», o
   - en tu PC: la línea `gcal_client_id` de `~/.config/dayana/secrets.toml`.
2. Pega esta dirección en el navegador cambiando `TU_CLIENT_ID` (en una sola línea):
   ```
   https://accounts.google.com/o/oauth2/v2/auth?client_id=TU_CLIENT_ID&redirect_uri=http://127.0.0.1:8765&response_type=code&access_type=offline&prompt=consent&scope=https://www.googleapis.com/auth/gmail.readonly%20https://www.googleapis.com/auth/gmail.compose%20https://www.googleapis.com/auth/drive
   ```
3. Elige tu cuenta y **mira qué sale**:
   - **A.** «Google no ha verificado esta app», con **Configuración avanzada → Ir a Dayana**: ✅ Google lo permite (se podrá hacer C2: leer el correo, responder y Drive completo).
   - **B.** «**Esta app está bloqueada**» o «Acceso bloqueado», sin forma de seguir: ❌ Google lo bloquea (nos quedamos en C1: enviar correos y el Drive de lo que suba Dayana).
4. **No sigas hasta el final.** Si en el caso A llegas a la lista de permisos, **cancela**. Si sigues, el navegador acabará en `http://127.0.0.1:8765` con un error de conexión: es normal y no pasa nada, porque nadie canjea el código.
5. Dime cuál de las dos pantallas salió, A o B. Si puedes, haz una captura.

---

**Qué se hace con el resultado:**
- **A:** se planifica C2 (MC-05 a MC-07) tras C1.
- **B:** se hace solo C1 (MC-02 a MC-04), y C2 se queda fuera (P-31).
- En los dos casos, la Parte 3 arregla la caducidad de Calendar.

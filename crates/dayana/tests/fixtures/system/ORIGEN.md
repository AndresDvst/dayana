# Origen de las salidas de prueba

Todas son **sintéticas**: escritas a mano a partir del formato documentado de `nmcli -t` y de
`bluetoothctl`, no capturadas de un equipo. En la G3 de F2-U16 se comprobarán contra las salidas
reales del PC del usuario y se sustituirán por salidas reales anonimizadas.

| Archivo | Orden que simula | Qué cubre |
|---|---|---|
| `nmcli_wifi_list.txt` | `nmcli -t -f IN-USE,SSID,SIGNAL,SECURITY device wifi list` | red en uso (`*`), SSID con `\:` y `\\`, red abierta (`--`), SSID repetido (gana la señal más fuerte), SSID vacío (oculta) |
| `nmcli_wifi_list_25.txt` | la misma | 25 redes distintas con señal creciente: el tope de 20 y el orden por señal |
| `nmcli_connections.txt` | `nmcli -t -f NAME,UUID,TYPE connection show` | nombre guardado, un VPN con el mismo nombre que una red Wi-Fi (no cuenta), nombre duplicado, conexión de otro tipo, nombre que empieza por `-`, nombre con `\:` |
| `bluetoothctl_devices.txt` | `bluetoothctl devices Paired` | ruido (`Agent registered`, `[CHG] …`, `[NEW] Device …`, *prompt*), alias con espacios, alias repetido (ambiguo), MAC mal formada y MAC corta (se ignoran) |
| `bluetoothctl_no_controller.txt` | `bluetoothctl devices Paired` sin adaptador | mensaje «No default controller available» |
| `bluetoothctl_info.txt` | `bluetoothctl info AA:BB:CC:DD:EE:FF` | primera línea `Device <MAC> (public)` y una sola línea `Paired: yes`; las pruebas cambian la MAC o la línea `Paired:` |

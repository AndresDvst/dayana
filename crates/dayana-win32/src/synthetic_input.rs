//! Entrada sintética (`SendInput`), para comprobar en el PC que [`crate::input_guard`] no la toma por
//! real (W-10a, #43, RF-05.11). La usan las pruebas reales; nada de producción la llama.

use std::io;

use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput,
};
/// Las teclas que mira la prueba de la isla.
pub use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_RETURN, VK_TAB};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};

/// Dónde está el cursor, en coordenadas de pantalla.
pub fn cursor_position() -> io::Result<(i32, i32)> {
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: `point` es un `POINT` válido y exclusivo durante la llamada.
    if unsafe { GetCursorPos(&mut point) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((point.x, point.y))
}

/// Mueve el cursor a `(x, y)` de pantalla.
pub fn move_cursor(x: i32, y: i32) -> io::Result<()> {
    // SAFETY: `SetCursorPos` solo recibe dos enteros.
    if unsafe { SetCursorPos(x, y) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Un clic izquierdo inyectado en `(x, y)` de pantalla. El cursor se queda ahí.
pub fn inject_click(x: i32, y: i32) -> io::Result<()> {
    move_cursor(x, y)?;
    // El movimiento de 0 px entrega `WM_MOUSEMOVE`: la ventana sabe dónde está el puntero al pulsar.
    send(&[
        mouse(MOUSEEVENTF_MOVE),
        mouse(MOUSEEVENTF_LEFTDOWN),
        mouse(MOUSEEVENTF_LEFTUP),
    ])
}

/// Pulsa y suelta la tecla `vk`, inyectada: va a la ventana que tenga el foco.
pub fn inject_key(vk: u16) -> io::Result<()> {
    send(&[key(vk, 0), key(vk, KEYEVENTF_KEYUP)])
}

fn mouse(flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn key(vk: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send_raw(inputs: &[INPUT]) -> usize {
    // SAFETY: `inputs` es un *slice* válido de `INPUT` y se pasan su longitud y el tamaño del elemento.
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    sent as usize
}

/// Envía las entradas de una vez. La última siempre suelta: si entra solo una parte, se reintenta
/// ella para no dejar un botón o una tecla hundidos.
fn send(inputs: &[INPUT]) -> io::Result<()> {
    let sent = send_raw(inputs);
    if sent == inputs.len() {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    let released = match inputs.last() {
        Some(last) if sent > 0 => send_raw(std::slice::from_ref(last)) == 1,
        _ => sent == 0,
    };
    Err(io::Error::new(
        error.kind(),
        format!(
            "SendInput: entraron {sent} de {}; nada hundido: {released} ({error})",
            inputs.len()
        ),
    ))
}

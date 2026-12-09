//! La captura del monitor principal con `Windows.Graphics.Capture` y su PNG con WIC, todo en memoria
//! (W-10c; RF-08.12, D-13, ADR-70). Nada se escribe en disco y ningún error lleva píxeles.
//!
//! Como en Linux con el portal, salen las ventanas de Dayana que estén a la vista (la isla, la
//! ventana o una aprobación): ninguna pide a Windows que la excluya.

use std::ffi::c_void;
use std::io;
use std::sync::OnceLock;
use std::thread::sleep;
use std::time::{Duration, Instant};
use std::{mem, ptr, slice};

use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HGLOBAL, POINT, S_OK};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_FLAG,
    D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{DXGI_ERROR_WAS_STILL_DRAWING, IDXGIDevice};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat24bppBGR,
    IWICBitmapFrameEncode, IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, IPropertyBag2};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, IStream, STREAM_SEEK_END, STREAM_SEEK_SET,
};
use windows::Win32::System::WinRT::Direct3D11::IDirect3DDxgiInterfaceAccess;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{HRESULT, IInspectable, Interface};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::core::{PCSTR, s, w};

use crate::com::{ComGuard, com_err};
use crate::last_error;

/// Plazo de todas las esperas de una captura (el primer fotograma y su copia).
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_EVERY: Duration = Duration::from_millis(10);
/// El lado máximo de una textura de D3D11.
const MAX_SIDE: u32 = 16_384;

/// El monitor principal en PNG. `Err`: no se llegó a leer la pantalla. `Ok(Err(_))`: se leyó, pero no
/// se pudo hacer el PNG. `stop` y el plazo se miran en cada espera. Bloqueante: en un hilo propio.
// shortcut: solo el monitor principal; recorrer los monitores si alguien pide otro.
pub fn screen_png(stop: &dyn Fn() -> bool) -> io::Result<io::Result<Vec<u8>>> {
    let deadline = Instant::now() + CAPTURE_TIMEOUT;
    ensure_waiting(stop, deadline)?;
    let pixels = grab(stop, deadline)?;
    Ok(encode_png(pixels.width, pixels.height, &pixels.bgr))
}

/// La pantalla ya copiada a memoria: filas seguidas de píxeles BGR.
struct Pixels {
    width: u32,
    height: u32,
    bgr: Vec<u8>,
}

fn ensure_waiting(stop: &dyn Fn() -> bool, deadline: Instant) -> io::Result<()> {
    if stop() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "captura: se pidió parar",
        ));
    }
    if Instant::now() >= deadline {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "captura: Windows no respondió a tiempo",
        ));
    }
    Ok(())
}

/// Cierra la captura al salir por cualquier camino.
struct Running {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
}

impl Drop for Running {
    fn drop(&mut self) {
        // Si el cierre falla no hay nada más que hacer: al soltar las referencias, COM lo libera.
        self.session.Close().ok();
        self.pool.Close().ok();
    }
}

/// Un fotograma del monitor principal. El dispositivo gráfico nace y muere aquí (CC-01).
fn grab(stop: &dyn Fn() -> bool, deadline: Instant) -> io::Result<Pixels> {
    // El primero, para soltarse el último: ningún objeto COM le sobrevive.
    let _com = ComGuard::init()?;
    let (device, context) = d3d_device()?;
    let winrt = winrt_device(&device)?;
    // SAFETY: no recibe punteros; con `DEFAULTTOPRIMARY` siempre devuelve un monitor.
    let monitor = unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) };
    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
        .map_err(|e| com_err("IGraphicsCaptureItemInterop", e))?;
    // SAFETY: `interop` está vivo y `monitor` lo acaba de dar Windows.
    let item: GraphicsCaptureItem =
        unsafe { interop.CreateForMonitor(monitor) }.map_err(|e| com_err("CreateForMonitor", e))?;
    let size = item
        .Size()
        .map_err(|e| com_err("GraphicsCaptureItem::Size", e))?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &winrt,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        1,
        size,
    )
    .map_err(|e| com_err("CreateFreeThreaded", e))?;
    let session = pool
        .CreateCaptureSession(&item)
        .map_err(|e| com_err("CreateCaptureSession", e))?;
    let running = Running { pool, session };
    ensure_waiting(stop, deadline)?;
    running
        .session
        .StartCapture()
        .map_err(|e| com_err("StartCapture", e))?;
    // Se mira el estado en vez de suscribirse a un evento: así la espera tiene plazo y se puede parar.
    let frame = loop {
        ensure_waiting(stop, deadline)?;
        match running.pool.TryGetNextFrame() {
            Ok(frame) => break frame,
            // Sin fotograma todavía, el puntero nulo llega como un error con código `S_OK`.
            Err(e) if e.code() == S_OK => sleep(POLL_EVERY),
            Err(e) => return Err(com_err("TryGetNextFrame", e)),
        }
    };
    let access: IDirect3DDxgiInterfaceAccess =
        frame
            .Surface()
            .and_then(|surface| surface.cast())
            .map_err(|e| com_err("Direct3D11CaptureFrame::Surface", e))?;
    // SAFETY: `access` es la superficie del fotograma, que sigue vivo.
    let texture: ID3D11Texture2D = unsafe { access.GetInterface() }
        .map_err(|e| com_err("IDirect3DDxgiInterfaceAccess::GetInterface", e))?;
    read_texture(&device, &context, &texture, stop, deadline)
}

/// Copia la textura a una de lectura y de ahí a memoria, sin el canal alfa.
fn read_texture(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
    stop: &dyn Fn() -> bool,
    deadline: Instant,
) -> io::Result<Pixels> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: `texture` está viva y `desc` es una estructura propia que se rellena.
    unsafe { texture.GetDesc(&mut desc) };
    let (width, height) = (desc.Width, desc.Height);
    if !(1..=MAX_SIDE).contains(&width)
        || !(1..=MAX_SIDE).contains(&height)
        || desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "captura: la textura no tiene el tamaño o el formato pedidos",
        ));
    }
    let readable = D3D11_TEXTURE2D_DESC {
        MipLevels: 1,
        ArraySize: 1,
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0.cast_unsigned(),
        MiscFlags: 0,
        ..desc
    };
    let mut staging = None;
    // SAFETY: `readable` vive durante la llamada, sin datos iniciales, y `staging` recibe la textura.
    unsafe { device.CreateTexture2D(&readable, None, Some(&mut staging)) }
        .map_err(|e| com_err("CreateTexture2D", e))?;
    let staging = staging.ok_or_else(|| io::Error::other("CreateTexture2D no dio la textura"))?;
    // SAFETY: las dos texturas son del mismo dispositivo y tienen el mismo tamaño y formato.
    unsafe { context.CopyResource(&staging, texture) };
    // SAFETY: `context` está vivo.
    unsafe { context.Flush() };
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    loop {
        ensure_waiting(stop, deadline)?;
        // SAFETY: `staging` es de lectura por la CPU y `mapped` es propia. Con `DO_NOT_WAIT` no bloquea.
        let map = unsafe {
            context.Map(
                &staging,
                0,
                D3D11_MAP_READ,
                D3D11_MAP_FLAG_DO_NOT_WAIT.0.cast_unsigned(),
                Some(&mut mapped),
            )
        };
        match map {
            Ok(()) => break,
            Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => sleep(POLL_EVERY),
            Err(e) => return Err(com_err("ID3D11DeviceContext::Map", e)),
        }
    }
    let bgr = copy_rows(&mapped, width, height);
    // SAFETY: empareja el `Map` que acaba de salir bien; `copy_rows` no guarda el puntero.
    unsafe { context.Unmap(&staging, 0) };
    Ok(Pixels {
        width,
        height,
        bgr: bgr?,
    })
}

fn copy_rows(mapped: &D3D11_MAPPED_SUBRESOURCE, width: u32, height: u32) -> io::Result<Vec<u8>> {
    // `u32 → usize` no pierde nada en Windows de 32 o 64 bits.
    let (width, height, pitch) = (width as usize, height as usize, mapped.RowPitch as usize);
    let row_bytes = width * 4;
    if mapped.pData.is_null() || pitch < row_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "captura: la copia de la pantalla no tiene el tamaño esperado",
        ));
    }
    let base = mapped.pData.cast::<u8>().cast_const();
    let mut bgr = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        // SAFETY: la textura mapeada tiene `height` filas separadas `pitch` bytes.
        let start = unsafe { base.add(y * pitch) };
        // SAFETY: cada fila tiene al menos `row_bytes <= pitch` bytes y sigue mapeada.
        let row = unsafe { slice::from_raw_parts(start, row_bytes) };
        for [b, g, r, _] in row.as_chunks::<4>().0 {
            bgr.extend_from_slice(&[*b, *g, *r]);
        }
    }
    Ok(bgr)
}

type CreateDeviceFn = unsafe extern "system" fn(
    *mut c_void,
    D3D_DRIVER_TYPE,
    *mut c_void,
    D3D11_CREATE_DEVICE_FLAG,
    *const D3D_FEATURE_LEVEL,
    u32,
    u32,
    *mut Option<ID3D11Device>,
    *mut D3D_FEATURE_LEVEL,
    *mut Option<ID3D11DeviceContext>,
) -> HRESULT;
type WrapDeviceFn = unsafe extern "system" fn(*mut c_void, *mut Option<IInspectable>) -> HRESULT;

/// Una función de `d3d11.dll`, que se carga con la primera captura (CC-01): enlazada como las demás,
/// entraría en el demonio al arrancar.
// shortcut: la DLL y el controlador gráfico quedan mapeados tras la primera captura (solo se suelta el
// dispositivo); pasar la captura a un hijo si en el PC la memoria en reposo no vuelve a lo de antes.
fn d3d11(name: PCSTR) -> io::Result<unsafe extern "system" fn() -> isize> {
    static MODULE: OnceLock<usize> = OnceLock::new();
    let module = match MODULE.get() {
        Some(module) => *module,
        None => {
            // SAFETY: el nombre es un literal terminado en NUL y solo se busca en System32.
            let loaded = unsafe {
                LoadLibraryExW(
                    w!("d3d11.dll"),
                    ptr::null_mut(),
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            };
            if loaded.is_null() {
                return Err(last_error("LoadLibraryExW(d3d11.dll)"));
            }
            *MODULE.get_or_init(|| loaded as usize)
        }
    };
    // SAFETY: `module` es `d3d11.dll`, que no se descarga nunca, y `name` termina en NUL.
    let found = unsafe { GetProcAddress(module as *mut c_void, name) };
    found.ok_or_else(|| last_error("GetProcAddress(d3d11.dll)"))
}

fn d3d_device() -> io::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let found = d3d11(s!("D3D11CreateDevice"))?;
    // SAFETY: es la dirección de `D3D11CreateDevice`, cuya firma documentada es `CreateDeviceFn`.
    let create =
        unsafe { mem::transmute::<unsafe extern "system" fn() -> isize, CreateDeviceFn>(found) };
    let (mut device, mut context) = (None, None);
    // SAFETY: sin adaptador, módulo ni lista de niveles (punteros nulos permitidos); `device` y
    // `context` son huecos propios que admiten la interfaz o el nulo.
    let hr = unsafe {
        create(
            ptr::null_mut(),
            D3D_DRIVER_TYPE_HARDWARE,
            ptr::null_mut(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            ptr::null(),
            0,
            D3D11_SDK_VERSION,
            &mut device,
            ptr::null_mut(),
            &mut context,
        )
    };
    hr.ok().map_err(|e| com_err("D3D11CreateDevice", e))?;
    device
        .zip(context)
        .ok_or_else(|| io::Error::other("D3D11CreateDevice no dio el dispositivo"))
}

/// El dispositivo de D3D11 visto desde WinRT.
fn winrt_device(device: &ID3D11Device) -> io::Result<IDirect3DDevice> {
    let dxgi: IDXGIDevice = device.cast().map_err(|e| com_err("IDXGIDevice", e))?;
    let found = d3d11(s!("CreateDirect3D11DeviceFromDXGIDevice"))?;
    // SAFETY: es la dirección de esa función, cuya firma documentada es `WrapDeviceFn`.
    let wrap =
        unsafe { mem::transmute::<unsafe extern "system" fn() -> isize, WrapDeviceFn>(found) };
    let mut inspectable = None;
    // SAFETY: `dxgi` está vivo e `inspectable` es un hueco propio.
    let hr = unsafe { wrap(dxgi.as_raw(), &mut inspectable) };
    hr.ok()
        .map_err(|e| com_err("CreateDirect3D11DeviceFromDXGIDevice", e))?;
    inspectable
        .ok_or_else(|| io::Error::other("no hay dispositivo WinRT"))?
        .cast()
        .map_err(|e| com_err("IDirect3DDevice", e))
}

/// El PNG de `bgr` (`width` × `height`, 3 bytes por píxel) con WIC, sobre un flujo en memoria.
fn encode_png(width: u32, height: u32, bgr: &[u8]) -> io::Result<Vec<u8>> {
    let sides = 1..=MAX_SIDE;
    // Con los lados acotados, `width * height * 3` cabe en `u32`.
    if !sides.contains(&width)
        || !sides.contains(&height)
        || bgr.len() != width as usize * height as usize * 3
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "captura: los píxeles no casan con el tamaño",
        ));
    }
    let _com = ComGuard::init()?;
    // SAFETY: COM está iniciado en este hilo y el CLSID es el de la fábrica de WIC.
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| com_err("CoCreateInstance(WIC)", e))?;
    // SAFETY: con un `HGLOBAL` nulo el flujo reserva su memoria, y `true` la libera con él.
    let stream: IStream = unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), true) }
        .map_err(|e| com_err("CreateStreamOnHGlobal", e))?;
    // SAFETY: el GUID es una constante y no se pide un fabricante.
    let encoder = unsafe { factory.CreateEncoder(&GUID_ContainerFormatPng, ptr::null()) }
        .map_err(|e| com_err("CreateEncoder", e))?;
    // SAFETY: `stream` y `encoder` están vivos.
    unsafe { encoder.Initialize(&stream, WICBitmapEncoderNoCache) }
        .map_err(|e| com_err("IWICBitmapEncoder::Initialize", e))?;
    let mut frame: Option<IWICBitmapFrameEncode> = None;
    // SAFETY: `frame` es un hueco propio y las opciones (nulas) no se piden.
    unsafe { encoder.CreateNewFrame(&mut frame, ptr::null_mut()) }
        .map_err(|e| com_err("CreateNewFrame", e))?;
    let frame = frame.ok_or_else(|| io::Error::other("CreateNewFrame no dio el fotograma"))?;
    // SAFETY: sin opciones.
    unsafe { frame.Initialize(None::<&IPropertyBag2>) }
        .map_err(|e| com_err("IWICBitmapFrameEncode::Initialize", e))?;
    // SAFETY: `frame` está inicializado.
    unsafe { frame.SetSize(width, height) }.map_err(|e| com_err("SetSize", e))?;
    let mut format = GUID_WICPixelFormat24bppBGR;
    // SAFETY: `format` es propio; WIC escribe en él el formato que va a usar.
    unsafe { frame.SetPixelFormat(&mut format) }.map_err(|e| com_err("SetPixelFormat", e))?;
    if format != GUID_WICPixelFormat24bppBGR {
        return Err(io::Error::other(
            "el codificador PNG no admite BGR de 24 bits",
        ));
    }
    // SAFETY: `bgr` tiene `height` filas de `width * 3` bytes, comprobado arriba.
    unsafe { frame.WritePixels(height, width * 3, bgr) }.map_err(|e| com_err("WritePixels", e))?;
    // SAFETY: `frame` está vivo y completo.
    unsafe { frame.Commit() }.map_err(|e| com_err("IWICBitmapFrameEncode::Commit", e))?;
    // SAFETY: `encoder` está vivo y su único fotograma, cerrado.
    unsafe { encoder.Commit() }.map_err(|e| com_err("IWICBitmapEncoder::Commit", e))?;
    contents(&stream)
}

/// Todo lo escrito en `stream`.
fn contents(stream: &IStream) -> io::Result<Vec<u8>> {
    let mut end = 0u64;
    // SAFETY: `stream` está vivo y `end` es propio.
    unsafe { stream.Seek(0, STREAM_SEEK_END, Some(&mut end)) }
        .map_err(|e| com_err("IStream::Seek", e))?;
    // SAFETY: vuelve al principio; no se pide la posición.
    unsafe { stream.Seek(0, STREAM_SEEK_SET, None) }.map_err(|e| com_err("IStream::Seek", e))?;
    let length = u32::try_from(end)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "captura: PNG enorme"))?;
    let mut bytes = vec![0; length as usize];
    let mut read = 0u32;
    // SAFETY: `bytes` tiene `length` bytes y `read` es propio.
    let hr = unsafe { stream.Read(bytes.as_mut_ptr().cast(), length, Some(&mut read)) };
    hr.ok().map_err(|e| com_err("IStream::Read", e))?;
    if read != length {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "captura: el PNG se leyó a medias",
        ));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::process::Process;

    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

    /// Ancho y alto que declara la cabecera `IHDR`, tras comprobar la firma.
    fn dimensions(png: &[u8]) -> (u32, u32) {
        assert!(png.starts_with(SIGNATURE), "sin la firma PNG");
        assert_eq!(&png[12..16], b"IHDR");
        let at = |i: usize| u32::from_be_bytes([png[i], png[i + 1], png[i + 2], png[i + 3]]);
        (at(16), at(20))
    }

    #[test]
    fn synthetic_pixels_become_a_png_of_their_size() {
        let bgr: Vec<u8> = (0..3 * 2 * 3).collect();
        let png = encode_png(3, 2, &bgr).expect("PNG");
        assert_eq!(dimensions(&png), (3, 2));
        assert!(png.windows(4).any(|w| w == b"IEND"), "PNG sin final");
    }

    #[test]
    fn pixels_that_do_not_match_the_size_are_rejected() {
        for (w, h, len) in [
            (0, 1, 0),
            (1, 0, 0),
            (2, 2, 11),
            (2, 2, 13),
            (u32::MAX, u32::MAX, 3),
        ] {
            let err = encode_png(w, h, &vec![0; len]).expect_err("tamaño imposible");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{w}x{h} con {len}");
        }
    }

    #[test]
    fn a_wait_ends_when_asked_to_stop_or_past_its_deadline() {
        let later = Instant::now() + Duration::from_secs(60);
        assert!(ensure_waiting(&|| false, later).is_ok());
        let stopped = ensure_waiting(&|| true, later).expect_err("parada");
        assert_eq!(stopped.kind(), io::ErrorKind::Interrupted);
        let late = ensure_waiting(&|| false, Instant::now()).expect_err("fuera de plazo");
        assert_eq!(late.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn a_capture_asked_to_stop_never_grabs_the_screen() {
        let err = screen_png(&|| true).expect_err("ya parada");
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    }

    fn mapped(data: &mut [u8], pitch: u32) -> D3D11_MAPPED_SUBRESOURCE {
        D3D11_MAPPED_SUBRESOURCE {
            pData: data.as_mut_ptr().cast(),
            RowPitch: pitch,
            DepthPitch: 0,
        }
    }

    /// Con relleno al final de cada fila (`RowPitch > width * 4`) se copian solo los píxeles, en BGR y
    /// sin el alfa, y el relleno (aquí 0xEE) no llega a la salida.
    #[test]
    fn copy_rows_skips_the_row_padding_and_drops_the_alpha() {
        // 2x2 píxeles; cada fila: 2 píxeles BGRA (8 bytes) + 4 de relleno.
        let mut data = vec![
            1, 2, 3, 255, 4, 5, 6, 255, 0xEE, 0xEE, 0xEE, 0xEE, //
            7, 8, 9, 255, 10, 11, 12, 255, 0xEE, 0xEE, 0xEE, 0xEE,
        ];
        let bgr = copy_rows(&mapped(&mut data, 12), 2, 2).expect("copia");
        assert_eq!(bgr, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
    }

    #[test]
    fn copy_rows_with_no_padding_copies_every_pixel() {
        let mut data = vec![1, 2, 3, 0, 4, 5, 6, 0];
        let bgr = copy_rows(&mapped(&mut data, 8), 2, 1).expect("copia");
        assert_eq!(bgr, [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn copy_rows_rejects_a_null_pointer_and_a_pitch_shorter_than_a_row() {
        let null = D3D11_MAPPED_SUBRESOURCE {
            pData: ptr::null_mut(),
            RowPitch: 8,
            DepthPitch: 0,
        };
        let mut data = vec![0; 16];
        for (mapped, why) in [(null, "pData nulo"), (mapped(&mut data, 7), "pitch corto")] {
            let err = copy_rows(&mapped, 2, 1).expect_err(why);
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{why}");
        }
    }

    fn resident() -> u64 {
        Process::open(std::process::id())
            .and_then(|p| p.working_set())
            .expect("memoria propia")
    }

    /// La imagen no se guarda ni se imprime: solo la cabecera, las dimensiones y la memoria (CC-01).
    #[test]
    #[ignore = "PC: captura la pantalla del usuario"]
    fn the_real_screen_is_captured_again_and_again_from_several_threads() {
        let shot = |who: &str| {
            let png = screen_png(&|| false).expect("captura").expect("PNG");
            let (width, height) = dimensions(&png);
            println!(
                "{who}: {width}x{height}, {} bytes, {} KiB residentes",
                png.len(),
                resident() / 1024
            );
            assert!(width >= 640 && height >= 480);
        };
        println!("antes: {} KiB residentes", resident() / 1024);
        for round in 0..3 {
            shot(&format!("mismo hilo {round}"));
        }
        for thread in 0..2 {
            std::thread::scope(|s| {
                s.spawn(|| shot(&format!("hilo nuevo {thread}")))
                    .join()
                    .expect("el hilo no entra en pánico");
            });
        }
        std::thread::sleep(Duration::from_secs(5));
        println!("5 s después: {} KiB residentes", resident() / 1024);
    }
}

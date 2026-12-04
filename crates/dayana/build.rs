//! Incrusta `data/icons/dayana.ico` en `dayana.exe` (recurso de icono con id 1; W-08b, ADR-74). La bandeja
//! lo carga con `Icon::from_resource(1, None)`. Solo en Windows; sin `embed-resource`: `windres` de MinGW.
//! Si `windres` falla o no está, el build falla: un exe sin icono no se entrega en silencio.

use std::path::PathBuf;
use std::process::Command;

fn main() -> Result<(), String> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=WINDRES");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return Ok(());
    }
    let var = |name: &str| std::env::var_os(name).ok_or_else(|| format!("falta {name}"));
    let manifest = PathBuf::from(var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(var("OUT_DIR")?);
    let ico = manifest.join("../../data/icons/dayana.ico");
    let ico = ico
        .canonicalize()
        .map_err(|e| format!("no se encuentra {}: {e}", ico.display()))?;
    println!("cargo:rerun-if-changed={}", ico.display());

    let rc = out_dir.join("dayana-icon.rc");
    let object = out_dir.join("dayana-icon.o");
    // Las barras `/` valen en MinGW y no hay que escapar nada.
    let ico_text = ico.to_string_lossy().replace('\\', "/");
    std::fs::write(&rc, format!("1 ICON \"{ico_text}\"\n"))
        .map_err(|e| format!("no se pudo escribir {}: {e}", rc.display()))?;

    let windres =
        std::env::var_os("WINDRES").unwrap_or_else(|| "x86_64-w64-mingw32-windres".into());
    // El reaper de F2-U19 es del demonio; un script de build corre `windres` y espera a que acabe.
    #[allow(clippy::disallowed_methods)]
    let status = Command::new(&windres)
        .arg("-O")
        .arg("coff")
        .arg("-i")
        .arg(&rc)
        .arg("-o")
        .arg(&object)
        .status()
        .map_err(|e| format!("no se pudo ejecutar {}: {e}", windres.to_string_lossy()))?;
    if !status.success() {
        return Err(format!("{} falló ({status})", windres.to_string_lossy()));
    }
    println!("cargo:rustc-link-arg-bins={}", object.display());
    Ok(())
}

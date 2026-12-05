#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-13b-1 (#52), fase RED: contrato de texto entre `install.ps1`, `scripts/build-windows.sh` y el código.
//! El instalador registra el AUMID de los avisos (la constante vive en `dayana::tray::AUMID`, solo en Windows) y el paquete
//! lleva `dayana.ico` verificado. Sin PowerShell en CI, solo se comprueba el texto; lo que hace de verdad
//! se prueba a mano en el PC (G3).
//!
//! Las cadenas buscadas se arman con `concat!` o `format!` para que ninguna aserción pueda pasar por
//! encontrar su propio literal; además, estas pruebas leen otros archivos, nunca el suyo.

const INSTALL_PS1: &str = include_str!("../../../install.ps1");
const BUILD_SH: &str = include_str!("../../../scripts/build-windows.sh");

/// AUMID esperado. `dayana::tray` solo existe en Windows (y en las pruebas de la propia biblioteca), así que
/// en Linux se escribe aquí; la prueba `aumid_matches_the_tray_constant` lo cruza con la constante.
const AUMID: &str = concat!("io.github.andresdvst", ".Dayana");

/// Nombre del icono del paquete, armado aparte para no repetir el literal en cada aserción.
const ICO: &str = concat!("dayana", ".ico");

/// Cuerpo de `function <name>` hasta la siguiente función de primer nivel (o el final del archivo).
fn function_body<'a>(src: &'a str, name: &str) -> &'a str {
    let head = format!("\nfunction {name} ");
    let start = src
        .find(&head)
        .unwrap_or_else(|| panic!("install.ps1 no define `function {name}`"));
    let rest = &src[start + 1..];
    let end = rest.find("\nfunction ").unwrap_or(rest.len());
    &rest[..end]
}

#[test]
fn the_aumid_is_defined_exactly_once() {
    let def = format!("$Aumid = '{AUMID}'");
    let n = INSTALL_PS1.matches(&def).count();
    assert_eq!(
        n, 1,
        "install.ps1 debe definir exactamente una vez `{def}` (una sola fuente del AUMID); hoy aparece {n} veces"
    );
}

#[cfg(windows)]
#[test]
fn aumid_matches_the_tray_constant() {
    assert_eq!(AUMID, dayana::tray::AUMID);
}

#[test]
fn registry_path_uses_the_aumid_variable() {
    let path = concat!("Software\\Classes\\", "AppUserModelId\\");
    assert!(
        INSTALL_PS1
            .lines()
            .any(|l| l.contains(path) && l.contains("$Aumid")),
        "install.ps1 debe tener una línea con `{path}` y `$Aumid` (la ruta de la clave del AUMID en HKCU)"
    );
}

#[test]
fn install_writes_display_name_and_icon_uri() {
    let install = function_body(INSTALL_PS1, "Install-Dayana");
    for value in [concat!("Display", "Name"), concat!("Icon", "Uri")] {
        assert!(
            install.contains(value),
            "Install-Dayana debe escribir el valor `{value}` de la clave del AUMID"
        );
    }
    assert!(
        install.contains("$Aumid"),
        "Install-Dayana debe registrar la clave del AUMID usando `$Aumid`"
    );
}

#[test]
fn uninstall_names_the_aumid_key() {
    let uninstall = function_body(INSTALL_PS1, "Uninstall-Dayana");
    assert!(
        uninstall.contains("$Aumid"),
        "Uninstall-Dayana debe borrar la clave del AUMID (`$Aumid`), igual que la clave Run"
    );
}

#[test]
fn uninstall_deletes_the_key_with_dotnet() {
    let uninstall = function_body(INSTALL_PS1, "Uninstall-Dayana");
    assert!(
        uninstall.contains("DeleteSubKeyTree"),
        "Uninstall-Dayana debe borrar la clave del AUMID con `DeleteSubKeyTree` (.NET, no cmdlets de HKCU:)"
    );
}

fn requires_icon(function_name: &str) {
    let body = function_body(INSTALL_PS1, function_name);
    assert!(
        body.contains(ICO),
        "`{function_name}` de install.ps1 debe nombrar `{ICO}` (exigirlo, verificarlo o copiarlo)"
    );
}

#[test]
fn the_manifest_requires_the_icon() {
    requires_icon("Read-Manifest");
}

#[test]
fn the_package_requires_and_verifies_the_icon() {
    requires_icon("Get-VerifiedPackage");
}

#[test]
fn phase_2_copies_and_verifies_the_icon() {
    requires_icon("Invoke-Phase2");
}

#[test]
fn build_copies_the_icon() {
    let source = format!("data/icons/{ICO}");
    assert!(
        BUILD_SH
            .lines()
            .any(|l| l.trim_start().starts_with("cp ") && l.contains(&source)),
        "build-windows.sh debe copiar `{source}` al paquete con una línea `cp … {source} …`"
    );
}

#[test]
fn build_adds_the_icon_to_sha256sums() {
    let sums_line = BUILD_SH
        .lines()
        .find(|l| l.contains(">SHA256SUMS"))
        .expect("build-windows.sh debe generar SHA256SUMS con `>SHA256SUMS`");
    assert!(
        sums_line.contains(ICO),
        "la línea que genera SHA256SUMS debe incluir `{ICO}`: `{sums_line}`"
    );
}

#[test]
fn build_removes_the_icon_with_rm_f() {
    let rm = BUILD_SH
        .lines()
        .find(|l| l.trim_start().starts_with("rm -f"))
        .expect("build-windows.sh debe limpiar con `rm -f`");
    assert!(
        rm.contains(ICO),
        "la línea `rm -f` debe incluir `{ICO}` (solo los archivos del paquete): `{rm}`"
    );
}

#[test]
fn build_checks_the_icon_against_its_sha256() {
    let sha_ico = format!("{ICO}.sha256");
    assert!(
        BUILD_SH.contains(&sha_ico),
        "build-windows.sh debe comprobar el icono contra su línea `ico` de `data/icons/{sha_ico}`"
    );
}

/// El paquete se lanza con `dayana.exe` sin argumentos por la clave Run: en Windows el demonio sin
/// argumentos no sabe qué hacer (solo `--text` o `--pipe`). La Run tiene que llevar `--pipe` para que
/// arranque la tubería con la ventana.
#[test]
fn run_key_starts_the_pipe() {
    let install = function_body(INSTALL_PS1, "Install-Dayana");
    let pipe_arg = concat!("--", "pipe");
    assert!(
        install
            .lines()
            .any(|l| l.contains("$command") && l.contains("$installedExe") && l.contains(pipe_arg)),
        "Install-Dayana debe armar `$command` como la ruta del exe instalado más `{pipe_arg}`"
    );
    assert!(
        install.contains("Set-HkcuValue $RunKey 'Dayana' $command"),
        "Install-Dayana debe escribir ese `$command` en la clave Run"
    );
}

/// `Get-DetectedSids` no puede llamar al exe con `& $Exe`: así no captura el stderr ni distingue el
/// código de salida de un fallo de arranque. Tiene que usar un `ProcessStartInfo` redirigido.
#[test]
fn detect_uses_a_redirected_process() {
    let detect = function_body(INSTALL_PS1, "Get-DetectedSids");
    let bad = concat!("& $Exe", " '--detect'");
    assert!(
        !detect.contains(bad),
        "Get-DetectedSids no debe invocar `{bad}` (no captura el stderr)"
    );
    assert!(
        detect.contains("ProcessStartInfo") && detect.contains("RedirectStandardError"),
        "Get-DetectedSids debe lanzar el exe con `ProcessStartInfo` y redirigir el stderr"
    );
}

/// Los dos binarios con interfaz gráfica tienen que declarar el subsistema `windows`: sin él, al
/// arrancarlos se abre una consola. Se arma la cadena con `concat!` para no casar con el propio literal.
#[test]
fn gui_binaries_declare_the_windows_subsystem() {
    let attr = concat!("windows_subsystem", " = \"windows\"");
    let sources = [
        ("crates/dayana/src/main.rs", include_str!("../src/main.rs")),
        (
            "crates/dayana-win-ui/src/main.rs",
            include_str!("../../dayana-win-ui/src/main.rs"),
        ),
    ];
    for (name, src) in sources {
        assert!(
            src.contains(attr),
            "{name} debe declarar `{attr}` (si no, al arrancar se abre una consola)"
        );
    }
}

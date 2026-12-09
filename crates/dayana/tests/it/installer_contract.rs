#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-13b-1 (#52), fase RED: contrato de texto entre `install.ps1`, `scripts/build-windows.sh` y el código.
//! El instalador registra el AUMID de los avisos (la constante vive en `dayana::tray::AUMID`, solo en Windows) y el paquete
//! lleva `dayana.ico` verificado. Sin PowerShell en CI, solo se comprueba el texto; lo que hace de verdad
//! se prueba a mano en el PC (G3).
//!
//! Las cadenas buscadas se arman con `concat!` o `format!` para que ninguna aserción pueda pasar por
//! encontrar su propio literal; además, estas pruebas leen otros archivos, nunca el suyo.

const INSTALL_PS1: &str = include_str!("../../../../install.ps1");
const BUILD_SH: &str = include_str!("../../../../scripts/build-windows.sh");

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
        (
            "crates/dayana/src/main.rs",
            include_str!("../../src/main.rs"),
        ),
        (
            "crates/dayana-win-ui/src/main.rs",
            include_str!("../../../dayana-win-ui/src/main.rs"),
        ),
    ];
    for (name, src) in sources {
        assert!(
            src.contains(attr),
            "{name} debe declarar `{attr}` (si no, al arrancar se abre una consola)"
        );
    }
}

// --- W-13b-2 (#88): lo que descarga el instalador ---

/// El código que fija el sha256 de Silero (`MODEL_SHA256` es privada en `dayana-voice`).
const VAD_RS: &str = include_str!("../../../dayana-voice/src/vad/mod.rs");

/// El texto de install.ps1 entre `start` y la primera línea que sea solo `end`.
fn block(start: &str, end: &str) -> &'static str {
    let from = INSTALL_PS1
        .find(start)
        .expect("falta el bloque en install.ps1");
    let rest = &INSTALL_PS1[from..];
    let len = rest.find(&format!("\n{end}\n")).expect("bloque sin cierre");
    &rest[..len]
}

/// Lo que va entre la primera `'` después de `key` y la siguiente.
fn quoted<'a>(text: &'a str, key: &str) -> &'a str {
    let rest = &text[text.find(key).unwrap_or_else(|| panic!("falta `{key}`")) + key.len()..];
    rest.split('\'').nth(1).expect("valor entre comillas")
}

/// Las líneas `'nombre sha256'` de un trozo de `$ZipSources`.
fn zip_files(sources: &'static str) -> Vec<(&'static str, &'static str)> {
    sources
        .lines()
        .filter_map(|l| l.trim().strip_prefix('\'')?.strip_suffix('\''))
        .filter_map(|l| l.split_once(' '))
        .filter(|(name, _)| !name.ends_with('\''))
        .collect()
}

#[test]
fn the_installer_checks_exactly_the_pinned_third_party_files() {
    // De fuera de PINNED: la ONNX Runtime del VAD y pdftotext (sus sumas, calculadas del paquete oficial).
    let mut expected = vec![
        (
            "onnxruntime.dll",
            "2a24789bb06768fe41e5287ca3f35851861bc7902d2f5bf68c6bb9a4dc3c7332",
        ),
        (
            "pdftotext.exe",
            "11fdcebb19c91c7733d6067105a5b1c08f0dc4110de20dc11a66e7936b65d968",
        ),
    ];
    let models = block("\n$Models = @(", ")");
    for p in dayana::voice::verified::PINNED {
        if !models.contains(&format!("Name = '{}'", p.name)) {
            expected.push((p.name, p.sha256));
        }
    }
    let mut found = zip_files(block("\n$ZipSources = @{", "}"));
    found.sort_unstable();
    expected.sort_unstable();
    assert_eq!(found, expected);
}

#[test]
fn the_installer_models_match_the_voice() {
    let config = dayana_common::config::VoiceConfig::default();
    let voice = config.piper_voice();
    let silero_sha = VAD_RS
        .lines()
        .find_map(|l| l.strip_prefix("const MODEL_SHA256: &str = \""))
        .and_then(|l| l.strip_suffix("\";"))
        .expect("MODEL_SHA256 en vad/mod.rs");
    let pinned = |name: &str| {
        let p = dayana::voice::verified::PINNED
            .iter()
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("{name} no está en PINNED"));
        (p.name.to_owned(), p.size, p.sha256.to_owned())
    };
    let expected = [
        pinned(config.whisper_model()),
        (
            dayana_voice::vad::SILERO_MODEL.to_owned(),
            2_327_524,
            silero_sha.to_owned(),
        ),
        pinned(&format!("{voice}.onnx")),
        pinned(&format!("{voice}.onnx.json")),
    ];
    let models = block("\n$Models = @(", ")");
    let found: Vec<_> = models
        .split("@{ ")
        .skip(1)
        .map(|m| {
            let size = m.split("Size = ").nth(1).and_then(|s| s.split(';').next());
            (
                quoted(m, "Name = ").to_owned(),
                size.and_then(|s| s.parse::<u64>().ok()).expect("Size"),
                quoted(m, "Sha = ").to_owned(),
            )
        })
        .collect();
    assert_eq!(found, expected);
}

#[test]
fn the_installer_downloads_the_pinned_zips() {
    let table = block("\nfunction Get-Zips {", "}");
    let sources = block("\n$ZipSources = @{", "}");
    let zips = [
        (
            "whisper-bin-x64.zip",
            "ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b",
            "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip",
            9_168_428_u64,
        ),
        (
            "piper_windows_amd64.zip",
            "f3c58906402b24f3a96d92145f58acba6d86c9b5db896d207f78dc80811efcea",
            "https://github.com/rhasspy/piper/releases/download/2023.11.14-2/piper_windows_amd64.zip",
            22_477_236,
        ),
        (
            "onnxruntime.nupkg",
            "359b4782cfa2e288e6c4bbb9da1c231b085fb8e0d149faf8c3c843f54576559b",
            "https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime/1.21.0/microsoft.ml.onnxruntime.1.21.0.nupkg",
            120_110_707,
        ),
        (
            "xpdf-tools-win.zip",
            "2b6ca45da794e7854a6468fd6c8063fde62701f001ce03fa4f603eab7e15a0b6",
            "https://dl.xpdfreader.com/xpdf-tools-win-4.06.zip",
            12_826_385,
        ),
    ];
    assert_eq!(table.matches("Zip = '").count(), zips.len());
    for (name, sha, url, size) in zips {
        let entry = &table[table.find(&format!("Zip = '{name}'")).expect(name)..];
        assert_eq!(quoted(entry, "Sha = "), sha, "{name}");
        let source = &sources[sources.find(&format!("'{name}' = @{{")).expect(name)..];
        assert_eq!(quoted(source, "Url = "), url, "{name}");
        assert!(
            source.starts_with(&format!("'{name}' = @{{ Size = {size};")),
            "{name}"
        );
    }
    // El zip de Whisper es el mismo que documenta la tabla de confianza.
    assert!(include_str!("../../src/voice/verified.rs").contains(zips[0].1));
    let urls = block("\n$Models = @(", ")");
    assert!(!urls.contains("http://") && !sources.contains("http://"));
}

/// Todo lo que usa la fase 2 tiene que viajar en el texto elevado.
#[test]
fn phase_2_carries_the_zip_functions() {
    let elevated = function_body(INSTALL_PS1, "Invoke-ElevatedPhase");
    for name in ["'Get-Zips'", "'Expand-Zip'", "'Get-Sha256Hex'"] {
        assert!(
            elevated.contains(name),
            "falta {name} en la lista de la fase 2"
        );
    }
}

/// El valor de la constante `&str` cuya declaración empieza por `decl` en un fuente de Rust.
fn rust_str(src: &'static str, decl: &str) -> &'static str {
    let rest = &src[src.find(decl).unwrap_or_else(|| panic!("falta `{decl}`")) + decl.len()..];
    rest.split('"').nth(1).expect("valor entre comillas")
}

/// Los nombres de la lista de binarios `decl` del demonio; `exe` resuelve el que va por constante.
/// Se lee como texto porque esos módulos no se ven desde una prueba de integración en Linux.
fn rust_list(src: &'static str, decl: &str, exe: (&str, &'static str)) -> Vec<&'static str> {
    let rest = &src[src.find(decl).unwrap_or_else(|| panic!("falta `{decl}`")) + decl.len()..];
    rest[..rest.find("];").expect("lista sin cierre")]
        .lines()
        .map(|l| l.trim().trim_end_matches(','))
        .filter(|l| !l.is_empty())
        .map(|l| {
            if l == exe.0 {
                exe.1
            } else {
                l.trim_matches('"')
            }
        })
        .collect()
}

/// Cada zip deja sus archivos donde el demonio los busca: carpeta, subcarpeta obligatoria y nombres.
#[test]
fn each_zip_lands_where_the_daemon_looks() {
    let voice = include_str!("../../src/platform/windows/voice.rs");
    let cli = include_str!("../../src/voice/stt/cli.rs");
    let piper = include_str!("../../src/voice/tts/speaker_win.rs");
    let pdf = include_str!("../../src/tools/fs/pdf_windows.rs");
    let whisper_exe = rust_str(cli, "pub const WHISPER_EXE: &str = ");
    let piper_exe = rust_str(piper, "pub const PIPER_EXE: &str = ");
    // En la raíz, junto a dayana.exe: la ONNX Runtime del VAD y pdftotext.
    let ort = "onnxruntime.dll";
    assert!(VAD_RS.contains(&format!("Ok(dir.join(\"{ort}\"))")));
    let zips = [
        (
            "whisper-bin-x64.zip",
            rust_str(voice, "\nconst WHISPER_DIR: &str = "),
            "",
            rust_list(
                cli,
                "const WHISPER_BINARIES: &[&str] = &[",
                ("WHISPER_EXE", whisper_exe),
            ),
        ),
        (
            "piper_windows_amd64.zip",
            rust_str(voice, "\nconst PIPER_DIR: &str = "),
            // Los datos que `piper.exe` necesita a su lado (no son una constante del demonio).
            "espeak-ng-data",
            rust_list(
                piper,
                "const BINARIES: &[&str] = &[",
                ("PIPER_EXE", piper_exe),
            ),
        ),
        ("onnxruntime.nupkg", "", "", vec![ort]),
        (
            "xpdf-tools-win.zip",
            "",
            "",
            vec![rust_str(pdf, "\nconst PDF_EXE: &str = ")],
        ),
    ];
    let table = block("\nfunction Get-Zips {", "}");
    let sources = block("\n$ZipSources = @{", "}");
    for (zip, dir, need, mut names) in zips {
        let entry = &table[table.find(&format!("Zip = '{zip}'")).expect(zip)..];
        assert_eq!(quoted(entry, "Dir = "), dir, "Dir de {zip}");
        let source = &sources[sources.find(&format!("'{zip}' = @{{")).expect(zip)..];
        let source = &source[..source.find("\n    ) }").expect("bloque de zip sin cierre")];
        assert_eq!(quoted(source, "Need = "), need, "Need de {zip}");
        let mut found: Vec<_> = zip_files(source).into_iter().map(|(n, _)| n).collect();
        found.sort_unstable();
        names.sort_unstable();
        assert_eq!(found, names, "archivos de {zip}");
    }
}

/// La carpeta de modelos del instalador es la que resuelve el demonio en Windows.
#[test]
fn the_models_dir_is_the_one_the_daemon_resolves() {
    let home = std::path::Path::new("/H");
    let roaming = std::path::Path::new("/R");
    let local = std::path::Path::new("/L");
    let paths = dayana_common::paths::Paths::resolve_windows(home, roaming, local);
    let name = paths
        .models_dir
        .strip_prefix(local)
        .ok()
        .and_then(|p| p.to_str())
        .expect("models_dir cuelga de LocalAppData");
    let line = format!("$modelsDir = Join-Path $roots.Local '{name}'");
    assert!(
        function_body(INSTALL_PS1, "Install-Dayana")
            .lines()
            .any(|l| l.trim() == line),
        "Install-Dayana debe tener la línea `{line}`"
    );
}

/// La copia protegida de cada zip se compara con su sha256 antes de extraer nada. Las líneas se
/// comparan desde su inicio, así que una comentada no cuenta.
#[test]
fn phase_2_verifies_each_zip_before_expanding_it() {
    let lines: Vec<_> = function_body(INSTALL_PS1, "Invoke-Phase2")
        .lines()
        .map(str::trim)
        .collect();
    let check = "if ((Get-Sha256Hex $zip) -ine $p.Sha) { return 18 }";
    let verified = lines.iter().position(|l| *l == check);
    let expanded = lines.iter().position(|l| l.starts_with("Expand-Zip $zip "));
    let verified =
        verified.unwrap_or_else(|| panic!("Invoke-Phase2 debe tener la línea `{check}`"));
    let expanded = expanded.expect("Invoke-Phase2 debe extraer con `Expand-Zip $zip`");
    assert!(
        verified < expanded,
        "el sha256 se comprueba antes de extraer"
    );
}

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

/// Nombre del lanzador de consola del paquete (#110), armado aparte como `ICO`.
const COM: &str = concat!("dayana", ".com");

/// Las líneas de código: sin las que son solo un comentario (`#`) ni las de un bloque `<# … #>` (la cabecera de
/// install.ps1, que lista nombres y códigos), para que un nombre en un comentario o en un mensaje no haga pasar
/// una aserción.
fn code_lines(text: &str) -> impl Iterator<Item = &str> {
    let mut in_block = false;
    text.lines().filter(move |l| {
        // El archivo empieza con BOM: no es un espacio para `trim_start`.
        let t = l.trim_start_matches('\u{feff}').trim_start();
        if in_block {
            in_block = !t.contains("#>");
            return false;
        }
        if t.starts_with("<#") {
            in_block = !t.contains("#>");
            return false;
        }
        !t.starts_with('#')
    })
}

/// Cuerpo de `function <name>` hasta la siguiente función de primer nivel (o el final del archivo),
/// sin sus líneas de comentario.
fn function_body(src: &str, name: &str) -> String {
    let head = format!("\nfunction {name} {{");
    let start = src
        .find(&head)
        .unwrap_or_else(|| panic!("falta `function {name} {{` en install.ps1"));
    let rest = &src[start + 1..];
    let end = rest.find("\nfunction ").unwrap_or(rest.len());
    code_lines(&rest[..end]).collect::<Vec<_>>().join("\n")
}

/// Exige UNA línea de código de `function <name>` con todos los `tokens` a la vez: así una palabra suelta
/// en otra línea (o en un mensaje) no da por buena una aserción.
fn assert_line(name: &str, tokens: &[&str]) {
    let body = function_body(INSTALL_PS1, name);
    assert!(
        body.lines().any(|l| tokens.iter().all(|t| l.contains(t))),
        "`{name}` de install.ps1 debe tener UNA línea de código con todo esto: {tokens:?}"
    );
}

#[test]
fn the_aumid_is_defined_exactly_once() {
    let def = format!("$Aumid = '{AUMID}'");
    let n = code_lines(INSTALL_PS1)
        .filter(|l| l.trim_start().starts_with(&def))
        .count();
    assert_eq!(
        n, 1,
        "install.ps1 debe definir exactamente una vez `{def}` (una sola fuente del AUMID); hoy aparece {n} veces"
    );
}

/// Producción de `tray.rs`, sin su módulo de pruebas (que repetiría el literal buscado).
fn tray_production() -> &'static str {
    let tray = include_str!("../../src/tray.rs");
    &tray[..tray.find(concat!("#[cfg", "(test)]")).unwrap_or(tray.len())]
}

/// `dayana::tray` solo existe en Windows, así que la constante se lee como texto y también se prueba en Linux.
#[test]
fn aumid_matches_the_tray_constant() {
    let tray = rust_str(tray_production(), concat!("pub const AUMID", ": &str = "));
    assert_eq!(AUMID, tray);
}

#[test]
fn registry_path_uses_the_aumid_variable() {
    let path = concat!("Software\\Classes\\", "AppUserModelId\\", "$Aumid\"");
    assert!(
        code_lines(INSTALL_PS1).any(|l| l.contains(path)),
        "install.ps1 debe tener una línea con `{path}` (la ruta de la clave del AUMID en HKCU)"
    );
}

#[test]
fn install_writes_display_name_and_icon_uri() {
    assert_line("Install-Dayana", &["Set-HkcuValue $AumidKey 'DisplayName'"]);
    // El icono del aviso es el de la copia instalada, no el del paquete.
    assert_line(
        "Install-Dayana",
        &["Set-HkcuValue $AumidKey 'IconUri'", "Get-InstallDir", ICO],
    );
}

#[test]
fn uninstall_deletes_the_aumid_key_with_dotnet() {
    assert_line("Uninstall-Dayana", &["DeleteSubKeyTree", "$AumidKey"]);
}

/// El icono viaja verificado de punta a punta: manifiesto, comprobación del paquete, fase elevada y copia.
/// Al desinstalar no se exige (T3 de D4): `-IcoOptional` / `-ForUninstall` solo lo saltan.
#[test]
fn the_manifest_requires_the_icon() {
    assert_line("Read-Manifest", &["foreach", ICO]);
    assert_line("Read-Manifest", &["$IcoOptional", ICO, "continue"]);
    assert_line(
        "Read-Manifest",
        &["-not $hashes.ContainsKey($name)", "throw"],
    );
}

#[test]
fn the_package_requires_and_verifies_the_icon() {
    assert_line("Get-VerifiedPackage", &["foreach", ICO, "SHA256SUMS"]);
    assert_line(
        "Get-VerifiedPackage",
        &["Read-Manifest", "-IcoOptional:$ForUninstall"],
    );
    assert_line(
        "Get-VerifiedPackage",
        &["-not $ForUninstall", "Assert-FileHash", &format!("'{ICO}'")],
    );
}

#[test]
fn the_icon_hash_travels_to_the_elevated_phase() {
    assert_line(
        "Install-Dayana",
        &[
            "Invoke-Phase2OrReport 'install'",
            &format!("$hashes['{ICO}']"),
        ],
    );
    assert_line(
        "Invoke-Phase2OrReport",
        &["Invoke-ElevatedPhase", "-IcoSha $IcoSha"],
    );
    assert_line(
        "Invoke-ElevatedPhase",
        &["-IcoShaB64", "ConvertTo-Base64 $IcoSha"],
    );
    // Al desinstalar no hay nada que verificar: los cuatro hashes van a ceros.
    let zeros = concat!("('0' * ", "64)");
    let uninstall = function_body(INSTALL_PS1, "Uninstall-Dayana");
    assert!(
        uninstall
            .lines()
            .any(|l| l.contains("Invoke-Phase2OrReport 'uninstall'")
                && l.matches(zeros).count() == 4),
        "Uninstall-Dayana debe pasar cuatro hashes a ceros a la fase elevada"
    );
}

#[test]
fn phase_2_copies_and_verifies_the_icon() {
    assert_line(
        "Invoke-Phase2",
        &[&format!("Name = '{ICO}'"), "Sha = (& $decode $IcoShaB64)"],
    );
    assert_line("Invoke-Phase2", &["$files[2].Sha", "-cmatch"]);
    // El índice 2 de `$files` es el icono: el tercer elemento de la lista, tras los dos exe.
    let body = function_body(INSTALL_PS1, "Invoke-Phase2");
    let list = body
        .lines()
        .find(|l| l.trim_start().starts_with("$files = @(@{"))
        .expect("Invoke-Phase2 debe armar `$files = @(@{ Name = …`");
    let names: Vec<_> = list
        .split("Name = '")
        .skip(1)
        .map(|n| n.split('\'').next().unwrap_or_default())
        .collect();
    assert_eq!(
        names,
        ["dayana.exe", "dayana-win-ui.exe", ICO, COM],
        "`$files[2]` es el icono y `$files[3]` el lanzador: el orden de `$files` debe ser exe, ventana, icono, lanzador"
    );
    // La suma se calcula sobre la copia ya protegida de cada archivo de `$files` (el icono incluido).
    assert_line("Invoke-Phase2", &["-ine $f.Sha", "return 14"]);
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
    let sums_line = code_lines(BUILD_SH)
        .find(|l| l.contains(">SHA256SUMS"))
        .expect("build-windows.sh debe generar SHA256SUMS con `>SHA256SUMS`");
    assert!(
        sums_line.contains(ICO),
        "la línea que genera SHA256SUMS debe incluir `{ICO}`: `{sums_line}`"
    );
}

/// Cada línea que borra con `rm -f` (el paquete previo y el `trap` de limpieza) nombra el icono, y la que
/// borra el paquete previo, los cinco archivos: ni uno más (nunca la carpeta) ni uno menos.
#[test]
fn build_removes_the_icon_with_rm_f() {
    let all_rm: Vec<_> = code_lines(BUILD_SH)
        .filter(|l| l.contains("rm -f"))
        .collect();
    // Las líneas que borran el zip de la release (I-T4) van aparte: nombran el zip y su sha256, y ninguna carpeta.
    let (zip_rm, rm): (Vec<_>, Vec<_>) = all_rm.into_iter().partition(|l| l.contains("$zip"));
    assert!(
        zip_rm.len() >= 2,
        "el paquete previo y el `trap` borran el zip de la release: {zip_rm:?}"
    );
    for l in &zip_rm {
        assert!(
            l.contains("$zip.sha256") && !l.contains("$dist"),
            "la línea `rm -f` del zip debe nombrar `$zip` y `$zip.sha256` y ninguna carpeta: `{l}`"
        );
    }
    for l in &rm {
        assert!(
            l.contains(ICO),
            "la línea `rm -f` debe incluir `{ICO}`: `{l}`"
        );
    }
    let files = [
        "dayana.exe",
        "dayana-win-ui.exe",
        ICO,
        "install.ps1",
        "SHA256SUMS",
    ];
    assert!(
        rm.iter()
            .any(|l| l.trim_start().starts_with("rm -f") && files.iter().all(|f| l.contains(f))),
        "la línea que borra el paquete previo debe nombrar {files:?}: {rm:?}"
    );
    // Y la limpieza del `trap` (un `for … do rm -f`) nombra los mismos cinco.
    assert!(
        rm.iter()
            .any(|l| l.trim_start().starts_with("for ") && files.iter().all(|f| l.contains(f))),
        "la limpieza del `trap` debe borrar {files:?}: {rm:?}"
    );
}

#[test]
fn build_checks_the_icon_against_its_sha256() {
    let source = format!("data/icons/{ICO}");
    assert!(
        code_lines(BUILD_SH).any(|l| l.contains("sha256sum") && l.contains(&source)),
        "build-windows.sh debe calcular con `sha256sum` la suma de `{source}` (en una línea de código)"
    );
    let sha_file = format!("{ICO}.sha256");
    assert!(
        code_lines(BUILD_SH).any(|l| l.contains("awk") && l.contains(&sha_file)),
        "build-windows.sh debe leer la línea `ico` de `data/icons/{sha_file}`"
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

/// El atributo que pasa un exe al subsistema GUI, armado con `concat!` para no casar con su propio literal.
const GUI_ATTR: &str = concat!("#![cfg_attr(windows, windows_subsystem", " = \"windows\")]");

/// `true` si `src` tiene el atributo como una línea EXACTA (sin sangría ni `//` delante): `contains` también
/// daría por bueno el atributo comentado o dentro de un texto (#110).
fn declares_gui_subsystem(src: &str) -> bool {
    src.lines().any(|l| l == GUI_ATTR)
}

/// Los dos binarios con interfaz gráfica tienen que declarar el subsistema `windows`: sin él, al
/// arrancarlos se abre una consola.
#[test]
fn gui_binaries_declare_the_windows_subsystem() {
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
            declares_gui_subsystem(src),
            "{name} debe declarar `{GUI_ATTR}` en una línea propia (si no, al arrancar se abre una consola)"
        );
    }
}

/// La prueba anterior muerde: el atributo comentado, sangrado o dentro de un texto no cuenta.
#[test]
fn the_subsystem_check_rejects_a_disabled_attribute() {
    assert!(declares_gui_subsystem(&format!(
        "//! doc\n{GUI_ATTR}\nfn main() {{}}\n"
    )));
    for bad in [
        format!("// {GUI_ATTR}\n"),
        format!("    {GUI_ATTR}\n"),
        format!("const A: &str = \"{GUI_ATTR}\";\n"),
        String::from("#![cfg_attr(windows, windows_subsystem = \"console\")]\n"),
        String::new(),
    ] {
        assert!(!declares_gui_subsystem(&bad), "no debió aceptar {bad:?}");
    }
}

/// El lanzador es de CONSOLA: si pasara al subsistema GUI, PowerShell dejaría de esperarlo (#110). Se lee
/// en tiempo de ejecución para que, sin el archivo, falle la prueba y no la compilación.
#[test]
fn the_launcher_is_a_console_program() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/bin/dayana-com.rs");
    let src =
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("falta el lanzador {path}: {e}"));
    let marker = concat!("windows_", "subsystem");
    assert!(
        !src.lines()
            .any(|l| !l.trim_start().starts_with("//") && l.contains(marker)),
        "dayana-com.rs no debe declarar un subsistema: tiene que ser de consola"
    );
}

// --- #110 (W1-T8): el lanzador `dayana.com` viaja en el paquete, verificado como el resto ---

#[test]
fn the_manifest_requires_the_launcher() {
    assert_line("Read-Manifest", &["foreach", &format!("'{COM}'")]);
}

#[test]
fn the_package_requires_and_verifies_the_launcher() {
    assert_line(
        "Get-VerifiedPackage",
        &["foreach", &format!("'{COM}'"), "SHA256SUMS"],
    );
    assert_line(
        "Get-VerifiedPackage",
        &[
            "Assert-FileHash",
            &format!("'{COM}'"),
            &format!("$hashes['{COM}']"),
        ],
    );
}

#[test]
fn unblock_covers_the_launcher() {
    assert_line("Unblock-Package", &["foreach", &format!("'{COM}'")]);
}

/// La suma del lanzador viaja a la fase elevada y allí se compara contra la copia protegida.
#[test]
fn the_launcher_hash_travels_to_the_elevated_phase() {
    assert_line(
        "Install-Dayana",
        &[
            "Invoke-Phase2OrReport 'install'",
            &format!("$hashes['{COM}']"),
        ],
    );
    assert_line(
        "Invoke-Phase2OrReport",
        &["Invoke-ElevatedPhase", "-ComSha $ComSha"],
    );
    assert_line(
        "Invoke-ElevatedPhase",
        &["-ComShaB64", "ConvertTo-Base64 $ComSha"],
    );
    assert_line("Invoke-Phase2", &["[string]$ComShaB64"]);
    assert_line(
        "Invoke-Phase2",
        &[&format!("Name = '{COM}'"), "Sha = (& $decode $ComShaB64)"],
    );
    assert_line("Invoke-Phase2", &["$files[3].Sha", "-cmatch"]);
}

/// build-windows.sh compila `dayana-com` (junto a `-p dayana`), lo quita de símbolos como `dayana.com` y lo
/// mete en las sumas, en el borrado del paquete previo y en la limpieza del `trap`.
#[test]
fn the_build_ships_the_launcher() {
    let bin = concat!("dayana-com", ".exe");
    assert!(
        code_lines(BUILD_SH).any(|l| l.contains("strip") && l.contains(bin) && l.contains(COM)),
        "build-windows.sh debe quitar los símbolos de `{bin}` y dejarlo como `{COM}` en el paquete"
    );
    assert!(
        code_lines(BUILD_SH).any(|l| l.trim_start().starts_with("exes=(") && l.contains(COM)),
        "la lista `exes=(…)` (comprobación de DLL de MinGW y sumas) debe incluir `{COM}`"
    );
    let sums = code_lines(BUILD_SH)
        .find(|l| l.contains(">SHA256SUMS"))
        .expect("`>SHA256SUMS`");
    assert!(
        sums.contains(COM) || sums.contains("${exes[@]}"),
        "SHA256SUMS debe incluir `{COM}` (a mano o por `${{exes[@]}}`): `{sums}`"
    );
    // Solo los borrados de archivos del paquete (`$dist`); los del zip de la release no llevan el lanzador.
    for l in code_lines(BUILD_SH).filter(|l| l.contains("rm -f") && l.contains("$dist")) {
        assert!(
            l.contains(COM),
            "la línea `rm -f` debe incluir `{COM}`: `{l}`"
        );
    }
}

// --- #110 (W1-T8): el stderr de dayana.exe con el código 4 y su separador ---

/// Con el código 4 (entrada no válida) el instalador también muestra el stderr de dayana.exe: sin él, quien
/// instala solo ve «no es válida» sin saber qué. El stderr de `--set-key` nunca lleva la clave (`SetupError`).
#[test]
fn code_4_shows_the_stderr_too() {
    let body = function_body(INSTALL_PS1, "Save-InstallAnswers");
    for needle in ["no aceptó la clave de", "no aceptó las respuestas"] {
        let line = body
            .lines()
            .find(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("falta el mensaje del código 4 `{needle}`"));
        assert!(
            line.contains("$script:LastDayanaStderr"),
            "el mensaje de `{needle}` debe añadir el stderr: `{line}`"
        );
    }
}

/// Todo mensaje que añade el stderr lo separa del texto anterior con un punto y un espacio: `(código 2).` +
/// stderr pegados darían «(código 2).error…».
#[test]
fn the_stderr_is_separated_from_the_message() {
    let sep = concat!(". ", "$script:LastDayanaStderr");
    let mut seen = 0;
    for l in code_lines(INSTALL_PS1).filter(|l| l.contains("$script:LastDayanaStderr")) {
        if l.trim_start().starts_with("$script:LastDayanaStderr") {
            continue; // la asignación de Invoke-DayanaStdin
        }
        seen += 1;
        assert!(l.contains(sep), "falta `. ` antes del stderr: `{l}`");
    }
    assert!(
        seen >= 4,
        "se esperaban los 2 mensajes de código ≠ 0 y los 2 de código 4 ({seen})"
    );
}

// --- W-13b-2 (#88): lo que descarga el instalador ---

/// El código que fija el sha256 de Silero (`MODEL_SHA256` es privada en `dayana-voice`).
const VAD_RS: &str = include_str!("../../../dayana-voice/src/vad/mod.rs");

/// El texto de install.ps1 entre `start` y la primera línea que sea solo `end`.
fn block(start: &str, end: &str) -> &'static str {
    let from = INSTALL_PS1
        .find(start)
        .unwrap_or_else(|| panic!("falta en install.ps1 el bloque que empieza por `{start}`"));
    let rest = &INSTALL_PS1[from..];
    let len = rest.find(&format!("\n{end}\n")).unwrap_or_else(|| {
        panic!("el bloque `{start}` de install.ps1 no tiene una línea `{end}` que lo cierre")
    });
    &rest[..len]
}

/// Lo que va entre la primera `'` después de `key` y la siguiente.
fn quoted<'a>(text: &'a str, key: &str) -> &'a str {
    let rest = &text[text.find(key).unwrap_or_else(|| panic!("falta `{key}`")) + key.len()..];
    rest.split('\'')
        .nth(1)
        .unwrap_or_else(|| panic!("`{key}` no va seguido de un valor entre comillas simples"))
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
        let entry = &table[table
            .find(&format!("Zip = '{name}'"))
            .unwrap_or_else(|| panic!("`Get-Zips` no tiene `Zip = '{name}'`"))..];
        assert_eq!(quoted(entry, "Sha = "), sha, "{name}");
        let source = &sources[sources
            .find(&format!("'{name}' = @{{"))
            .unwrap_or_else(|| panic!("`$ZipSources` no tiene `'{name}' = @{{`"))..];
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
    rest.split('"')
        .nth(1)
        .unwrap_or_else(|| panic!("`{decl}` no va seguido de un valor entre comillas"))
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
        let entry = &table[table
            .find(&format!("Zip = '{zip}'"))
            .unwrap_or_else(|| panic!("`Get-Zips` no tiene `Zip = '{zip}'`"))..];
        assert_eq!(quoted(entry, "Dir = "), dir, "Dir de {zip}");
        let source = &sources[sources
            .find(&format!("'{zip}' = @{{"))
            .unwrap_or_else(|| panic!("`$ZipSources` no tiene `'{zip}' = @{{`"))..];
        let source = &source[..source
            .find("\n    ) }")
            .unwrap_or_else(|| panic!("el bloque de `{zip}` en `$ZipSources` no tiene cierre"))];
        assert_eq!(quoted(source, "Need = "), need, "Need de {zip}");
        let mut found: Vec<_> = zip_files(source).into_iter().map(|(n, _)| n).collect();
        found.sort_unstable();
        names.sort_unstable();
        assert_eq!(found, names, "archivos de {zip}");
    }
}

/// Nombre de la carpeta de modelos que resuelve el demonio en Windows (cuelga de LocalAppData).
fn models_dir_name() -> String {
    let home = std::path::Path::new("/H");
    let roaming = std::path::Path::new("/R");
    let local = std::path::Path::new("/L");
    let paths = dayana_common::paths::Paths::resolve_windows(home, roaming, local);
    paths
        .models_dir
        .strip_prefix(local)
        .ok()
        .and_then(|p| p.to_str())
        .expect("models_dir cuelga de LocalAppData")
        .to_owned()
}

/// Las líneas de código de `function <name>`, ya recortadas.
fn trimmed_lines(name: &str) -> Vec<String> {
    function_body(INSTALL_PS1, name)
        .lines()
        .map(|l| l.trim().to_owned())
        .collect()
}

/// La carpeta de modelos del instalador es la que resuelve el demonio en Windows, y sale de `Get-DataRoots`
/// (#136: antes nada miraba que `$roots.Local` fuera LocalAppData).
#[test]
fn the_models_dir_is_the_one_the_daemon_resolves() {
    let name = models_dir_name();
    let line = format!("$modelsDir = Join-Path $roots.Local '{name}'");
    let install = trimmed_lines("Install-Dayana");
    // Una sola asignación: si se reasignara más abajo, la prueba daría por buena la primera.
    assert_eq!(
        install
            .iter()
            .filter(|l| l.starts_with("$modelsDir ="))
            .count(),
        1,
        "Install-Dayana asigna `$modelsDir` una sola vez"
    );
    assert!(
        install.contains(&line),
        "Install-Dayana debe tener la línea `{line}`"
    );
    assert!(
        install.iter().any(|l| l == "$roots = Get-DataRoots"),
        "`$roots` debe salir de Get-DataRoots"
    );
}

/// `Get-DataRoots` entrega Roaming = ApplicationData y Local = LocalApplicationData, y falla si Windows no los da.
#[test]
fn data_roots_are_appdata_and_local_appdata() {
    let lines = trimmed_lines("Get-DataRoots");
    for expected in [
        "$roaming = [Environment]::GetFolderPath('ApplicationData')",
        "$local = [Environment]::GetFolderPath('LocalApplicationData')",
        "return [pscustomobject]@{ Roaming = $roaming; Local = $local }",
    ] {
        assert!(
            lines.iter().any(|l| l == expected),
            "Get-DataRoots debe tener `{expected}`"
        );
    }
    let guard = lines
        .iter()
        .position(|l| {
            l.starts_with("if (")
                && l.contains(" -or ") // con `-and` solo fallaría si faltaran las dos
                && !l.contains(" -and ")
                && l.contains("IsNullOrWhiteSpace($roaming)")
                && l.contains("IsNullOrWhiteSpace($local)")
        })
        .expect(
            "Get-DataRoots debe comprobar las dos carpetas con IsNullOrWhiteSpace unidas por `-or`",
        );
    assert!(
        lines[guard + 1].starts_with("throw "),
        "la comprobación de Get-DataRoots debe terminar en `throw`"
    );
    assert!(
        trimmed_lines("Uninstall-Dayana")
            .iter()
            .any(|l| l == "$roots = Get-DataRoots"),
        "la desinstalación también parte de Get-DataRoots"
    );
}

/// `function_body` solo quita las líneas que empiezan por `#`: un bloque `<# … #>` dejaría pasar una aserción
/// sobre código comentado. Solo se admite el de la cabecera (línea 1).
#[test]
fn only_the_header_uses_a_block_comment() {
    let opens: Vec<_> = INSTALL_PS1
        .lines()
        .enumerate()
        .filter(|(_, l)| l.contains("<#"))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(opens, [0], "`<#` solo en la cabecera de install.ps1");
}

/// La desinstalación repite el literal de la carpeta de modelos; tiene que ser el que usa el demonio.
#[test]
fn uninstall_names_the_models_dir_the_daemon_uses() {
    let name = models_dir_name();
    let lines = trimmed_lines("Uninstall-Dayana");
    let dirs = lines
        .iter()
        .find(|l| l.starts_with("$dataDirs = "))
        .expect("Uninstall-Dayana debe tener `$dataDirs = …`");
    assert!(
        dirs.contains(&format!("(Join-Path $roots.Local '{name}')")),
        "`$dataDirs` debe borrar `{name}` de LocalAppData"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains("Read-YesNo") && l.contains(&format!("{name}\\wake"))),
        "la pregunta de borrar datos debe nombrar `{name}\\wake`"
    );
}

/// La copia protegida de cada zip se compara con su sha256 antes de extraer nada. Las líneas se
/// comparan desde su inicio, así que una comentada no cuenta.
#[test]
fn phase_2_verifies_each_zip_before_expanding_it() {
    let body = function_body(INSTALL_PS1, "Invoke-Phase2");
    let lines: Vec<_> = body.lines().map(str::trim).collect();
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

// --- #135 (W1-T7): Visual C++ Redistributable 2015-2022 (x64) ---

/// El código de una función sin sus líneas de comentario: una prueba de texto no puede pasar por un comentario.
fn code_of(name: &str) -> String {
    function_body(INSTALL_PS1, name)
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Posición de `needle` en `text`, con un mensaje claro si falta.
fn at(text: &str, needle: &str) -> usize {
    text.find(needle)
        .unwrap_or_else(|| panic!("falta `{needle}`"))
}

#[test]
fn vc_detection_reads_the_registry_and_the_five_dlls() {
    let body = code_of("Get-VcRedistVersion");
    assert!(body.contains(r"SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\X64"));
    for needle in [
        "'Installed'",
        "'Major'",
        "SystemDirectory",
        "Test-PathPresent",
    ] {
        assert!(body.contains(needle), "la detección debe usar {needle}");
    }
    assert!(body.contains("$VcRedistDlls"));
    let list = INSTALL_PS1
        .lines()
        .find(|l| l.starts_with("$VcRedistDlls = "))
        .expect("falta $VcRedistDlls");
    for dll in [
        "MSVCP140.dll",
        "MSVCP140_1.dll",
        "VCRUNTIME140.dll",
        "VCRUNTIME140_1.dll",
        "VCOMP140.dll",
    ] {
        assert!(list.contains(dll), "la detección debe exigir {dll}");
    }
}

#[test]
fn vc_download_is_https_from_microsoft_with_tls12() {
    let url = concat!(
        "$VcRedistUrl = '",
        "https://aka.ms/vs/17/release/vc_redist.x64.exe'"
    );
    assert_eq!(INSTALL_PS1.matches(url).count(), 1);
    let pattern = INSTALL_PS1
        .lines()
        .find(|l| l.starts_with("$MicrosoftHostPattern = "))
        .expect("falta $MicrosoftHostPattern");
    for host in [
        r"aka\.ms",
        r"download\.microsoft\.com",
        r"visualstudio\.microsoft\.com",
    ] {
        assert!(pattern.contains(host), "{host} debe estar permitido");
    }
    let receive = code_of("Receive-File");
    assert!(receive.contains("Tls12"));
    assert!(receive.contains("$HostPattern") && receive.contains("ResponseUri.Host"));
    let install = code_of("Install-VcRedist");
    assert!(
        install.contains("Receive-File $VcRedistUrl $file")
            && install.contains("-HostPattern $MicrosoftHostPattern")
    );
}

#[test]
fn vc_signature_must_be_valid_and_microsoft() {
    let sig = code_of("Assert-MicrosoftSigned");
    for needle in [
        "Get-AuthenticodeSignature -LiteralPath",
        "'Valid'",
        "O=Microsoft Corporation",
        "throw",
    ] {
        assert!(
            sig.contains(needle),
            "la comprobación de firma necesita {needle}"
        );
    }
}

#[test]
fn vc_install_order_whatif_signature_then_run() {
    let install = code_of("Install-VcRedist");
    let detect = at(&install, "Get-VcRedistVersion");
    let whatif = at(&install, "$WhatIfPreference");
    let ask = at(&install, "Read-YesNo");
    let download = at(&install, "Receive-File");
    let signed = at(&install, "Assert-MicrosoftSigned");
    let run = at(&install, "Start-Process");
    assert!(detect < whatif && whatif < ask && ask < download && download < signed && signed < run);
    // El registro de «WhatIf» no descarga ni instala: sale antes de la pregunta.
    assert!(install[whatif..ask].contains("return"));
}

#[test]
fn vc_install_uses_quiet_flags_and_handles_exit_codes() {
    let install = code_of("Install-VcRedist");
    assert!(install.contains("'/install', '/quiet', '/norestart'"));
    for needle in ["-Verb RunAs", "-Wait", "-PassThru", "3010", "1638"] {
        assert!(install.contains(needle), "falta {needle}");
    }
}

#[test]
fn vc_download_is_always_deleted() {
    let install = code_of("Install-VcRedist");
    let finally = at(&install, "finally");
    assert!(install[finally..].contains("Delete($file)"));
    assert!(!install.contains("Invoke-Expression") && !code_of("Receive-File").contains("iex "));
}

#[test]
fn vc_step_runs_in_install_before_the_downloads() {
    let install = code_of("Install-Dayana");
    let aces = at(&install, "$folderAces = ");
    let vc = at(&install, "Install-VcRedist $stage $folderAces");
    let downloads = at(&install, "Save-Downloads $stage");
    assert!(aces < vc && vc < downloads);
}

/// El exe se abre sin compartir escritura ni borrado antes de comprobar la firma, y no se suelta hasta el `finally`:
/// así nadie puede cambiar lo verificado antes de que el UAC lo eleve.
#[test]
fn vc_exe_is_locked_from_signature_check_until_it_has_run() {
    let install = code_of("Install-VcRedist");
    let open = at(
        &install,
        "$lock = [System.IO.File]::Open($file, 'Open', 'Read', 'Read')",
    );
    let download = at(&install, "Receive-File");
    let signed = at(&install, "Assert-MicrosoftSigned");
    let run = at(&install, "Start-Process");
    let finally = at(&install, "finally");
    assert!(download < open && open < signed && signed < run && run < finally);
    let cleanup = &install[finally..];
    let release = at(cleanup, "$lock.Dispose()");
    assert!(release < at(cleanup, "Delete($file)"));
}

// --- #93 MEDIO 6: lo que `install.ps1` y el código de Rust tienen que acordar ---

/// Los elementos de la lista `decl@('a', 'b', …)` de una línea de código de install.ps1, sin sus comillas.
fn ps_quoted_list(decl: &str) -> Vec<&'static str> {
    let line = code_lines(INSTALL_PS1)
        .find(|l| l.starts_with(decl))
        .unwrap_or_else(|| panic!("falta la línea `{decl}…` en install.ps1"));
    let items = line[decl.len()..]
        .strip_prefix("@(")
        .and_then(|l| l.strip_suffix(')'))
        .unwrap_or_else(|| panic!("`{decl}` debe ir seguido de `@(…)`: {line}"));
    items
        .split(',')
        .map(|i| {
            i.trim()
                .strip_prefix('\'')
                .and_then(|i| i.strip_suffix('\''))
                .unwrap_or_else(|| panic!("elemento sin comillas simples en `{line}`"))
        })
        .collect()
}

/// `$ok` de `ConvertTo-KeyBytes` son códigos de carácter (rangos `-ge/-le` y listas `-in`): los mismos que
/// admite `secrets::is_valid_key`. Se compara carácter a carácter, no el texto de los dos.
#[test]
fn the_key_characters_are_the_ones_the_daemon_accepts() {
    let body = function_body(INSTALL_PS1, "ConvertTo-KeyBytes");
    let line = body
        .lines()
        .find_map(|l| l.trim_start().strip_prefix("$ok = "))
        .expect("ConvertTo-KeyBytes debe calcular `$ok = …`");
    let mut allowed: Vec<u32> = Vec::new();
    for term in line.split(" -or ") {
        let nums: Vec<u32> = term
            .split(|c: char| !c.is_ascii_digit())
            .filter(|t| !t.is_empty())
            .map(|t| t.parse().expect("número"))
            .collect();
        if term.contains("-in") {
            allowed.extend(nums);
        } else {
            assert_eq!(nums.len(), 2, "rango `-ge … -le …` esperado: `{term}`");
            allowed.extend(nums[0]..=nums[1]);
        }
    }
    assert!(
        allowed.len() > 60,
        "no se leyeron los caracteres de la clave: {allowed:?}"
    );
    for code in 0..=0x24F_u32 {
        let c = char::from_u32(code).expect("carácter");
        assert_eq!(
            allowed.contains(&code),
            dayana_common::secrets::is_valid_key(&c.to_string()),
            "install.ps1 y secrets::is_valid_key no coinciden con U+{code:04X}"
        );
    }
}

#[test]
fn the_provider_names_are_the_daemons() {
    let rust: Vec<_> = dayana_common::config::ProviderKind::ALL
        .into_iter()
        .map(|k| k.name())
        .collect();
    assert_eq!(ps_quoted_list("$ProviderKinds = "), rust);
    // Los recomendados tienen que ser proveedores que existen.
    for kind in ps_quoted_list("$DefaultProviders = ") {
        assert!(rust.contains(&kind), "`{kind}` no es un proveedor");
    }
}

/// Los tramos de una expresión `Join-Path` (anidada o con una sola ruta): la raíz y cada componente, sin
/// comillas. Así `(Join-Path (Join-Path $R 'a') 'b')` y `(Join-Path $R 'a\b')` dan lo mismo.
/// shortcut: los tramos no pueden llevar espacios, mejorar si el instalador usa uno.
fn ps_path_parts(expr: &str) -> Vec<String> {
    expr.replace(['(', ')'], " ")
        .split_whitespace()
        .filter(|t| *t != "Join-Path")
        .flat_map(
            |t| match t.strip_prefix('\'').and_then(|q| q.strip_suffix('\'')) {
                Some(q) => q.split(['\\', '/']).map(str::to_owned).collect(),
                None => vec![t.to_owned()],
            },
        )
        .collect()
}

#[test]
fn the_installer_looks_for_the_files_where_the_daemon_writes_them() {
    let (home, roaming, local) = (
        std::path::Path::new("/H"),
        std::path::Path::new("/R"),
        std::path::Path::new("/L"),
    );
    let paths = dayana_common::paths::Paths::resolve_windows(home, roaming, local);
    let body = function_body(INSTALL_PS1, "Get-InstallAnswers");
    // `var` se asigna con `Test-PathPresent <ruta>`; la ruta es la raíz de datos más lo que cuelga de ella.
    let check = |var: &str, root_name: &str, file: &std::path::Path, root: &std::path::Path| {
        let prefix = format!("{var} = Test-PathPresent ");
        let expr = body
            .lines()
            .find_map(|l| l.trim().strip_prefix(prefix.as_str()))
            .unwrap_or_else(|| panic!("Get-InstallAnswers debe tener `{prefix}<ruta>`"));
        let mut want = vec![format!("$Roots.{root_name}")];
        want.extend(
            file.strip_prefix(root)
                .expect("cuelga de su raíz")
                .components()
                .map(|c| {
                    c.as_os_str()
                        .to_str()
                        .expect("el nombre de la ruta de Paths no es UTF-8")
                        .to_owned()
                }),
        );
        assert_eq!(
            ps_path_parts(expr),
            want,
            "`{var}` no mira donde escribe el demonio"
        );
    };
    check("$configured", "Roaming", &paths.config_file, roaming);
    check("$hasKeys", "Local", &paths.secrets_file, local);
}

/// El texto que arma `Get-InstallAnswers` (las plantillas están en install.ps1, aquí se rellenan) lo
/// acepta `--init-config` y deja lo que se eligió. Si una clave cambia de nombre en un lado, falla.
#[test]
fn the_init_config_text_is_what_the_daemon_parses() {
    use dayana_common::config::{Config, ProviderKind, SttChoice};
    let templates = [
        ("provider=$kind $model", "provider="),
        ("vertex_project=$project", "vertex_project="),
        ("vertex_location=$location", "vertex_location="),
        ("stt=$stt", "stt="),
        ("ram_total_mb=$($Detected.RamTotalMb)", "ram_total_mb="),
    ];
    let body = function_body(INSTALL_PS1, "Get-InstallAnswers");
    for (template, key) in templates {
        assert!(
            body.contains(&format!("\"{template}\"")),
            "Get-InstallAnswers debe armar la línea \"{template}\""
        );
        assert!(
            template.starts_with(key),
            "la plantilla `{template}` debe empezar por la clave `{key}` que lee el demonio"
        );
    }
    let model = "deepseek-ai/deepseek-v4.1-flash-maas";
    let fill = |t: &str, kind: &str| {
        t.replace("$kind", kind)
            .replace("$model", model)
            .replace("$project", "mi-proyecto.x:1")
            .replace("$location", "us-central1")
            .replace("$stt", "local")
            .replace("$($Detected.RamTotalMb)", "16000")
    };
    let text: String = [
        fill(templates[0].0, "vertex"),
        fill(templates[0].0, "nvidia"),
        fill(templates[0].0, "ai_studio"),
        fill(templates[1].0, ""),
        fill(templates[2].0, ""),
        fill(templates[3].0, ""),
        fill(templates[4].0, ""),
    ]
    .join("\n");
    assert!(
        !text.contains('$'),
        "quedó una variable sin rellenar: {text}"
    );
    for (_, key) in templates {
        assert!(
            text.lines().any(|l| l.starts_with(key)),
            "el texto armado no tiene ninguna línea `{key}…`: {text}"
        );
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let paths = dayana_common::paths::Paths::resolve(dir.path(), None, None);
    std::fs::create_dir_all(&paths.config_dir).expect("config_dir");
    dayana::setup::init_config(&paths, text.as_bytes(), false)
        .expect("--init-config acepta el texto");
    let written = std::fs::read_to_string(&paths.config_file).expect("config.toml");
    let parsed = Config::parse(&written).expect("config válida");
    let kinds: Vec<_> = parsed.providers().iter().map(|p| p.kind).collect();
    assert_eq!(
        kinds,
        [
            ProviderKind::Vertex,
            ProviderKind::Nvidia,
            ProviderKind::AiStudio
        ]
    );
    assert_eq!(parsed.providers()[0].model, model);
    assert_eq!(
        parsed.providers()[0].project.as_deref(),
        Some("mi-proyecto.x:1")
    );
    assert_eq!(
        parsed.providers()[0].location.as_deref(),
        Some("us-central1")
    );
    assert_eq!(parsed.voice().stt, SttChoice::Local);
    assert_eq!(parsed.ram().total_mb, Some(16000));
}

/// Las reglas que el instalador comprueba antes de preguntar de nuevo son las del demonio: el modelo
/// (`is_model`, con parse_init) y el proyecto y la región de Vertex (`check_vertex_chars`).
#[test]
fn the_answer_rules_are_the_daemons() {
    use dayana_common::config::{VERTEX_LOCATION_SIGNS, VERTEX_PROJECT_SIGNS};
    let model_class = "[A-Za-z0-9._:/@-]{1,200}";
    assert_line(
        "Get-InstallAnswers",
        &["$model = Read-Answer", &format!("'^{model_class}\\z'")],
    );
    assert_line(
        "Get-InstallAnswers",
        &[
            "$project = Read-Answer",
            &format!("'^[a-z0-9][a-z0-9{VERTEX_PROJECT_SIGNS}]{{0,99}}\\z'"),
        ],
    );
    assert_line(
        "Get-InstallAnswers",
        &[
            "$location = Read-Answer",
            &format!("'^[a-z0-9][a-z0-9{VERTEX_LOCATION_SIGNS}]{{0,99}}\\z'"),
        ],
    );
    // El mismo modelo que acepta el instalador lo acepta `--init-config`, hasta 200 caracteres.
    let init = |model: &str| {
        let text =
            format!("provider=nvidia {model}\nprovider=groq x\nprovider=openai y\nstt=local\n");
        dayana::setup::parse_init(text.as_bytes()).is_ok()
    };
    for c in "._:/@-0aZ".chars() {
        assert!(init(&format!("a{c}b")), "el modelo con `{c}` debe valer");
    }
    assert!(init(&"a".repeat(200)) && !init(&"a".repeat(201)));
    assert!(!init("a b") && !init("a'b") && !init(""));
}

// --- #136 (D4-T4): contratos de las descargas y del comando elevado ---

/// Posición de la primera línea de `lines` que empieza por `prefix`.
fn line_pos(lines: &[String], prefix: &str) -> usize {
    lines
        .iter()
        .position(|l| l.starts_with(prefix))
        .unwrap_or_else(|| panic!("falta una línea que empiece por `{prefix}`"))
}

/// Las funciones que `Invoke-ElevatedPhase` copia al proceso elevado (la lista del `foreach ($name in …)`).
fn elevated_function_names() -> Vec<String> {
    let body = function_body(INSTALL_PS1, "Invoke-ElevatedPhase");
    let names = body
        .lines()
        .find(|l| l.trim_start().starts_with("foreach ($name in ") && l.contains('\''))
        .expect("Invoke-ElevatedPhase debe recorrer una lista de funciones entre comillas");
    let names: Vec<_> = names
        .split('\'')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect();
    assert!(names.iter().any(|n| n == "Invoke-Phase2"), "{names:?}");
    names
}

/// Largo del argumento `-EncodedCommand` que arma `Invoke-ElevatedPhase`: el mismo recorte (sin comentarios ni
/// sangrías, `[System.` → `[`), las mismas funciones y la llamada con argumentos en base64 de `path_bytes`
/// bytes por ruta. Sin PowerShell, así que `ScriptBlock.ToString()` se aproxima por el texto entre llaves.
fn elevated_command_len(path_bytes: usize) -> usize {
    let b64 = |n: usize| 4 * n.div_ceil(3);
    let names = elevated_function_names();
    let mut text = String::from(
        "$env:PSModulePath = Join-Path $PSHOME 'Modules'\n$ErrorActionPreference = 'Stop'\nSet-StrictMode -Version Latest\n",
    );
    for name in names {
        let head = format!("\nfunction {name} {{\n");
        let from = INSTALL_PS1
            .find(&head)
            .unwrap_or_else(|| panic!("falta `function {name} {{` en install.ps1"))
            + head.len();
        let rest = &INSTALL_PS1[from..];
        let body = &rest[..rest
            .find("\n}")
            .unwrap_or_else(|| panic!("`function {name}` no tiene `}}` en la columna 0"))];
        text.push_str(&format!("function {name} {{\n"));
        for line in code_lines(body) {
            text.push_str(
                line.trim_start()
                    .replace("[System.", "[")
                    .trim_end_matches('\r'),
            );
            text.push('\n');
        }
        text.push_str("}\n");
    }
    // Modo más largo («uninstall»), las cuatro sumas de 64 caracteres y dos rutas, más el texto fijo de la llamada
    // (`$r = @(Invoke-Phase2 -ModeB64 '' …)` y el `exit`, unos 130 caracteres). El relleno es aproximado: la
    // prueba que lo usa deja un 5 % de margen.
    let args = b64(9) + 4 * b64(64) + 2 * b64(path_bytes);
    text.push_str(&"x".repeat(args + 130));
    b64(text.encode_utf16().count() * 2)
}

/// El comando de la fase 2 cabe en la guarda de install.ps1, y esta, en la línea de órdenes de Windows (32 767
/// caracteres menos `powershell.exe` y sus opciones). Medido en el PC: 27 100 y 30 000 pasan; 37 104 falla.
#[test]
fn the_elevated_command_fits_the_command_line() {
    let list = function_body(INSTALL_PS1, "Invoke-ElevatedPhase");
    let guard: usize = list
        .lines()
        .find_map(|l| l.trim().strip_prefix("if ($encoded.Length -gt "))
        .and_then(|l| l.split(')').next())
        .and_then(|n| n.parse().ok())
        .expect("Invoke-ElevatedPhase debe comparar `$encoded.Length -gt <tope>`");
    // 30 000 es lo más largo medido en el PC (pasa; 37 104 falla): subir la guarda exige medirlo de nuevo.
    assert_eq!(
        guard, 30_000,
        "la guarda de Invoke-ElevatedPhase ({guard}) debe ser 30 000, lo máximo medido en el PC"
    );
    // Rutas de 100 bytes (usuario con acentos incluido); más largas las frena la guarda con su mensaje.
    let len = elevated_command_len(100);
    assert!(
        len > 10_000,
        "la construcción no está midiendo las funciones ({len})"
    );
    // La medida es aproximada (sin PowerShell): se exige un 5 % de margen bajo la guarda.
    assert!(
        len + len / 20 <= guard,
        "el comando elevado mide ~{len} caracteres (+5 % de margen) y la guarda lo corta en {guard}: acortar las funciones copiadas a la fase 2"
    );
}

/// Una función nueva llamada desde las que viajan a la fase 2 compilaría y fallaría solo en el PC elevado
/// («no se reconoce el término»): toda función de install.ps1 que nombren sus cuerpos tiene que ir en la lista.
/// shortcut: sensible a mayúsculas, no ve llamadas indirectas (`& $nombre`) y solo reconoce `function` en la
/// columna 0; mejorar si install.ps1 cambia de estilo.
#[test]
fn phase_2_functions_only_call_functions_that_travel() {
    let travel = elevated_function_names();
    let defined: Vec<_> = INSTALL_PS1
        .lines()
        .filter_map(|l| l.strip_prefix("function ")?.split(' ').next())
        .collect();
    assert!(defined.len() > travel.len(), "no se leyeron las funciones");
    for name in &travel {
        let body = function_body(INSTALL_PS1, name);
        for other in defined.iter().filter(|d| !travel.iter().any(|t| t == *d)) {
            assert!(
                !mentions(&body, other),
                "`{name}` viaja a la fase 2 y llama a `{other}`, que no está en la lista de Invoke-ElevatedPhase"
            );
        }
    }
}

/// `token` aparece en `body` como palabra entera (sin letras, cifras ni `-` pegadas a los lados).
fn mentions(body: &str, token: &str) -> bool {
    let is_name_char = |c: char| c.is_ascii_alphanumeric() || c == '-';
    body.match_indices(token).any(|(i, _)| {
        !body[..i].ends_with(is_name_char) && !body[i + token.len()..].starts_with(is_name_char)
    })
}

/// Las funciones copiadas van como texto a otro proceso: no ven las variables del script (ni `$script:` ni
/// `$PSCmdlet`) y con StrictMode fallarían solo en el PC elevado. Las variables de nivel de script se leen del
/// propio install.ps1 (líneas `$Nombre = …` en la columna 0), más `$Roots`, que es un parámetro del script.
#[test]
fn phase_2_functions_do_not_use_script_variables() {
    let script_vars: Vec<_> = code_lines(INSTALL_PS1)
        .filter_map(|l| {
            let rest = l.strip_prefix('$')?;
            let name = rest.split([' ', '=']).next()?;
            let ok = rest[name.len()..].trim_start().starts_with('=')
                && !name.contains(':')
                && name != "ErrorActionPreference"; // el texto elevado lo fija él mismo
            ok.then_some(name)
        })
        .collect();
    assert!(
        script_vars.contains(&"ZipSources") && script_vars.contains(&"RunKey"),
        "no se leyeron las variables del script: {script_vars:?}"
    );
    for name in elevated_function_names() {
        let body = function_body(INSTALL_PS1, &name);
        for forbidden in ["$script:", "$PSCmdlet"] {
            assert!(
                !body.contains(forbidden),
                "`{name}` viaja a la fase 2 y usa `{forbidden}`, que allí no existe"
            );
        }
        for var in script_vars.iter().chain(&["Roots"]) {
            assert!(
                !mentions(&body, &format!("${var}")),
                "`{name}` viaja a la fase 2 y usa la variable del script `${var}`, que allí no existe"
            );
        }
    }
}

/// `code_lines` no se vacía por error (p. ej. un `<#` sin cierre se lo comería todo): sigue viendo el código.
#[test]
fn code_lines_still_see_the_code() {
    for f in ["function Invoke-Phase2", "function Uninstall-Dayana"] {
        assert!(
            code_lines(INSTALL_PS1).any(|l| l.starts_with(f)),
            "`code_lines` no ve `{f}` en install.ps1 (¿un `<#` sin cerrar?)"
        );
    }
}

/// Cada descarga se compara con su sha256 ANTES de recibir su nombre definitivo, y se baja con el que fija la tabla.
#[test]
fn downloads_are_verified_before_they_are_used() {
    let save = trimmed_lines("Save-Download");
    assert!(
        line_pos(&save, "if ((Get-Sha256Hex $part) -ine $Sha) { throw")
            < line_pos(&save, "[System.IO.File]::Move($part, $Path)"),
        "Save-Download comprueba el sha256 del .part antes de moverlo"
    );
    let models = trimmed_lines("Install-Models");
    assert!(
        line_pos(&models, "if (-not (Test-FileSha $new $m.Sha)) { throw")
            < line_pos(&models, "[System.IO.File]::Move($new, $target)"),
        "Install-Models comprueba el sha256 de la copia antes de moverla"
    );
    let all = trimmed_lines("Save-Downloads");
    let call = "Save-Download $d.Url (Join-Path $Stage $d.Name) $d.Size $d.Sha";
    assert!(
        all.contains(&call.to_owned()),
        "Save-Downloads debe bajar con el tamaño y el sha de la tabla: `{call}`"
    );
    assert!(
        all.iter()
            .any(|l| l.starts_with("$needed += @{ Name = $p.Zip;") && l.contains("Sha = $p.Sha;")),
        "Save-Downloads debe pasar el sha de cada zip de `Get-Zips` (`$needed += @{{ Name = $p.Zip; … Sha = $p.Sha; …`)"
    );
}

/// La descarga nunca pasa del tamaño fijado: se corta antes de escribir el bloque que lo rebasa, y un archivo
/// corto también se rechaza.
#[test]
fn the_download_size_is_capped() {
    let recv = trimmed_lines("Receive-File");
    let cap = line_pos(&recv, "if ($total -gt $Size) { throw");
    assert!(
        cap < line_pos(&recv, "$target.Write("),
        "el tope va antes de escribir"
    );
    assert!(
        recv.iter()
            .any(|l| l.starts_with("if (-not $AtMost -and ($total -ne $Size)) { throw")),
        "Receive-File debe rechazar un archivo más corto que el tamaño fijado, salvo con `-AtMost` (`if (-not $AtMost -and ($total -ne $Size)) {{ throw`)"
    );
    assert!(
        trimmed_lines("Save-Download").contains(&"Receive-File $Url $part $Size".to_owned()),
        "Save-Download debe bajar con el tamaño de la tabla: `Receive-File $Url $part $Size`"
    );
}

/// Solo HTTPS: la solicitud usa TLS 1.2, se rechaza una redirección fuera de HTTPS antes de leer el cuerpo y
/// ninguna URL del script es `http://`.
#[test]
fn downloads_only_use_https() {
    let recv = trimmed_lines("Receive-File");
    assert!(
        recv.iter()
            .any(|l| l.contains("SecurityProtocolType]::Tls12")),
        "Receive-File debe fijar TLS 1.2 (`SecurityProtocolType]::Tls12`)"
    );
    assert!(
        line_pos(
            &recv,
            "if ($response.ResponseUri.Scheme -cne 'https') { throw"
        ) < line_pos(&recv, "$source = $response.GetResponseStream()"),
        "se comprueba el esquema antes de leer"
    );
    assert!(
        code_lines(INSTALL_PS1).all(|l| !l.contains("http://")),
        "install.ps1 no debe tener ninguna URL `http://`"
    );
    let urls: Vec<_> = code_lines(INSTALL_PS1)
        .filter(|l| !l.starts_with("$VcRedistUrl")) // el VC++ de Microsoft tiene su prueba `vc_*`
        .filter_map(|l| l.split_once("Url = ").map(|(_, u)| u))
        .filter(|u| u.starts_with(['\'', '"'])) // sin `Url = $z.Url`, que solo reenvía
        .collect();
    assert_eq!(urls.len(), 8, "4 zips y 4 modelos");
    for u in urls {
        assert!(
            u.starts_with("'https://") || u.starts_with("\"$Voices/"),
            "URL sin HTTPS: {u}"
        );
    }
    assert!(
        code_lines(INSTALL_PS1).any(|l| l.starts_with("$Voices = 'https://")),
        "`$Voices` debe empezar por `https://`"
    );
}

fn is_revision(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Cada modelo se baja de una revisión fija (40 hex o etiqueta, nunca `main`) y su URL termina en el nombre que
/// el instalador guarda; la voz es la que configura el demonio.
#[test]
fn model_urls_are_pinned_and_match_their_names() {
    let config = dayana_common::config::VoiceConfig::default();
    let voice = config.piper_voice();
    let mut parts = voice.split('-'); // es_AR-daniela-high
    let (lang, speaker, quality) = (
        parts.next().expect("idioma"),
        parts.next().expect("voz"),
        parts.next().expect("calidad"),
    );
    let family = lang.split('_').next().expect("familia");
    let voices = code_lines(INSTALL_PS1)
        .find_map(|l| l.strip_prefix("$Voices = "))
        .expect("falta $Voices")
        .trim_matches('\'');
    let tail = format!("/{family}/{lang}/{speaker}/{quality}");
    let base = "https://huggingface.co/rhasspy/piper-voices/resolve/";
    let rev = voices
        .strip_prefix(base)
        .and_then(|r| r.strip_suffix(tail.as_str()))
        .unwrap_or_else(|| panic!("`$Voices` debe ser {base}<revisión>{tail}: {voices}"));
    assert!(
        is_revision(rev),
        "la revisión de la voz debe estar fijada (40 hex): {rev}"
    );
    let models = block("\n$Models = @(", ")");
    let urls: Vec<_> = models
        .split("@{ ")
        .skip(1)
        .map(|m| {
            let name = quoted(m, "Name = ");
            let url = m
                .split("Url = ")
                .nth(1)
                .unwrap_or_else(|| panic!("el modelo `{name}` de `$Models` no tiene `Url = `"))
                .split(" }")
                .next()
                .unwrap_or_default();
            (
                name,
                url.trim_matches(['\'', '"']).replace("$Voices", voices),
            )
        })
        .collect();
    assert_eq!(urls.len(), 4);
    for (name, url) in &urls {
        assert!(url.ends_with(&format!("/{name}")), "{name}: {url}");
    }
    let url_of = |name: &str| {
        urls.iter()
            .find(|(n, _)| *n == name)
            .map(|(_, u)| u)
            .unwrap_or_else(|| panic!("`$Models` no tiene el modelo `{name}`"))
    };
    let whisper = url_of(config.whisper_model());
    let rev = whisper
        .strip_prefix("https://huggingface.co/ggerganov/whisper.cpp/resolve/")
        .and_then(|r| r.split('/').next())
        .expect("el modelo de Whisper sale de ggerganov/whisper.cpp");
    assert!(is_revision(rev), "revisión de Whisper sin fijar: {rev}");
    let tag = url_of(dayana_voice::vad::SILERO_MODEL)
        .strip_prefix("https://github.com/snakers4/silero-vad/raw/")
        .and_then(|r| r.split('/').next())
        .expect("Silero sale de snakers4/silero-vad");
    assert!(
        tag.starts_with('v') && tag[1..].split('.').all(|n| n.parse::<u32>().is_ok()),
        "etiqueta de Silero: {tag}"
    );
}

/// Zip-slip: de un zip solo salen entradas que casan con un patrón anclado, cada tramo de su ruta es un nombre
/// simple (sin `/`, `\`, `:` ni punto o espacio en los extremos) y la ruta se arma solo con esos tramos.
#[test]
fn zip_entries_cannot_escape_the_folder() {
    let lines = trimmed_lines("Expand-Zip");
    // El patrón es el de la comprobación DENTRO del `foreach ($part in $parts)` (hasta su `}`), no cualquier otro.
    let from = line_pos(&lines, "foreach ($part in $parts)");
    let block = &lines[from + 1..];
    let block = &block[..block
        .iter()
        .position(|l| l == "}")
        .unwrap_or_else(|| panic!("el foreach de Expand-Zip no tiene `}}` de cierre"))];
    let check = block
        .iter()
        .find(|l| l.starts_with("if ($part -cnotmatch '") && l.contains("{ throw"))
        .expect("el foreach de Expand-Zip debe tener `if ($part -cnotmatch '…') { throw …`");
    let pattern = check
        .split("-cnotmatch '")
        .nth(1)
        .and_then(|r| r.split('\'').next())
        .expect("patrón");
    assert!(
        pattern.starts_with("^[") && pattern.ends_with("\\z"),
        "patrón sin anclar: {pattern}"
    );
    let classes: Vec<_> = pattern
        .split('[')
        .skip(1)
        .filter_map(|c| c.split(']').next())
        .collect();
    assert_eq!(classes.len(), 3, "{pattern}");
    for c in &classes {
        assert!(
            !c.contains(['/', '\\', ':']),
            "la clase [{c}] admite separadores"
        );
    }
    for edge in [classes[0], classes[2]] {
        assert!(
            !edge.contains(['.', ' ']),
            "los extremos no admiten punto ni espacio: [{edge}]"
        );
    }
    assert!(lines.contains(&"$parts = $m.Groups[1].Value.Split('/')".to_owned()));
    assert!(lines.contains(&"$path = Join-Path $To ($parts -join '\\')".to_owned()));
    let validated = line_pos(&lines, "foreach ($part in $parts)");
    assert!(
        validated < line_pos(&lines, "$path = Join-Path"),
        "se valida antes de armar la ruta"
    );
    assert!(
        validated
            < line_pos(
                &lines,
                "[System.IO.Compression.ZipFileExtensions]::ExtractToFile("
            )
    );
    // Solo se usa el nombre completo de la entrada para casar el patrón y para el mensaje.
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.contains("$entry.FullName"))
            .count(),
        2
    );
    // Cada patrón de entrada de Get-Zips está anclado a los dos lados.
    let entries: Vec<_> = function_body(INSTALL_PS1, "Get-Zips")
        .lines()
        .filter_map(|l| {
            l.split_once("Entry = '")
                .map(|(_, r)| r.split('\'').next().expect("Entry").to_owned())
        })
        .collect();
    assert_eq!(entries.len(), 4);
    for e in entries {
        assert!(
            e.starts_with('^') && e.ends_with("\\z"),
            "Entry sin anclar: {e}"
        );
    }
}

// --- #151 (W1-T11): sobrantes de una instalación anterior en whisper y piper ---

/// El instalador viejo extrajo el zip de whisper entero (41 archivos, p. ej. `llama.dll`) y `verify_files`
/// rechaza toda DLL que no esté en `PINNED`. Con solo los archivos fijados presentes, `Test-ThirdParty` decía
/// «instalado» y «Ya está todo» no repone nada. Si la carpeta tiene algo más que lo que sale de `Expand-Zip`,
/// cuenta como no instalada: se vuelve a bajar el zip y la fase 2 cambia la carpeta entera.
#[test]
fn a_third_party_folder_with_surplus_files_counts_as_not_installed() {
    let lines = trimmed_lines("Test-ThirdParty");
    let listing = [
        "GetFileSystemEntries(",
        "EnumerateFileSystemEntries(",
        "GetFiles(",
        "EnumerateFiles(",
        "Get-ChildItem",
    ];
    let at_list = lines
        .iter()
        .position(|l| listing.iter().any(|t| l.contains(t)))
        .unwrap_or_else(|| {
            panic!("`Test-ThirdParty` debe listar el contenido de la carpeta ({listing:?}) para ver los sobrantes")
        });
    // Solo las carpetas propias (whisper, piper): `Dir ''` es la de dayana.exe y todo lo suyo sería «sobrante».
    let guarded = lines[at_list.saturating_sub(3)..=at_list]
        .iter()
        .any(|l| l.contains("$Pkg.Dir") && !l.contains("$dir = Join-Path"));
    assert!(
        guarded,
        "el listado de `Test-ThirdParty` debe ir bajo `if ($Pkg.Dir)`, o la carpeta de dayana.exe daría sobrantes"
    );
    // Se compara con los nombres de `Files` y se admite la carpeta `Need` (`espeak-ng-data` de piper): lo que
    // `Expand-Zip` extrae de piper no puede contar como sobrante o se reinstalaría siempre.
    let after = &lines[at_list..];
    assert!(
        after.iter().any(|l| l.contains("$source.Files")),
        "los sobrantes se deciden contra `$source.Files`"
    );
    assert!(
        after.iter().any(|l| l.contains("$source.Need")),
        "la carpeta `Need` de piper no es un sobrante"
    );
    assert!(
        after.iter().any(|l| l.contains("return $false")),
        "un sobrante hace que `Test-ThirdParty` devuelva `$false`"
    );
}

/// Un sobrante nunca se borra por dentro ni se mezcla con lo nuevo: la fase 2 extrae a una carpeta nueva y la
/// cambia entera por la vieja. Con eso, el arreglo de arriba basta para limpiar whisper y piper.
#[test]
fn phase_2_replaces_a_third_party_folder_as_a_whole() {
    let lines = trimmed_lines("Invoke-Phase2");
    let swap = line_pos(&lines, "if ($p.Dir) {");
    let branch = &lines[swap..];
    let branch = &branch[..branch
        .iter()
        .position(|l| l.starts_with("} else {"))
        .expect("la rama de `$p.Dir` tiene su `else`")];
    assert!(
        branch
            .iter()
            .any(|l| l.contains("Directory]::Move($out, $final)")),
        "la carpeta nueva ocupa el sitio de la vieja"
    );
    assert!(
        branch
            .iter()
            .any(|l| l.contains("Directory]::Move($final, $old)")),
        "la vieja se aparta entera"
    );
    assert!(
        !branch
            .iter()
            .any(|l| l.starts_with("Copy-Item") || l.starts_with("Move-Item")),
        "nada se copia dentro de la carpeta vieja"
    );
}

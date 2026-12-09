#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! I-T4 (#99): contrato de texto de `get.ps1` (instalación de un comando) y del zip de `build-windows.sh`.
//! Sin PowerShell en la VPS solo se comprueba el texto; la ejecución real la hace la orquestadora en el PC.
//! Las cadenas buscadas se arman con `concat!` para que ninguna aserción pase por encontrar su propio literal,
//! y solo se lee el código (sin las líneas de comentario ni el bloque `<# … #>` de la cabecera).
//! Cada «puerta» (`if (…) { Stop-Get … }`) se comprueba entera: que el `if` exista y que ABORTE.

const GET_PS1: &str = include_str!("../../../../get.ps1");
const BUILD_SH: &str = include_str!("../../../../scripts/build-windows.sh");

/// Líneas de código de `get.ps1`: sin comentarios `#` ni el bloque de ayuda.
fn code() -> Vec<&'static str> {
    let mut in_block = false;
    GET_PS1
        .lines()
        .filter(|l| {
            let t = l.trim_start();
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
        .collect()
}

/// Líneas de `build-windows.sh` sin comentarios.
fn build_code() -> Vec<&'static str> {
    BUILD_SH
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect()
}

/// Número (1-based) de la primera línea de código que contiene `needle`.
fn line_of(needle: &str) -> usize {
    code()
        .iter()
        .position(|l| l.contains(needle))
        .unwrap_or_else(|| panic!("get.ps1 no tiene ninguna línea de código con `{needle}`"))
        + 1
}

/// Como `line_of`, pero solo busca después de la línea `after`.
fn line_after(needle: &str, after: usize) -> usize {
    code()
        .iter()
        .enumerate()
        .skip(after)
        .find(|(_, l)| l.contains(needle))
        .unwrap_or_else(|| panic!("get.ps1 no tiene `{needle}` después de la línea {after}"))
        .0
        + 1
}

/// Una puerta: UNA línea `if (…) { Stop-Get … }` con todos los `needles`. Exigir el `Stop-Get` dentro
/// de las llaves hace que cambiarlo por un `Write-Host` (que no aborta) rompa la prueba.
fn gate(needles: &[&str]) -> (usize, &'static str) {
    let n = code()
        .iter()
        .position(|l| needles.iter().all(|t| l.contains(t)))
        .unwrap_or_else(|| panic!("get.ps1 no tiene la puerta con {needles:?}"));
    let l = code()[n].trim();
    assert!(
        l.starts_with("if (") && l.contains(concat!(") { Stop", "-Get ")) && l.ends_with('}'),
        "la puerta debe ser `if (…) {{ Stop-Get … }}` y abortar: {l}"
    );
    (n + 1, l)
}

/// Textos entre comillas simples de una línea.
fn quoted(line: &str) -> Vec<&str> {
    line.split('\'').skip(1).step_by(2).collect()
}

/// Los seis archivos que debe llevar el paquete, en un solo sitio para las dos pruebas.
const FILES: [&str; 6] = [
    "dayana.exe",
    "dayana-win-ui.exe",
    "dayana.com",
    "dayana.ico",
    "install.ps1",
    "SHA256SUMS",
];

#[test]
fn nothing_downloaded_is_ever_evaluated() {
    for bad in [
        concat!("Invoke", "-Expression"),
        concat!("i", "ex "),
        concat!("| ", "iex"),
        concat!("Invoke", "-Command"),
    ] {
        assert!(
            !code()
                .iter()
                .any(|l| l.to_lowercase().contains(&bad.to_lowercase())),
            "get.ps1 no debe usar `{bad}`: no se evalúa nada descargado"
        );
    }
}

#[test]
fn it_never_calls_exit_so_iex_keeps_the_terminal_open() {
    assert!(
        !code()
            .iter()
            .any(|l| l.split(|c: char| !c.is_alphanumeric()).any(|w| w == "exit")),
        "con `irm | iex`, `exit` cierra la terminal del usuario: se usa `throw`"
    );
}

#[test]
fn stop_get_throws() {
    let start = line_of(concat!("function Stop", "-Get {"));
    let body = code()[start..start + 3].join("\n");
    assert!(
        body.contains(concat!("thr", "ow \"")),
        "Stop-Get debe lanzar con throw: {body}"
    );
}

#[test]
fn get_ps1_is_ascii_only() {
    assert!(
        GET_PS1.is_ascii(),
        "get.ps1 va en ASCII: irm en PS 5.1 puede estropear las tildes"
    );
    assert!(!GET_PS1.starts_with('\u{feff}'), "get.ps1 va sin BOM");
}

#[test]
fn only_github_releases_of_the_repo_over_https() {
    let urls: Vec<_> = code()
        .into_iter()
        .flat_map(|l| {
            l.split(['\'', '"', ' '])
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|w| w.starts_with(concat!("http", ":")) || w.starts_with(concat!("https", ":")))
        .collect();
    assert!(!urls.is_empty(), "get.ps1 debe fijar su URL de descarga");
    for u in urls {
        assert!(
            u.starts_with(concat!("https://github.com/", "$Repo/releases/download/")),
            "URL fuera de las releases HTTPS de github.com del repositorio: {u}"
        );
    }
    let repo = concat!("$Repo = '", "AndresDvst/dayana'");
    assert!(
        code().iter().any(|l| l.trim() == repo),
        "`{repo}` debe estar fijado"
    );
    // La puerta: los tres defectos van unidos con `-or` (con `-and` bastaría uno solo para colarse).
    let (n, l) = gate(&[concat!("$uri.", "Scheme -ne 'https'")]);
    assert!(
        l.contains(concat!("-or ($uri.", "Host -ne 'github.com')"))
            && l.contains(concat!("StartsWith(\"/$Repo/releases/", "download/\")"))
            && l.matches(" -or ").count() == 2
            && !l.contains(" -and "),
        "esquema, host y ruta se unen con `-or`: {l}"
    );
    assert!(n < line_of("Invoke-WebRequest"));
}

#[test]
fn an_invalid_pinned_hash_or_version_aborts_before_downloading() {
    let (v, lv) = gate(&[concat!("$Version -", "cnotmatch")]);
    assert!(
        lv.contains(concat!(r"'^[0-9]+\.[0-9]+\.[0-9]+", r"\z'")),
        "la versión exige x.y.z completa, anclada y con [0-9]: {lv}"
    );
    let (h, lh) = gate(&[concat!("$ExpectedSha256 -", "cnotmatch")]);
    assert!(
        lh.contains(concat!("'^[0-9A-Fa-f]{64}", r"\z'")),
        "el hash exige 64 hex, anclado: {lh}"
    );
    let download = line_of("Invoke-WebRequest");
    assert!(v < download && h < download, "se valida antes de descargar");
}

#[test]
fn the_download_has_a_timeout_and_restores_the_progress_preference() {
    let download = line_of("Invoke-WebRequest");
    assert!(
        code()[download - 1].contains("-TimeoutSec 300"),
        "la descarga lleva límite de tiempo"
    );
    let silent = line_of(concat!("$ProgressPreference = '", "SilentlyContinue'"));
    assert!(silent < download);
    let restore = line_after(
        concat!("} finally { $ProgressPreference = ", "$oldProgress }"),
        download,
    );
    assert!(restore > download);
    assert!(
        code()
            .iter()
            .any(|l| l.contains(concat!("$oldProgress = ", "$ProgressPreference"))),
        "se guarda el valor anterior"
    );
}

#[test]
fn the_hash_is_checked_before_the_zip_is_opened_or_extracted() {
    let (check, l) = gate(&[concat!("(Get-Sha256Hex $zip) ", "-ine $ExpectedSha256")]);
    assert!(l.starts_with("if ("));
    assert!(
        check > line_of("Invoke-WebRequest"),
        "el hash se comprueba tras descargar"
    );
    assert!(
        check < line_of("ZipFile]::OpenRead"),
        "el hash se comprueba antes de abrir el zip"
    );
    assert!(
        check < line_of("ZipFile]::ExtractToDirectory"),
        "el hash se comprueba antes de descomprimir"
    );
    assert!(
        !GET_PS1.contains(concat!("Expand", "-Archive")),
        "sin Expand-Archive: se usa .NET"
    );
    assert!(
        !GET_PS1.contains(concat!("Get-File", "Hash")),
        "sin Get-FileHash (lío con -WhatIf en PS 5.1)"
    );
    assert!(
        code().iter().any(|l| l.contains("SHA256]::Create()")),
        "el hash se calcula con .NET"
    );
}

#[test]
fn only_the_exact_six_files_are_accepted_before_extracting() {
    let list = code()
        .into_iter()
        .find(|l| l.starts_with(concat!("$Package", "Files = @(")))
        .expect("falta la lista $PackageFiles");
    assert_eq!(
        quoted(list),
        FILES,
        "la lista blanca debe ser exactamente estos seis archivos"
    );
    let open = line_of("ZipFile]::OpenRead");
    let extract = line_of("ZipFile]::ExtractToDirectory");
    let (count, _) = gate(&[concat!("$names.Count -", "ne $PackageFiles.Count")]);
    let (each, l) = gate(&[concat!("-", "ceq $expected")]);
    assert!(
        l.contains(concat!(".Count -", "ne 1")),
        "cada archivo exactamente una vez, con comparación sensible a mayúsculas: {l}"
    );
    assert!(
        code()
            .iter()
            .any(|l| l.contains(concat!("foreach ($expected in ", "$PackageFiles)"))),
        "se recorre la lista blanca"
    );
    for n in [count, each] {
        assert!(
            open < n && n < extract,
            "la lista blanca se exige antes de extraer"
        );
    }
}

#[test]
fn what_was_extracted_is_the_list_and_stays_under_the_temp_folder() {
    let extract = line_of("ZipFile]::ExtractToDirectory");
    let (count, _) = gate(&[concat!("$files.Count -", "ne $PackageFiles.Count")]);
    let (under, l) = gate(&[concat!("GetFullPath($f).", "StartsWith($root")]);
    assert!(
        l.contains(concat!("if (-", "not [System.IO.Path]")) && l.contains("OrdinalIgnoreCase"),
        "cada archivo debe caer bajo la carpeta temporal: {l}"
    );
    assert!(count > extract && under > extract);
    assert!(
        code().iter().any(|l| l.contains(concat!(
            "GetFiles($out, '*', [System.IO.SearchOption]::",
            "AllDirectories)"
        ))),
        "se recorre todo lo extraído, subcarpetas incluidas"
    );
}

#[test]
fn the_build_script_zips_exactly_the_same_six_files() {
    let exes = build_code()
        .into_iter()
        .find(|l| l.starts_with(concat!("exes", "=(")))
        .expect("falta exes=(…) en build-windows.sh");
    let mut names: Vec<&str> = exes
        .trim_start_matches(concat!("exes", "=("))
        .trim_end_matches(')')
        .split_whitespace()
        .collect();
    let zip = build_code()
        .into_iter()
        .find(|l| l.contains(concat!("python3 -I -m ", "zipfile -c")))
        .expect("falta la orden del zip en build-windows.sh");
    assert!(
        zip.contains(concat!("\"${exes", "[@]}\"")),
        "el zip lleva los exe de `exes`: {zip}"
    );
    names.extend(
        zip.rsplit_once(concat!("\"${exes", "[@]}\""))
            .map(|(_, tail)| tail.trim().trim_end_matches(')').split_whitespace())
            .into_iter()
            .flatten(),
    );
    assert_eq!(
        names, FILES,
        "build-windows.sh debe meter en el zip exactamente la lista blanca de get.ps1"
    );
}

#[test]
fn the_installer_runs_by_absolute_path_in_its_own_unelevated_process() {
    let ps = line_of(concat!(
        "$ps = Join-Path $env:SystemRoot ",
        r"'System32\WindowsPowerShell\v1.0\powershell.exe'"
    ));
    let run = line_of(concat!(
        "& $ps -NoProfile -ExecutionPolicy Bypass -File ",
        "$installer"
    ));
    assert!(ps < run, "la ruta se fija antes de ejecutar");
    assert!(
        !code()
            .iter()
            .any(|l| l.contains(concat!("& power", "shell"))),
        "nada de `powershell` por PATH"
    );
    assert!(
        !GET_PS1.contains(concat!("-Verb ", "RunAs")),
        "get.ps1 no eleva"
    );
}

#[test]
fn the_installer_exit_code_is_kept_and_a_failure_throws() {
    let init = line_of(concat!("$code = ", "1"));
    assert!(
        code()[init].trim() == "try {",
        "`$code = 1` va justo antes del try (si algo falla, queda en error)"
    );
    assert!(init > line_of("New-Item -ItemType Directory"));
    let run = line_of(concat!("& $ps -NoProfile", " -ExecutionPolicy"));
    let save = line_of(concat!("$code = ", "$LASTEXITCODE"));
    assert!(
        run < save && save == run + 1,
        "el código se guarda justo tras ejecutar"
    );
    let set = line_of(concat!("$global:LASTEXITCODE = ", "$code"));
    let throw_ = line_of(concat!("if ($code -", "ne 0) { thr", "ow "));
    assert!(
        save < set && set < throw_,
        "se deja el código y, si no es 0, se lanza"
    );
    let finally = code()
        .iter()
        .position(|l| l.trim() == "} finally {")
        .expect("la limpieza va en un finally del paquete")
        + 1;
    assert!(finally < set, "el código global se fija tras la limpieza");
}

#[test]
fn cleanup_failure_warns_instead_of_hiding_it() {
    let l = code()[line_of("Remove-Item -LiteralPath $work") - 1];
    assert!(
        l.contains("try { Remove-Item") && l.contains("catch { Write-Warning"),
        "la limpieza avisa si falla: {l}"
    );
    assert!(
        !l.contains(concat!("Silently", "Continue")),
        "sin tragarse el error"
    );
}

#[test]
fn strict_mode_stop_and_only_tls12() {
    for needle in [
        concat!("Set-StrictMode -Version ", "Latest"),
        concat!("$ErrorActionPreference = '", "Stop'"),
    ] {
        assert!(
            code().iter().any(|l| l.contains(needle)),
            "falta `{needle}` en get.ps1"
        );
    }
    let tls = concat!(
        "[Net.ServicePointManager]::SecurityProtocol = ",
        "[Net.SecurityProtocolType]::Tls12"
    );
    assert!(
        code().iter().any(|l| l.trim() == tls),
        "se fija solo TLS 1.2: `{tls}`"
    );
}

#[test]
fn the_zip_name_matches_between_get_and_build() {
    let name = concat!("dayana-windows-x86_64", ".zip");
    assert!(
        code().iter().any(|l| l.contains(name)),
        "get.ps1 debe usar el nombre del zip"
    );
    assert!(
        build_code()
            .iter()
            .any(|l| l.starts_with(concat!("zip", "=")) && l.contains(name)),
        "build-windows.sh debe fijar el mismo nombre en `zip=`"
    );
    let needle = concat!(
        "sha256sum -- \"$(basename -- \"$zip\")\" >\"$(basename -- \"$zip\")",
        ".sha256\""
    );
    assert!(
        build_code().iter().any(|l| l.contains(needle)),
        "build-windows.sh debe contener `{needle}`"
    );
}

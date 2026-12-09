<#
.SYNOPSIS
Instalacion de Dayana en Windows con un solo comando (I-T4, #99; RF-05, CC-05).

.DESCRIPTION
Descarga el zip de una release de GitHub de AndresDvst/dayana, comprueba su sha256 contra el hash FIJADO en este
mismo script, comprueba que el zip trae exactamente los 6 archivos esperados, lo descomprime en una carpeta nueva
de %TEMP% y ejecuta el install.ps1 del zip (sin elevar: el propio install.ps1 pide el UAC cuando lo necesita).
No ejecuta nada descargado como texto: solo un .ps1 ya verificado, en un proceso aparte.

Se usa con: irm <url>/get.ps1 | iex   (por eso va sin BOM, sin bloque param y SOLO en ASCII, sin tildes:
irm en PS 5.1 puede decodificarlas mal). Los fallos son `throw`, nunca `exit`: con iex, `exit` cerraria la
terminal del usuario. El codigo del instalador queda en $global:LASTEXITCODE.

COMO SE ACTUALIZA EN CADA RELEASE (a mano, en el mismo commit que la etiqueta):
  1. scripts/build-windows.sh deja target/dist/dayana-windows-x86_64.zip y target/dist/dayana-windows-x86_64.zip.sha256.
  2. Se sube el zip a la release v<version> de GitHub (no se publica nada desde aqui).
  3. Se copian la version a $Version y el sha256 (64 hex) a $ExpectedSha256, y se publica este get.ps1.
  4. Si cambia el contenido del paquete, se cambia $PackageFiles Y el zip de scripts/build-windows.sh a la vez.
Mientras valgan PENDIENTE-DE-LA-RELEASE, el script se niega a ejecutarse.
#>

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# --- Fijado por release (ver arriba) ---
$Version = 'PENDIENTE-DE-LA-RELEASE'
$ExpectedSha256 = 'PENDIENTE-DE-LA-RELEASE'
# ---------------------------------------

$Repo = 'AndresDvst/dayana'
$ZipName = 'dayana-windows-x86_64.zip'
# Lista blanca EXACTA del zip: ni un archivo mas, ni directorios, ni duplicados (cubre CON/NUL, punto final, mayusculas).
$PackageFiles = @('dayana.exe', 'dayana-win-ui.exe', 'dayana.com', 'dayana.ico', 'install.ps1', 'SHA256SUMS')
# El zip de GitHub redirige a su almacen de releases; da igual, el hash fijado es lo que manda.
$ZipUrl = "https://github.com/$Repo/releases/download/v$Version/$ZipName"

function Get-Sha256Hex {
    param([string]$Path)
    $stream = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::Read)
    try {
        $sha = [System.Security.Cryptography.SHA256]::Create()
        try { return ([BitConverter]::ToString($sha.ComputeHash($stream))).Replace('-', '') } finally { $sha.Dispose() }
    } finally { $stream.Dispose() }
}

function Stop-Get {
    param([string]$Message)
    throw "Dayana no se instalo: $Message"
}

# 1. Entradas fijadas validas: una release real, nunca el marcador.
if ($Version -cnotmatch '^[0-9]+\.[0-9]+\.[0-9]+\z') { Stop-Get "este get.ps1 todavia no apunta a una release real (version '$Version'). No se descarga nada." }
if ($ExpectedSha256 -cnotmatch '^[0-9A-Fa-f]{64}\z') { Stop-Get 'el sha256 fijado no es valido (64 caracteres hexadecimales). No se descarga nada.' }
$uri = [System.Uri]$ZipUrl
if (($uri.Scheme -ne 'https') -or ($uri.Host -ne 'github.com') -or (-not $uri.AbsolutePath.StartsWith("/$Repo/releases/download/"))) { Stop-Get "la URL no es una release HTTPS de github.com/$Repo." }

# Solo TLS 1.2: Windows PowerShell 5.1 no lo activa por defecto.
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

# 2. Carpeta nueva y de nombre aleatorio; nunca se reutiliza una que ya exista.
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('dayana-get-' + [System.IO.Path]::GetRandomFileName())
if (Test-Path -LiteralPath $work) { Stop-Get 'la carpeta temporal ya existe.' }
$null = New-Item -ItemType Directory -Path $work
$code = 1
try {
    $zip = Join-Path $work $ZipName
    # Sin barra de progreso (en PS 5.1 hace la descarga lentisima) y con limite de tiempo; se restaura despues.
    $oldProgress = $ProgressPreference
    $ProgressPreference = 'SilentlyContinue'
    try {
        Invoke-WebRequest -UseBasicParsing -TimeoutSec 300 -Uri $ZipUrl -OutFile $zip
    } catch {
        Stop-Get "no se pudo descargar $ZipUrl ($($_.Exception.Message))."
    } finally { $ProgressPreference = $oldProgress }

    # 3. El hash se comprueba ANTES de abrir el zip.
    if ((Get-Sha256Hex $zip) -ine $ExpectedSha256) { Stop-Get 'el sha256 del zip descargado no coincide con el fijado. No se ha descomprimido nada.' }

    # 4. Lista blanca exacta: seis entradas, cada una una sola vez y con el nombre exacto (sin mayusculas distintas).
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [System.IO.Compression.ZipFile]::OpenRead($zip)
    try {
        $names = @($archive.Entries | ForEach-Object { $_.FullName })
        if ($names.Count -ne $PackageFiles.Count) { Stop-Get "el zip no trae exactamente los $($PackageFiles.Count) archivos esperados." }
        foreach ($expected in $PackageFiles) {
            if (@($names | Where-Object { $_ -ceq $expected }).Count -ne 1) { Stop-Get "al zip le falta '$expected' o lo trae repetido." }
        }
    } finally { $archive.Dispose() }

    $out = Join-Path $work 'paquete'
    [System.IO.Compression.ZipFile]::ExtractToDirectory($zip, $out)

    # 5. Defensa en profundidad: lo extraido es justo la lista y cada archivo cae bajo la carpeta temporal.
    $root = [System.IO.Path]::GetFullPath($out).TrimEnd('\') + '\'
    $files = @([System.IO.Directory]::GetFiles($out, '*', [System.IO.SearchOption]::AllDirectories))
    if ($files.Count -ne $PackageFiles.Count) { Stop-Get 'lo extraido no coincide con la lista de archivos esperada.' }
    foreach ($f in $files) {
        if (-not [System.IO.Path]::GetFullPath($f).StartsWith($root, [System.StringComparison]::OrdinalIgnoreCase)) { Stop-Get "un archivo extraido cae fuera de la carpeta temporal ('$f')." }
    }

    $installer = Join-Path $out 'install.ps1'
    if (-not (Test-Path -LiteralPath $installer)) { Stop-Get 'el zip no trae install.ps1.' }

    # 6. Un proceso aparte, por ruta absoluta y sin elevar: install.ps1 pide el UAC por su cuenta.
    $ps = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
    & $ps -NoProfile -ExecutionPolicy Bypass -File $installer
    $code = $LASTEXITCODE
} finally {
    try { Remove-Item -LiteralPath $work -Recurse -Force } catch { Write-Warning "no se pudo borrar la carpeta temporal $work ($($_.Exception.Message))." }
}
$global:LASTEXITCODE = $code
if ($code -ne 0) { throw "Dayana no se instalo: install.ps1 termino con el codigo $code." }

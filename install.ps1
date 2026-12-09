<#
.SYNOPSIS
Instalador de Dayana para Windows (W-08c y W-13b, CC-05, ADR-67 y ADR-68).

.DESCRIPTION
Uso, desde la carpeta del paquete (la que genera scripts/build-windows.sh: install.ps1, dayana.exe,
dayana-win-ui.exe, dayana.com, dayana.ico y SHA256SUMS), en una PowerShell SIN elevar y de 64 bits:

    powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 [-Uninstall] [-WhatIf]

Fase 1 (sin elevar): comprueba el UAC y el paquete, lee los SID y la RAM con "dayana.exe --detect", hace las
preguntas de CC-05 (todas antes de cambiar nada, para que haya un solo UAC), crea y protege las carpetas de datos,
pone las ACE del marcador en el registro. Con Dayana en marcha no instala (hay que cerrarla antes de descargar nada).
Tras la fase 2 y tras guardar las claves y la configuración escribe la clave Run (si se quiere arrancar con la sesión) y
registra el AUMID de los avisos (HKCU\Software\Classes\AppUserModelId): nombre e icono de los toasts.
Si falta el Visual C++ Redistributable 2015-2022 (x64), que importan Whisper, Piper y ONNX Runtime, lo dice, pide permiso, lo baja de Microsoft
(HTTPS, hosts de Microsoft), comprueba su firma Authenticode e instala tras el UAC (no se desinstala con Dayana: es compartido).
También descarga (HTTPS, tamaño y sha256 fijados, unos 470 MB la primera vez) Whisper, Piper, ONNX Runtime, pdftotext
y los modelos de voz. Lo bajado se guarda en %LOCALAPPDATA%\Dayana-descargas hasta que la instalación termina; los
modelos van a %LOCALAPPDATA%\Dayana-models y los programas, a %ProgramFiles%\Dayana (los copia, verifica y extrae la
fase 2).
Fase 2 (elevada, un solo UAC): solo %ProgramFiles%\Dayana. Va como código en memoria (-EncodedCommand),
nunca relanza este archivo, que está en una carpeta que el usuario puede escribir. Sus argumentos viajan
en base64, así que el texto elevado no depende de nada que escriba quien descarga el paquete.
Después, sin elevar y con la copia ya instalada y verificada, guarda las claves ("dayana.exe --set-key <proveedor>",
una por ejecución) y la configuración ("dayana.exe --init-config"); los datos entran siempre por stdin, nunca por
argv, archivos ni variables de entorno.

-WhatIf no cambia nada, no descarga nada, no pregunta nada ni pide la elevación; solo ejecuta "dayana.exe --detect" (lectura).
-Uninstall quita %ProgramFiles%\Dayana, %LOCALAPPDATA%\Dayana-descargas, la clave Run, la clave del AUMID y nuestras ACE del registro (dayana.ico no hace falta); pregunta si se borran también
los datos del usuario, con los modelos y las grabaciones de «Dayana» (CC-12.3, «no» por defecto), y nunca toca Documentos\Reuniones. Con Dayana en marcha se niega.

Códigos de salida de la fase 2 (la fase 1 los traduce a mensajes):
    0 bien                                     14 el sha256 de la copia no coincide
   10 no estaba elevada                        15 no se pudo sustituir (Dayana abierta)
   11 la carpeta es un enlace o no es carpeta  16 no se pudo borrar la carpeta (desinstalar)
   12 no se pudo poner el dueño o la ACL       17 argumentos o paquete no válidos
   13 no se pudo copiar el paquete             18 un binario de terceros no coincide con su sha256
                                               20 error inesperado
Con 12, 13, 15, 16 y 20 la causa queda en %ProgramFiles%\Dayana\install-error.txt y la fase 1 la muestra.
#>
#Requires -Version 5.1
[CmdletBinding(SupportsShouldProcess)]
param([switch]$Uninstall)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# Las funciones comunes no ven $PSCmdlet de forma fiable: se guarda aquí.
$script:Cmdlet = $PSCmdlet
$script:Access = [System.Security.AccessControl.AccessControlSections]::Access
# El stderr de la última ejecución de Invoke-DayanaStdin; se añade a los errores para no perder la causa.
$script:LastDayanaStderr = ''

# Plantilla de la DACL de las carpetas privadas: {0} = marcador, {1} = usuario. Idéntica a la del demonio
# (una prueba de dayana-win32 las compara). La ACE OW con READ_CONTROL deja al dueño implícito sin
# WRITE_DAC (#78); sin máscara .NET la descartaría, y por eso el demonio y este script usan la misma.
$PrivateDirSddl = 'D:P(D;OICI;FA;;;{0})(A;OICI;FA;;;{1})(A;OICI;FA;;;SY)(A;OICI;RC;;;OW)'
$RunKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
# Una sola fuente del AUMID de los avisos (igual que dayana::tray::AUMID; lo comprueba una prueba).
$Aumid = 'io.github.andresdvst.Dayana'
$AumidKey = "HKCU:\Software\Classes\AppUserModelId\$Aumid"
$EnvironmentKey = 'HKCU:\Environment'
$SidPattern = '^S-1-[0-9]+(-[0-9]+){1,14}\z'
$MarkerPattern = '^S-1-5-21-[0-9]+-[0-9]+-[0-9]+-[0-9]+\z'
# Las respuestas de CC-05. Los nombres son los de ProviderKind::name y SttChoice::name; el Whisper por
# defecto es el de SttChoice::default (Groq, CC-10.1).
$ProviderKinds = @('nvidia', 'openrouter', 'ai_studio', 'vertex', 'openai', 'anthropic', 'groq')
$DefaultProviders = @('vertex', 'nvidia', 'ai_studio')
# shortcut: modelos por defecto del 2026-12; actualizar cuando cambie el modelo recomendado
$DefaultModels = @{
    vertex = 'deepseek-ai/deepseek-v4.1-flash-maas'
    nvidia = 'nvidia/nemotron-3.5-lightning-30b-a3b'
    ai_studio = 'gemini-3.6-flash'
    anthropic = 'claude-opus-5-5'
}
$SttChoices = @('local', 'groq', 'nvidia', 'openrouter')
$DefaultStt = 'groq'
# Plazo total de las descargas (no solo por solicitud): Save-Downloads arranca el reloj.
$DownloadLimitMinutes = 90
$script:DownloadClock = [Diagnostics.Stopwatch]::new()

# Visual C++ Redistributable 2015-2022 (x64): lo importan Whisper, Piper y ONNX Runtime. No hay sha256 fijo (cambia con cada versión):
# la comprobación es la firma Authenticode de Microsoft. aka.ms redirige a download.visualstudio.microsoft.com.
$VcRedistUrl = 'https://aka.ms/vs/17/release/vc_redist.x64.exe'
$MicrosoftHostPattern = '^(aka\.ms|download\.microsoft\.com|([a-z0-9-]+\.)*visualstudio\.microsoft\.com)\z'
$VcRedistMaxBytes = 64MB
$VcRedistDlls = @('MSVCP140.dll', 'MSVCP140_1.dll', 'VCRUNTIME140.dll', 'VCRUNTIME140_1.dll', 'VCOMP140.dll')

# Descargas (W-13b-2, #88). El sha256 de cada zip está en Get-Zips. Files son los archivos que se comprueban uno a
# uno ya instalados ("nombre sha256", los de voice/verified.rs); Need, una carpeta que además tiene que estar.
$ZipSources = @{
    'whisper-bin-x64.zip' = @{ Size = 9168428; Need = ''
        Url = 'https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip'; Files = @(
        'ggml-base.dll 8d39c07aa87336605b9f635a620dca54717a05ee469a0a8360a98548c13f79f0'
        'ggml-cpu-alderlake.dll ad8f82b0844638d32ae3430164253c2959c6ced3df91dfe537bf4a4659a78192'
        'ggml-cpu-cannonlake.dll ee77279108cabd969f343d59e1b276cd4865e253fd9a95ff2964a3ffc8deb1e1'
        'ggml-cpu-cascadelake.dll 5fc36128c3fd4bdd9695a15a6fb107f0ddae8dfdfff5ebeb2c164cb86fab6c44'
        'ggml-cpu-haswell.dll 4f73242546d21ac9d969d7f0b65b59425b6735f200a282217e4bcdb1241b7412'
        'ggml-cpu-icelake.dll 0c81fb0c1eb667d16704db6769746452204765948e0acccf5a4ac0c24d48de87'
        'ggml-cpu-sandybridge.dll 7359322839c10611644a5f4905ae2bf94727f0d75199f7952c0156bbc07428a4'
        'ggml-cpu-skylakex.dll 1677c24c9dfc47e78af1a23151c39d7275198bc6195c6d3c6b303ab845527d48'
        'ggml-cpu-sse42.dll 12750ca1f363f89aac65897eec07e263f529fd4935d0ee12922663c7904b95e2'
        'ggml-cpu-x64.dll c693e520294a5c4c664676d32a5adbd4dd4afc737abd7f722299833d46807ad1'
        'ggml.dll 854b3c776bf7b5dfe12dc64206a81fece241582d49adff87346b934e1f006361'
        'whisper-cli.exe 5d6dfed3346283b7deda6059540903c9fcffb438bdb9691dbbef8703215e74ab'
        'whisper.dll 9b97c86cc0980bf630c673916b2ab7a3f8f591bc8ed59361210d21d111b61e79'
    ) }
    'piper_windows_amd64.zip' = @{ Size = 22477236; Need = 'espeak-ng-data'
        Url = 'https://github.com/rhasspy/piper/releases/download/2023.11.14-2/piper_windows_amd64.zip'; Files = @(
        'espeak-ng.dll 9588480f8197df62fd8461a8431f8eaec6e8e7749c5ffcbe7fee656fe40a2189'
        'libtashkeel_model.ort 9f27090af3e0f661913af048a739632a3f577b3233512551d8c90580ccad4aa8'
        'onnxruntime_providers_shared.dll 71705b9bd76baced583eb37fe5ec2101946b4de50f1e9bdb156109f7e8082980'
        'onnxruntime.dll a630f67f4a82b6689e4178bf81d362d945522dd907b2a92cb43cebf72c83a06f'
        'piper_phonemize.dll 4b5f344b2f31204a8a94a0bf485f93e4971671e81188a0d67f326e113bfb0b2e'
        'piper.exe 96f3da3811151580073e40bb4dd20eb0fb8115f5f5f76e2fb54282b3edfa5c1f'
    ) }
    'onnxruntime.nupkg' = @{ Size = 120110707; Need = ''
        Url = 'https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime/1.21.0/microsoft.ml.onnxruntime.1.21.0.nupkg'; Files = @(
        'onnxruntime.dll 2a24789bb06768fe41e5287ca3f35851861bc7902d2f5bf68c6bb9a4dc3c7332'
    ) }
    'xpdf-tools-win.zip' = @{ Size = 12826385; Need = ''
        Url = 'https://dl.xpdfreader.com/xpdf-tools-win-4.06.zip'; Files = @(
        'pdftotext.exe 11fdcebb19c91c7733d6067105a5b1c08f0dc4110de20dc11a66e7936b65d968'
    ) }
}
# Modelos: nombres, tamaños y sumas son los que espera la voz.
$Voices = 'https://huggingface.co/rhasspy/piper-voices/resolve/0e65c26a78e9a841beb05f417d0240aca74d38cb/es/es_AR/daniela/high'
$Models = @(
    @{ Name = 'ggml-small-q5_1.bin'; Size = 190085487; Sha = 'ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb'
       Url = 'https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-small-q5_1.bin' }
    @{ Name = 'silero_vad.onnx'; Size = 2327524; Sha = '1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3'
       Url = 'https://github.com/snakers4/silero-vad/raw/v6.2.3/src/silero_vad/data/silero_vad.onnx' }
    @{ Name = 'es_AR-daniela-high.onnx'; Size = 114199011; Sha = '7ceb1fc0dab349418c5b54a639ae9ee595212d7c9ea422220d8419163d5cc985'
       Url = "$Voices/es_AR-daniela-high.onnx" }
    @{ Name = 'es_AR-daniela-high.onnx.json'; Size = 7248; Sha = 'aedbf69647e1d754c62ecf8e0366ca5f16af3e768e3c6b5329af6eb6bde3852b'
       Url = "$Voices/es_AR-daniela-high.onnx.json" }
)

# ---------------------------------------------------------------------------------------------
# Funciones compartidas con la fase 2 (se copian como texto al proceso elevado: sin $script:, sin
# $PSCmdlet y sin variables del script).
# ---------------------------------------------------------------------------------------------

function Get-InstallDir {
    if (-not [Environment]::Is64BitProcess) { throw 'Ejecútalo con la PowerShell de 64 bits.' }
    $base = [Environment]::GetFolderPath('ProgramFiles')
    if ([string]::IsNullOrWhiteSpace($base)) { throw 'No se pudo averiguar la carpeta Program Files.' }
    return (Join-Path $base 'Dayana')
}

function Test-Elevated {
    $id = [Security.Principal.WindowsIdentity]::GetCurrent()
    return ([Security.Principal.WindowsPrincipal]::new($id)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

# $true si la ruta existe y es un punto de reanálisis (enlace simbólico o unión). Un error al mirarla falla.
function Test-IsLink {
    param([string]$Path)
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    return (([int]$item.Attributes -band [int][IO.FileAttributes]::ReparsePoint) -ne 0)
}

# 'Missing' si no existe, 'Folder' si es una carpeta real, 'Other' si es un archivo, un enlace o una unión.
function Get-FolderState {
    param([string]$Path)
    # GetAttributes no sigue los enlaces: uno colgante da sus propios atributos en vez de «no existe».
    # 1024 = ReparsePoint y 16 = Directory (números, para acortar el texto que viaja a la fase 2).
    try { $attr = [int][IO.File]::GetAttributes($Path) } catch [IO.FileNotFoundException], [IO.DirectoryNotFoundException] { return 'Missing' }
    if (($attr -band 1024) -or -not ($attr -band 16)) { return 'Other' }
    return 'Folder'
}

# Parte "Access" de un SDDL: banderas de la DACL y lista de ACE. Si no se reconoce, falla (cerrado).
function Get-DaclParts {
    param([string]$Sddl, [string]$What)
    if ($Sddl -match '^D:([A-Z]*)((?:\([^()]*\))*)$') {
        $flags = $Matches[1]
        $aces = @([regex]::Matches($Matches[2], '\([^()]*\)') | ForEach-Object { $_.Value })
        return [pscustomobject]@{ Flags = $flags; Aces = $aces }
    }
    throw "La DACL de $What tiene un formato que no se reconoce: $Sddl"
}

# Windows reescribe el SDDL en forma canónica (máscaras en letras o en hexadecimal): lo deseado se pasa
# por un objeto del mismo tipo y se compara lo que sale. Si el objeto .NET descarta una ACE (por ejemplo
# la de máscara 0), falla aquí, antes de cambiar nada. Las formas comparadas salen siempre de .NET.
function ConvertTo-CanonicalAces {
    param([string[]]$Aces, [switch]$Registry)
    if ($Registry) { $tmp = [System.Security.AccessControl.RegistrySecurity]::new() } else { $tmp = [System.Security.AccessControl.DirectorySecurity]::new() }
    $access = [System.Security.AccessControl.AccessControlSections]::Access
    $tmp.SetSecurityDescriptorSddlForm('D:' + ($Aces -join ''), $access)
    $got = (Get-DaclParts $tmp.GetSecurityDescriptorSddlForm($access) 'las ACE pedidas (tras pasar por .NET)').Aces
    if ($got.Count -ne $Aces.Count) {
        throw "El objeto .NET descartó una ACE de las pedidas (pedidas: $($Aces -join ''); salen: $($got -join ''))."
    }
    return $got
}

# sha256 en hexadecimal con .NET. El cmdlet de hash de PowerShell 5.1 es una función de script que usa
# ForEach-Object -MemberName, y con -WhatIf heredado no devuelve nada.
function Get-Sha256Hex {
    param([string]$Path)
    $stream = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::Read)
    try {
        $sha = [System.Security.Cryptography.SHA256]::Create()
        try { return ([BitConverter]::ToString($sha.ComputeHash($stream))).Replace('-', '') } finally { $sha.Dispose() }
    } finally { $stream.Dispose() }
}

# Los zip de terceros: de cada uno solo salen las entradas que casan con Entry (su grupo 1 es la ruta de destino).
# Dir '' = junto a dayana.exe.
function Get-Zips {
    return @(
        @{ Zip = 'whisper-bin-x64.zip'; Dir = 'whisper'; Entry = '^Release/(whisper-cli\.exe|whisper\.dll|ggml[a-z0-9-]*\.dll)\z'
           Sha = 'ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b' }
        @{ Zip = 'piper_windows_amd64.zip'; Dir = 'piper'; Entry = '^piper/(.*[^/])\z'
           Sha = 'f3c58906402b24f3a96d92145f58acba6d86c9b5db896d207f78dc80811efcea' }
        @{ Zip = 'onnxruntime.nupkg'; Dir = ''; Entry = '^runtimes/win-x64/native/(onnxruntime\.dll)\z'
           Sha = '359b4782cfa2e288e6c4bbb9da1c231b085fb8e0d149faf8c3c843f54576559b' }
        @{ Zip = 'xpdf-tools-win.zip'; Dir = ''; Entry = '^xpdf-tools-win-4\.06/bin64/(pdftotext\.exe)\z'
           Sha = '2b6ca45da794e7854a6468fd6c8063fde62701f001ce03fa4f603eab7e15a0b6' }
    )
}

# Extrae de $Zip (ya verificado) a la carpeta nueva $To solo las entradas de $Pkg.
function Expand-Zip {
    param([string]$Zip, [string]$To, $Pkg)
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [System.IO.Compression.ZipFile]::OpenRead($Zip)
    try {
        foreach ($entry in $archive.Entries) {
            $m = [regex]::Match($entry.FullName, $Pkg.Entry)
            if (-not $m.Success) { continue }
            $parts = $m.Groups[1].Value.Split('/')
            # Sin zip-slip: cada tramo es un nombre simple, que no empieza ni acaba en punto o espacio.
            foreach ($part in $parts) {
                if ($part -cnotmatch '^[A-Za-z0-9!_-]([A-Za-z0-9 !_.-]*[A-Za-z0-9!_-])?\z') { throw "Entrada no admitida en el zip: $($entry.FullName)" }
            }
            $path = Join-Path $To ($parts -join '\')
            [System.IO.Directory]::CreateDirectory([System.IO.Path]::GetDirectoryName($path)) | Out-Null
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $path)
        }
    } finally { $archive.Dispose() }
}

# Fase 2, elevada. Devuelve el código de salida (tabla en la cabecera). No usa nada del script.
# Los argumentos llegan en base64 (UTF-8). Solo escribe en %ProgramFiles%\Dayana, nunca en rutas del usuario.
function Invoke-Phase2 {
    param([string]$ModeB64, [string]$PackageDirB64, [string]$DayanaShaB64, [string]$UiShaB64, [string]$IcoShaB64, [string]$ComShaB64, [string]$StageB64)
    $decode = { param([string]$Text) [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($Text)) }
    $mode = ''
    $files = @()
    $temps = @()
    $lost = @()
    $dest = $null
    $fail = 20
    try {
        if (-not (Test-Elevated)) { return 10 }
        $target = Get-InstallDir
        $state = Get-FolderState $target
        $errorFile = Join-Path $target 'install-error.txt'
        # Lo primero: un diagnóstico de una ejecución anterior no debe confundirse con el de esta.
        if (($state -eq 'Folder') -and (Test-Path -LiteralPath $errorFile)) { Remove-Item -LiteralPath $errorFile -Force }
        $fail = 17
        $mode = & $decode $ModeB64
        $packageDir = & $decode $PackageDirB64
        $stage = & $decode $StageB64
        $files = @(@{ Name = 'dayana.exe'; Sha = (& $decode $DayanaShaB64) }, @{ Name = 'dayana-win-ui.exe'; Sha = (& $decode $UiShaB64) }, @{ Name = 'dayana.ico'; Sha = (& $decode $IcoShaB64) }, @{ Name = 'dayana.com'; Sha = (& $decode $ComShaB64) })
        $shaOk = ($files[0].Sha -cmatch '^[0-9a-fA-F]{64}\z') -and ($files[1].Sha -cmatch '^[0-9a-fA-F]{64}\z') -and ($files[2].Sha -cmatch '^[0-9a-fA-F]{64}\z') -and ($files[3].Sha -cmatch '^[0-9a-fA-F]{64}\z')
        if ((($mode -cne 'install') -and ($mode -cne 'uninstall')) -or -not $shaOk) { return 17 }
        if ($mode -ceq 'install') {
            # shortcut: solo rutas con letra de unidad (no UNC); mejorar en W-13b si hace falta instalar desde una red.
            if (($packageDir -cnotmatch '^[A-Za-z]:\\') -or ((Get-FolderState $packageDir) -ne 'Folder')) { return 17 }
            foreach ($f in $files) {
                $source = Join-Path $packageDir $f.Name
                if (-not (Test-Path -LiteralPath $source -PathType Leaf) -or (Test-IsLink $source)) { return 17 }
            }
        }
        $fail = 20
        if ($state -eq 'Other') { return 11 }
        # Desde aquí la carpeta es real: ya se puede escribir el diagnóstico.
        $dest = $target
        if ($mode -ceq 'uninstall') {
            $fail = 16
            if ($state -eq 'Folder') { Remove-Item -LiteralPath $dest -Recurse -Force }
            return 0
        }
        $fail = 12
        if ($state -eq 'Missing') { [System.IO.Directory]::CreateDirectory($dest) | Out-Null }
        $ownerSid = 'S-1-5-32-544'
        $dacl = 'D:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)'
        $wantAces = @(ConvertTo-CanonicalAces -Aces (Get-DaclParts $dacl 'la que se pide para Program Files\Dayana').Aces)
        $acl = Get-Acl -LiteralPath $dest
        $cur = Get-DaclParts $acl.GetSecurityDescriptorSddlForm([System.Security.AccessControl.AccessControlSections]::Access) $dest
        $owner = $acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value
        if (($owner -ne $ownerSid) -or -not $cur.Flags.Contains('P') -or (($cur.Aces -join '') -ne ($wantAces -join ''))) {
            $acl.SetSecurityDescriptorSddlForm('O:BA' + $dacl, [System.Security.AccessControl.AccessControlSections]'Owner,Access')
            Set-Acl -LiteralPath $dest -AclObject $acl
            $acl = Get-Acl -LiteralPath $dest
            $cur = Get-DaclParts $acl.GetSecurityDescriptorSddlForm([System.Security.AccessControl.AccessControlSections]::Access) $dest
            $owner = $acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value
            if (($owner -ne $ownerSid) -or -not $cur.Flags.Contains('P') -or (($cur.Aces -join '') -ne ($wantAces -join ''))) { return 12 }
        }
        $fail = 13
        foreach ($f in $files) {
            Copy-Item -LiteralPath (Join-Path $packageDir $f.Name) -Destination (Join-Path $dest ($f.Name + '.new')) -Force
        }
        # El sha256 se calcula sobre la copia ya protegida, no sobre el original.
        foreach ($f in $files) {
            $hash = Get-Sha256Hex (Join-Path $dest ($f.Name + '.new'))
            if ($hash -ine $f.Sha) { return 14 }
        }
        # Terceros: de cada zip que haya en la carpeta de descargas se verifica la copia protegida y solo entonces se extrae.
        $pending = @()
        # Sin carpeta de descargas no hay nada nuevo que poner (la fase 1 comprueba después lo instalado).
        if ($stage -and (Test-Path -LiteralPath $stage)) {
            $fail = 17
            if (($stage -cnotmatch '^[A-Za-z]:\\') -or ((Get-FolderState $stage) -ne 'Folder')) { return 17 }
            foreach ($p in Get-Zips) {
                $source = Join-Path $stage $p.Zip
                if (-not (Test-Path -LiteralPath $source)) { continue }
                $fail = 17
                if (-not (Test-Path -LiteralPath $source -PathType Leaf) -or (Test-IsLink $source)) { return 17 }
                $fail = 13
                $zip = Join-Path $dest ($p.Zip + '.new')
                $out = Join-Path $dest ($p.Zip + '.dir.new')
                $temps += $zip, $out
                if (Test-Path -LiteralPath $out) { Remove-Item -LiteralPath $out -Recurse -Force }
                Copy-Item -LiteralPath $source -Destination $zip -Force
                if ((Get-Sha256Hex $zip) -ine $p.Sha) { return 18 }
                Expand-Zip $zip $out $p
                $pending += $p
            }
        }
        $fail = 15
        # El exe viejo se aparta a .old y, si algo falla, se devuelve: nunca queda un exe nuevo con otro viejo.
        $swapped = @()
        try {
            foreach ($f in $files) {
                $final = Join-Path $dest $f.Name
                $old = "$final.old"
                $temps += $old
                if (Test-Path -LiteralPath $old) { Remove-Item -LiteralPath $old -Force }
                if (Test-Path -LiteralPath $final) { Move-Item -LiteralPath $final -Destination $old -Force; $swapped += $final }
                Move-Item -LiteralPath "$final.new" -Destination $final -Force
            }
        } catch {
            $err = $_
            # Cada exe se devuelve por separado: un fallo no detiene a los demás ni deja que el finally borre el .old que no volvió.
            foreach ($final in $swapped) {
                try { Move-Item -LiteralPath "$final.old" -Destination $final -Force } catch {
                    $lost += "no se pudo devolver $final; la copia vieja queda en $final.old"
                    $temps = @($temps | Where-Object { $_ -ne "$final.old" })
                }
            }
            throw $err
        }
        foreach ($p in $pending) {
            $out = Join-Path $dest ($p.Zip + '.dir.new')
            if ($p.Dir) {
                # Renombrar es todo o nada: la carpeta vieja se aparta entera y la nueva ocupa su sitio.
                $final = Join-Path $dest $p.Dir
                $old = $final + '.old.new'
                $temps += $old
                if (Test-Path -LiteralPath $old) { Remove-Item -LiteralPath $old -Recurse -Force }
                if (Test-Path -LiteralPath $final) { [System.IO.Directory]::Move($final, $old) }
                try { [System.IO.Directory]::Move($out, $final) } catch {
                    if ((Test-Path -LiteralPath $old) -and -not (Test-Path -LiteralPath $final)) { [System.IO.Directory]::Move($old, $final) }
                    throw
                }
            } else {
                foreach ($file in [System.IO.Directory]::GetFiles($out)) {
                    Move-Item -LiteralPath $file -Destination (Join-Path $dest ([System.IO.Path]::GetFileName($file))) -Force
                }
            }
        }
        return 0
    } catch {
        $detail = (@($_.Exception.Message) + $lost) -join ' | '
        $detail = $detail -replace '[\x00-\x08\x0B-\x1F\x7F]', ''
        try {
            # CreateNew: si hubiera algo con ese nombre (un enlace), falla en vez de escribir a través de él.
            if ($dest -and ((Get-FolderState $dest) -eq 'Folder')) {
                $bytes = [Text.Encoding]::UTF8.GetBytes($detail)
                $stream = [System.IO.File]::Open((Join-Path $dest 'install-error.txt'), [System.IO.FileMode]::CreateNew, [System.IO.FileAccess]::Write)
                try { $stream.Write($bytes, 0, $bytes.Length) } finally { $stream.Dispose() }
            }
        } catch {
            # El diagnóstico es de mejor esfuerzo: el código de salida ya dice qué paso falló.
        }
        return $fail
    } finally {
        # Limpieza de mejor esfuerzo: el error real ya está en el código que se devuelve.
        if (($mode -ceq 'install') -and $dest) {
            foreach ($f in $files) {
                Remove-Item -LiteralPath (Join-Path $dest ($f.Name + '.new')) -Force -ErrorAction SilentlyContinue
            }
            foreach ($t in $temps) {
                if (Test-Path -LiteralPath $t) { Remove-Item -LiteralPath $t -Recurse -Force -ErrorAction SilentlyContinue }
            }
        }
    }
}

# ---------------------------------------------------------------------------------------------
# Fase 1 (sin elevar)
# ---------------------------------------------------------------------------------------------

function Assert-NotElevated {
    if (Test-Elevated) {
        throw 'Ejecuta este script sin elevar (una PowerShell normal, no "Ejecutar como administrador"): la parte de administrador la pide el propio script.'
    }
}

function Assert-UacEnabled {
    # Con .NET, y no con Get-ItemProperty -ErrorAction SilentlyContinue: eso convertía un acceso denegado en «no existe».
    $lua = $null
    $key = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System')
    if ($null -ne $key) { try { $lua = $key.GetValue('EnableLUA') } finally { $key.Close() } }
    # Si el valor no existe, Windows trata el UAC como activo.
    if (($null -ne $lua) -and ($lua -eq 0)) {
        throw 'Dayana necesita el UAC activo: sin él no arranca con un token elevado y "sudo" se rechaza. Activa el control de cuentas de usuario y reinicia el equipo.'
    }
}

# Claves de HKCU ("HKCU:\subclave") siempre con .NET: en Windows PowerShell 5.1 Get-Acl -LiteralPath con el
# proveedor HKCU: da una SDDL vacía o "la ruta no existe" (comprobado en el PC).
function Get-HkcuSubKey {
    param([string]$Path)
    $prefix = 'HKCU:\'
    if (-not $Path.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) { throw "Solo se tocan claves de HKCU: $Path" }
    return $Path.Substring($prefix.Length)
}

# Abre la clave con los derechos pedidos; $null si no existe (un acceso denegado lanza el error). Quien la abre la cierra.
function Open-HkcuKey {
    param([string]$Path, [string]$Rights = 'ReadKey', [string]$Check = 'ReadSubTree')
    return [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey((Get-HkcuSubKey $Path), [Microsoft.Win32.RegistryKeyPermissionCheck]$Check, [System.Security.AccessControl.RegistryRights]$Rights)
}

# $true si la ruta existe en cualquier forma, también un enlace colgante (Test-Path da $false con ellos en PowerShell 5.1).
function Test-PathPresent {
    param([string]$Path)
    try { $null = [System.IO.File]::GetAttributes($Path) } catch [System.IO.FileNotFoundException], [System.IO.DirectoryNotFoundException] { return $false }
    return $true
}

function Test-HkcuKey {
    param([string]$Path)
    $key = Open-HkcuKey $Path
    if ($null -eq $key) { return $false }
    $key.Close()
    return $true
}

# $null si la clave o el valor no existen.
function Get-RegistryValue {
    param([string]$Key, [string]$Name)
    $k = Open-HkcuKey $Key
    if ($null -eq $k) { return $null }
    try { return $k.GetValue($Name) } finally { $k.Close() }
}

# Escribe un valor de texto, o lo borra con -Remove (sin error si ya no estaba).
function Set-HkcuValue {
    param([string]$Path, [string]$Name, [string]$Value, [switch]$Remove)
    $k = Open-HkcuKey $Path 'SetValue' 'ReadWriteSubTree'
    if ($null -eq $k) { throw "No existe la clave $Path." }
    try {
        if ($Remove) { $k.DeleteValue($Name, $false) } else { $k.SetValue($Name, $Value, [Microsoft.Win32.RegistryValueKind]::String) }
    } finally { $k.Close() }
}

function ConvertTo-Base64 {
    param([string]$Text)
    return [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($Text))
}

# Las carpetas raíz de los datos del usuario; si Windows no las da, error.
function Get-DataRoots {
    $roaming = [Environment]::GetFolderPath('ApplicationData')
    $local = [Environment]::GetFolderPath('LocalApplicationData')
    if ([string]::IsNullOrWhiteSpace($roaming) -or [string]::IsNullOrWhiteSpace($local)) {
        throw 'No se pudieron averiguar las carpetas de datos del usuario.'
    }
    return [pscustomobject]@{ Roaming = $roaming; Local = $local }
}

# Lee SHA256SUMS (formato de sha256sum) y devuelve nombre -> hash. Cualquier línea rara es un error.
function Read-Manifest {
    param([string]$Path, [switch]$IcoOptional)
    $hashes = @{}
    foreach ($line in @(Get-Content -LiteralPath $Path)) {
        if ($line -match '^([0-9A-Fa-f]{64}) [ *](.+)\z') {
            $hash = $Matches[1]
            $name = $Matches[2]
            if ($hashes.ContainsKey($name)) { throw "SHA256SUMS repite la entrada de $name." }
            $hashes[$name] = $hash
        } else {
            throw "SHA256SUMS tiene una línea que no es válida: '$line'"
        }
    }
    foreach ($name in 'dayana.exe', 'dayana-win-ui.exe', 'dayana.ico', 'dayana.com') {
        if ($IcoOptional -and ($name -ceq 'dayana.ico')) { continue }
        if (-not $hashes.ContainsKey($name)) { throw "SHA256SUMS no trae la entrada de $name." }
    }
    return $hashes
}

function Assert-FileHash {
    param([string]$Path, [string]$Expected)
    $actual = Get-Sha256Hex $Path
    if ($actual -ine $Expected) {
        throw "El sha256 de $Path no coincide con SHA256SUMS (esperado $Expected, calculado $actual). Paquete corrupto o manipulado: no se instala nada."
    }
}

# Ejecuta "dayana.exe --detect" y devuelve los SID y la RAM ya validados (frontera de confianza: los SID entran en un SDDL).
# Con ProcessStartInfo y sin shell: el `& $Exe` de PowerShell no captura el stderr ni distingue su código de salida de un fallo de arranque.
function Get-DetectedSids {
    param([string]$Exe)
    $psi = New-Object System.Diagnostics.ProcessStartInfo $Exe, '--detect'
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $proc = [System.Diagnostics.Process]::Start($psi)
    # Una sola lectura asíncrona por flujo: leerlos en serie con ReadToEnd puede bloquearse si el hijo llena el otro búfer.
    $readOut = $proc.StandardOutput.ReadToEndAsync()
    $readErr = $proc.StandardError.ReadToEndAsync()
    if (-not $proc.WaitForExit(30000)) {
        try { $proc.Kill() } catch [System.InvalidOperationException] { }   # terminó justo ahora
        throw "dayana.exe --detect no terminó en 30 segundos."
    }
    if ($proc.ExitCode -ne 0) {
        $stderr = ([string]$readErr.Result).Trim()
        if ($stderr) { throw "dayana.exe --detect falló (código $($proc.ExitCode)): $stderr" }
        throw "dayana.exe --detect falló (código $($proc.ExitCode))."
    }
    $values = @{}
    foreach ($line in @(([string]$readOut.Result) -split "`r?`n")) {
        $i = $line.IndexOf('=')
        if ($i -gt 0) { $values[$line.Substring(0, $i)] = $line.Substring($i + 1).Trim() }
    }
    foreach ($key in 'marker_sid', 'user_sid') {
        if (-not $values.ContainsKey($key)) { throw "dayana.exe --detect no dio $key." }
        if ($values[$key] -cnotmatch $SidPattern) { throw "dayana.exe --detect dio un $key que no es un SID válido." }
    }
    if (($values['marker_sid'] -cnotmatch $MarkerPattern) -or ($values['marker_sid'] -ceq $values['user_sid']) -or ($values['marker_sid'] -ceq 'S-1-5-18')) {
        throw 'dayana.exe --detect dio un marker_sid que no es el de la cuenta del marcador (S-1-5-21-…) o que es el del usuario o el de SYSTEM.'
    }
    $current = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    if ($values['user_sid'] -cne $current) {
        throw "El user_sid de dayana.exe ($($values['user_sid'])) no es el del usuario actual ($current)."
    }
    foreach ($key in 'ram_total_mb', 'ram_advice') {
        if (-not $values.ContainsKey($key)) { throw "dayana.exe --detect no dio $key." }
    }
    if ($values['ram_total_mb'] -cnotmatch '^[1-9][0-9]{0,11}\z') { throw 'dayana.exe --detect dio un ram_total_mb que no es un número.' }
    if ($values['ram_advice'] -cnotin 'ok', 'warn4g', 'confirm2g') { throw 'dayana.exe --detect dio un ram_advice que no se conoce.' }
    return [pscustomobject]@{ Marker = $values['marker_sid']; User = $values['user_sid']; RamTotalMb = $values['ram_total_mb']; RamAdvice = $values['ram_advice'] }
}

# Crea la carpeta si falta; si existe, tiene que ser una carpeta real (ni enlace ni unión).
# Devuelve $false solo con -WhatIf cuando la carpeta no existe.
# shortcut: los padres (%ProgramFiles%, LocalAppData, RoamingAppData) no se comprueban; mejorar en W-13b.
function Initialize-DataFolder {
    param([string]$Path)
    $state = Get-FolderState $Path
    if ($state -eq 'Other') {
        throw "$Path no es una carpeta normal (es un archivo, un enlace o una unión). No se toca."
    }
    if ($state -eq 'Folder') { return $true }
    if ($script:Cmdlet.ShouldProcess($Path, 'Crear la carpeta')) {
        [System.IO.Directory]::CreateDirectory($Path) | Out-Null
        return $true
    }
    return $false
}

function Get-CurrentDacl {
    param([string]$Path, [switch]$Registry)
    if ($Registry) {
        $key = Open-HkcuKey $Path 'ReadPermissions'
        if ($null -eq $key) { throw "No existe la clave $Path." }
        try { $sddl = $key.GetAccessControl($script:Access).GetSecurityDescriptorSddlForm($script:Access) } finally { $key.Close() }
    } else {
        $sddl = (Get-Acl -LiteralPath $Path).GetSecurityDescriptorSddlForm($script:Access)
    }
    return (Get-DaclParts $sddl $Path)
}

# Escribe solo la parte Access, con un objeto nuevo que no lleva dueño: Set-Acl escribiría también el
# dueño y falla sin elevar si el dueño es otro (p. ej. el grupo Administradores).
function Write-FolderDacl {
    param([string]$Path, [string]$Sddl)
    $sec = [System.Security.AccessControl.DirectorySecurity]::new()
    $sec.SetSecurityDescriptorSddlForm($Sddl, $script:Access)
    [System.IO.Directory]::SetAccessControl($Path, $sec)
}

# Lo mismo para una clave de HKCU; solo pide READ_CONTROL y WRITE_DAC.
function Write-RegistryDacl {
    param([string]$Path, [string]$Sddl)
    $sec = [System.Security.AccessControl.RegistrySecurity]::new()
    $sec.SetSecurityDescriptorSddlForm($Sddl, $script:Access)
    $key = Open-HkcuKey $Path 'ReadPermissions, ChangePermissions' 'ReadWriteSubTree'
    if ($null -eq $key) { throw "No se pudo abrir la clave $Path para cambiar sus permisos." }
    try { $key.SetAccessControl($sec) } finally { $key.Close() }
}

# DACL protegida y exacta (carpetas privadas). Idempotente: si ya es la deseada, no se toca.
function Set-PrivateDirAcl {
    param([string]$Path, [string]$MarkerSid, [string]$UserSid)
    $sddl = $PrivateDirSddl -f $MarkerSid, $UserSid
    $want = @(ConvertTo-CanonicalAces -Aces (Get-DaclParts $sddl "la que se pide para $Path").Aces)
    $now = Get-CurrentDacl $Path
    if ($now.Flags.Contains('P') -and (($now.Aces -join '') -eq ($want -join ''))) {
        Write-Host "  ${Path}: la DACL ya es la deseada."
        return
    }
    if (-not $script:Cmdlet.ShouldProcess($Path, 'Poner la DACL privada (protegida, con el marcador denegado)')) { return }
    Write-FolderDacl $Path $sddl
    $after = Get-CurrentDacl $Path
    if (-not ($after.Flags.Contains('P') -and (($after.Aces -join '') -eq ($want -join '')))) {
        throw "Tras poner la DACL de $Path, Windows la guardó distinta. Leída: D:$($after.Flags)$($after.Aces -join '') ; pedida: D:P$($want -join '')"
    }
    Write-Host "  ${Path}: DACL privada puesta."
}

# Añade a lo heredado las ACE que falten (denegación primero), sin perder ni duplicar nada.
function Add-AclEntries {
    param([string]$Path, [string[]]$Aces, [switch]$Registry)
    $want = @(ConvertTo-CanonicalAces -Aces $Aces -Registry:$Registry)
    $now = Get-CurrentDacl $Path -Registry:$Registry
    $explicit = @($now.Aces | Where-Object { (($_.Trim('()')) -split ';')[1] -notmatch 'ID' })
    $missing = @($want | Where-Object { $explicit -notcontains $_ })
    if ($missing.Count -eq 0) {
        Write-Host "  ${Path}: las ACE ya están."
        return
    }
    if (-not $script:Cmdlet.ShouldProcess($Path, "Añadir ACE del marcador: $($missing -join '')")) { return }
    # shortcut: las ACE nuevas van delante de las explícitas; con una denegación explícita previa el orden canónico podría
    # romperse (con carpetas y claves nuevas no pasa). Mejorar si hay que tocar DACL ya personalizadas.
    $sddl = 'D:' + $now.Flags + ($missing -join '') + ($now.Aces -join '')
    if ($Registry) { Write-RegistryDacl $Path $sddl } else { Write-FolderDacl $Path $sddl }
    $after = Get-CurrentDacl $Path -Registry:$Registry
    $explicitAfter = @($after.Aces | Where-Object { (($_.Trim('()')) -split ';')[1] -notmatch 'ID' })
    foreach ($ace in $want) {
        if ($explicitAfter -notcontains $ace) {
            throw "Tras tocar la DACL de $Path falta la ACE $ace. Leída: D:$($after.Flags)$($after.Aces -join '')"
        }
    }
    Write-Host "  ${Path}: ACE añadidas."
}

# Lanza la fase 2 con un solo UAC y devuelve su código de salida, o lanza un error si se cancela.
function Invoke-ElevatedPhase {
    param([string]$Mode, [string]$PackageDir, [string]$DayanaSha, [string]$UiSha, [string]$IcoSha, [string]$ComSha, [string]$Stage)
    # Lo primero que hace el proceso elevado: que no se autocarguen módulos de carpetas del usuario.
    # shortcut: PowerShell 5.1 ya leyó PSModulePath al arrancar y Start-Process -Verb RunAs no admite -Environment, así que
    # esto no cubre el arranque; el riesgo es bajo (las funciones propias tienen prioridad y los cmdlets son del módulo integrado). Mejorar si hay otra vía.
    $text = "`$env:PSModulePath = Join-Path `$PSHOME 'Modules'`n`$ErrorActionPreference = 'Stop'`nSet-StrictMode -Version Latest`n"
    foreach ($name in 'Get-InstallDir', 'Test-Elevated', 'Test-IsLink', 'Get-FolderState', 'Get-DaclParts', 'ConvertTo-CanonicalAces', 'Get-Sha256Hex', 'Get-Zips', 'Expand-Zip', 'Invoke-Phase2') {
        $body = (Get-Command -Name $name -CommandType Function).ScriptBlock.ToString()
        # Sin comentarios ni sangrías: la línea de órdenes tiene un tope (ninguna de estas funciones usa here-strings).
        # Los tipos van sin el «System.» inicial ([System.IO.File] -> [IO.File]): PowerShell lo resuelve igual y acorta el texto.
        $body = $body -replace '(?m)^[ \t]*#[^\r\n]*\r?\n', '' -replace '(?m)^[ \t]+', '' -replace '\[System\.', '['
        $text += "function $name {`n$body`n}`n"
    }
    # Todos los argumentos van en base64: el texto de la llamada solo lleva [A-Za-z0-9+/=].
    $text += '$r = @(Invoke-Phase2' + " -ModeB64 '$(ConvertTo-Base64 $Mode)'" + " -PackageDirB64 '$(ConvertTo-Base64 $PackageDir)'" +
        " -DayanaShaB64 '$(ConvertTo-Base64 $DayanaSha)'" + " -UiShaB64 '$(ConvertTo-Base64 $UiSha)'" + " -IcoShaB64 '$(ConvertTo-Base64 $IcoSha)'" + " -ComShaB64 '$(ConvertTo-Base64 $ComSha)'" + " -StageB64 '$(ConvertTo-Base64 $Stage)'" + ")`nexit ([int]`$r[-1])`n"
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($text))
    # Medido en el PC: 24 304 caracteres de argumentos funcionan y 37 104 fallan (límite de la línea de órdenes de Windows).
    if ($encoded.Length -gt 30000) {
        throw 'La parte de administrador ha crecido más de lo que admite la línea de órdenes de Windows (unos 32 000 caracteres). Hay que acortar las funciones que se copian a la fase 2.'
    }
    # Sin variables de entorno: un proceso del usuario podría haber cambiado %SystemRoot%.
    $powershell = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
    try {
        $proc = Start-Process -FilePath $powershell -Verb RunAs -Wait -PassThru -WindowStyle Hidden `
            -ArgumentList '-NoProfile', '-NonInteractive', '-EncodedCommand', $encoded
    } catch {
        for ($e = $_.Exception; $null -ne $e; $e = $e.InnerException) {
            if (($e -is [System.ComponentModel.Win32Exception]) -and ($e.NativeErrorCode -eq 1223)) {
                throw 'Se canceló la petición de administrador (UAC). No se instaló nada en Program Files.'
            }
        }
        throw "No se pudo pedir la elevación: $($_.Exception.Message)"
    }
    if ($null -eq $proc.ExitCode) { throw 'No se pudo leer el resultado de la parte de administrador.' }
    return [int]$proc.ExitCode
}

function Get-Phase2Message {
    param([int]$Code)
    $messages = @{
        10 = 'la parte de administrador no se ejecutó elevada.'
        11 = 'la carpeta de Program Files\Dayana es un enlace o no es una carpeta; no se toca.'
        12 = 'no se pudo poner el dueño o la ACL de Program Files\Dayana (solo administradores).'
        13 = 'no se pudo copiar el paquete a Program Files\Dayana.'
        14 = 'el sha256 de la copia no coincide con SHA256SUMS; se borraron las copias y no se tocó lo que hubiera instalado.'
        15 = 'no se pudo sustituir los programas: cierra Dayana y repite la instalación.'
        16 = 'no se pudo borrar Program Files\Dayana: cierra Dayana y repite.'
        17 = 'argumentos o paquete no válidos (el paquete tiene que estar en una carpeta normal con letra de unidad, sin enlaces ni archivos "en la nube" sin descargar: cópialo, por ejemplo, a C:\Dayana-paquete).'
        18 = 'un binario de terceros no coincide con su sha256; no se tocó lo que hubiera instalado. Borra %LOCALAPPDATA%\Dayana-descargas y repite.'
        20 = 'error inesperado en la parte de administrador.'
    }
    if ($messages.ContainsKey($Code)) { return $messages[$Code] }
    return "código de salida desconocido ($Code)."
}

# La causa que dejó la fase 2 en Program Files\Dayana\install-error.txt, si hay (códigos 12, 13, 15, 16 y 20).
function Get-Phase2Detail {
    param([int]$Code, [string]$Stage = '')
    if ($Code -eq 18) {
        # El código no dice qué zip fue: se miran los de la carpeta de descargas que no coinciden con su sha256.
        $bad = @(foreach ($p in Get-Zips) {
            $zip = Join-Path $Stage $p.Zip
            if ((Test-Path -LiteralPath $zip) -and -not (Test-FileSha $zip $p.Sha)) { $p.Zip }
        })
        if ($bad.Count -gt 0) { return " Zip que no coincide: $($bad -join ', ')." }
        return ' Los zip de la carpeta de descargas coinciden: lo que falló fue la copia a Program Files; repite.'
    }
    if ($Code -notin 12, 13, 15, 16, 20) { return '' }
    $file = Join-Path (Get-InstallDir) 'install-error.txt'
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { return '' }
    try {
        $raw = Get-Content -LiteralPath $file -Raw -Encoding UTF8
    } catch {
        return " (no se pudo leer el detalle en $file)"
    }
    if ([string]::IsNullOrWhiteSpace($raw)) { return '' }
    # Sin caracteres de control: la causa puede traer partes de rutas que controla quien preparó el paquete.
    $text = ($raw -replace '[\x00-\x08\x0B-\x1F\x7F]', '').Trim()
    if ($text.Length -gt 500) { $text = $text.Substring(0, 500) }
    return " Detalle: $text"
}

function Invoke-Phase2OrReport {
    param([string]$Mode, [string]$PackageDir, [string]$DayanaSha, [string]$UiSha, [string]$IcoSha, [string]$ComSha, [string]$Stage)
    $target = Get-InstallDir
    $action = 'Pedir permiso de administrador (UAC) y ' + $(if ($Mode -eq 'install') { 'instalar' } else { 'desinstalar' })
    if (-not $script:Cmdlet.ShouldProcess($target, $action)) { return $false }
    $code = Invoke-ElevatedPhase -Mode $Mode -PackageDir $PackageDir -DayanaSha $DayanaSha -UiSha $UiSha -IcoSha $IcoSha -ComSha $ComSha -Stage $Stage
    if ($code -ne 0) { throw ('Falló la parte de administrador: ' + (Get-Phase2Message $code) + (Get-Phase2Detail $code $Stage)) }
    return $true
}

# ---------------------------------------------------------------------------------------------
# Preguntas de CC-05 (todas en la fase 1, antes de cambiar nada y de pedir el UAC)
# ---------------------------------------------------------------------------------------------

function Assert-Interactive {
    if (-not [Environment]::UserInteractive -or [Console]::IsInputRedirected) {
        throw 'Este script hace preguntas y necesita una consola interactiva (con la entrada sin redirigir). No se cambió nada; con -WhatIf se ve qué se preguntaría.'
    }
}

# Pregunta hasta que $IsValid ({ param($v) ... } con la respuesta ya recortada) la acepte, como mucho 3 veces; Enter toma $Default.
function Read-Answer {
    param([string]$Prompt, [string]$Default, [scriptblock]$IsValid, [string]$Hint)
    Assert-Interactive
    $label = $Prompt
    if ($Default) { $label = "$Prompt [$Default]" }
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        $answer = ([string](Read-Host $label)).Trim()
        if (($answer -eq '') -and $Default) { $answer = $Default }
        if (& $IsValid $answer) { return $answer }
        Write-Host "  No vale: $Hint"
    }
    throw "No hubo una respuesta válida a «$Prompt» tras 3 intentos. No se cambió nada."
}

function Read-YesNo {
    param([string]$Prompt, [bool]$DefaultYes)
    $hint = '[s/N]'
    if ($DefaultYes) { $hint = '[S/n]' }
    $answer = Read-Answer "$Prompt $hint" '' { param($v) $v -match '^(s|si|sí|y|yes|n|no)?\z' } 'responde s o n.'
    if ($answer -eq '') { return $DefaultYes }
    return ($answer -match '^(s|si|sí|y|yes)\z')
}

# La clave de un SecureString como bytes ASCII, leída del BSTR carácter a carácter para que no exista un
# string de .NET con ella. $null si está vacía o tiene algo que no admite secrets::is_valid_key (A-Za-z0-9 . _ ~ + / = -).
function ConvertTo-KeyBytes {
    param([System.Security.SecureString]$Secure)
    $length = $Secure.Length
    if ($length -eq 0) { return $null }
    $bytes = New-Object byte[] $length
    $bstr = [System.Runtime.InteropServices.Marshal]::SecureStringToBSTR($Secure)
    try {
        for ($i = 0; $i -lt $length; $i++) {
            $c = [int][System.Runtime.InteropServices.Marshal]::ReadInt16($bstr, 2 * $i)
            $ok = (($c -ge 48) -and ($c -le 57)) -or (($c -ge 65) -and ($c -le 90)) -or (($c -ge 97) -and ($c -le 122)) -or ($c -in 43, 45, 46, 47, 61, 95, 126)
            if (-not $ok) {
                [Array]::Clear($bytes, 0, $length)
                return $null
            }
            $bytes[$i] = [byte]$c
        }
    } finally { [System.Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr) }
    return , $bytes
}

# Pide una clave sin eco; como mucho 3 intentos. Devuelve el SecureString, que no se vuelve a convertir hasta enviarlo,
# o $null si se pulsa Enter sin escribir nada (ahora no: la clave se pone después en Ajustes).
function Read-ApiKey {
    param([string]$Name)
    Assert-Interactive
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        $secure = Read-Host -Prompt "Clave de $Name (no se muestra; Enter sin escribir = ahora no, la pones en Ajustes)" -AsSecureString
        if ($secure.Length -eq 0) {
            $secure.Dispose()
            Write-Host "  Sin clave de $Name por ahora: ponla en Ajustes."
            return $null
        }
        $bytes = ConvertTo-KeyBytes $secure
        if ($null -ne $bytes) {
            [Array]::Clear($bytes, 0, $bytes.Length)
            return $secure
        }
        $secure.Dispose()
        Write-Host '  La clave tiene caracteres que no admite (solo letras, números y . _ ~ + / = -).'
    }
    throw "La clave de $Name no es válida tras 3 intentos. No se cambió nada."
}

# Con poca RAM avisa; por debajo de 2 GB pide confirmar (con -WhatIf solo informa).
function Confirm-Ram {
    param($Detected)
    $mb = $Detected.RamTotalMb
    if ($Detected.RamAdvice -ceq 'warn4g') {
        Write-Host "Aviso: este equipo tiene $mb MB de RAM (menos de 4 GB). Dayana funciona, pero la voz local puede ir lenta."
    } elseif ($Detected.RamAdvice -ceq 'confirm2g') {
        Write-Host "Aviso: este equipo tiene solo $mb MB de RAM (menos de 2 GB): Dayana puede no funcionar bien."
        if ($WhatIfPreference) {
            Write-Host '  (Una instalación real preguntaría si se sigue.)'
        } elseif (-not (Read-YesNo '¿Instalar de todas formas?' $false)) {
            throw 'Instalación cancelada por la RAM. No se cambió nada.'
        }
    }
}

# Todas las respuestas de la instalación. Con config.toml ya hecho no pregunta nada de la configuración (CC-12.5);
# con secrets.bin ya hecho no pide claves. Con -WhatIf no pregunta: solo dice qué preguntaría.
function Get-InstallAnswers {
    param($Detected, $Roots)
    $configured = Test-PathPresent (Join-Path (Join-Path $Roots.Roaming 'Dayana') 'config.toml')
    $hasKeys = Test-PathPresent (Join-Path (Join-Path $Roots.Local 'Dayana') 'secrets.bin')
    $answers = [pscustomobject]@{ ConfigText = $null; ApiKeys = @(); SkippedKeys = @(); Autostart = $true }
    if ($configured) {
        Write-Host 'Ya está configurada: ajústala en Ajustes.'
        if (-not $hasKeys) { Write-Host '  Faltan las claves de API: ponlas también en Ajustes.' }
        # Se mantiene como esté: si ya arrancaba con la sesión se refresca el valor Run; si no, no se crea.
        $answers.Autostart = ($null -ne (Get-RegistryValue $RunKey 'Dayana'))
        if (-not $answers.Autostart) { Write-Host '  No arranca con la sesión; actívalo en Ajustes.' }
        return $answers
    }
    if ($WhatIfPreference) {
        Write-Host 'Una instalación real preguntaría: 3 proveedores y sus modelos, el Whisper, las claves (sin eco) y si arrancar con la sesión.'
        return $answers
    }
    if ($hasKeys) { Write-Host 'Ya hay un archivo de claves (de una instalación anterior): no se vuelven a pedir. Si falta alguna, ponla en Ajustes.' }
    Write-Host 'Preguntas de la instalación (Enter acepta lo que va entre corchetes):'
    $chosen = @()
    $lines = @()
    $vertexLines = @()
    for ($i = 0; $i -lt 3; $i++) {
        $taken = $chosen
        # El primero de los recomendados que no esté ya elegido.
        $defaultKind = @($DefaultProviders | Where-Object { $taken -cnotcontains $_ })[0]
        $kind = Read-Answer "Proveedor de IA n.º $($i + 1), por orden de prioridad ($($ProviderKinds -join ', '))" $defaultKind {
            param($v) ($ProviderKinds -ccontains $v) -and ($taken -cnotcontains $v)
        } 'tiene que ser uno de la lista y distinto de los ya elegidos.'
        $default = ''
        if ($DefaultModels.ContainsKey($kind)) { $default = $DefaultModels[$kind] }
        $model = Read-Answer "Modelo de $kind" $default { param($v) $v -cmatch '^[A-Za-z0-9._:/@-]{1,200}\z' } 'solo letras, números y . _ : / @ - (hasta 200).'
        $lines += "provider=$kind $model"
        $chosen += $kind
        if ($kind -ceq 'vertex') {
            # La misma regla que check_vertex_chars: van en la URL de Vertex.
            Write-Host '  El ID del proyecto sale en la consola de Google Cloud (console.cloud.google.com), en el selector de proyectos de la barra superior, columna «ID» (no es el nombre ni el número). Tienes 3 intentos; si aún no lo tienes, no se cambia nada y repites luego.'
            $project = Read-Answer 'Proyecto de Google Cloud para Vertex' '' { param($v) $v -cmatch '^[a-z0-9][a-z0-9.:-]{0,99}\z' } 'minúsculas, números y . : - (empieza por letra o número).'
            $location = Read-Answer 'Región de Vertex' 'global' { param($v) $v -cmatch '^[a-z0-9][a-z0-9-]{0,99}\z' } 'minúsculas, números y - (empieza por letra o número).'
            $vertexLines = @("vertex_project=$project", "vertex_location=$location")
        }
    }
    $stt = Read-Answer "Whisper, el que transcribe tus órdenes ($($SttChoices -join ', '))" $DefaultStt { param($v) $SttChoices -ccontains $v } 'elige uno de la lista.'
    if ($stt -cne 'local') {
        Write-Host "  Aviso: con '$stt' el audio de tus órdenes (solo lo que grabas después de decir «Dayana») sale del PC hacia ese servicio. La palabra de activación se detecta siempre en local."
    }
    if (-not $hasKeys) {
        $names = @($chosen)
        if (($stt -cne 'local') -and ($names -cnotcontains $stt)) { $names += $stt }
        Write-Host 'Claves de API (no se muestran, no van a ningún archivo y las cifra Dayana):'
        foreach ($name in $names) {
            $secure = Read-ApiKey $name
            if ($null -eq $secure) { $answers.SkippedKeys += $name } else { $answers.ApiKeys += [pscustomobject]@{ Name = $name; Secure = $secure } }
        }
    }
    $answers.Autostart = Read-YesNo '¿Arrancar Dayana al iniciar sesión?' $true
    $answers.ConfigText = (@($lines) + @($vertexLines) + @("stt=$stt", "ram_total_mb=$($Detected.RamTotalMb)")) -join "`n"
    return $answers
}

# ---------------------------------------------------------------------------------------------
# Guardar las claves y la configuración con dayana.exe (por stdin)
# ---------------------------------------------------------------------------------------------

# Lanza $Exe con $Arguments, le escribe $Data y un salto de línea por stdin como bytes (sin la codificación de la
# consola ni BOM) y devuelve su código de salida. Si no termina en 30 s mata ESE proceso y falla. El stderr se
# recoge para poder mostrarlo con el error, sin repetir los datos que viajaron por stdin.
function Invoke-DayanaStdin {
    param([string]$Exe, [string]$Arguments, [byte[]]$Data)
    $psi = New-Object System.Diagnostics.ProcessStartInfo $Exe, $Arguments
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    # Una carpeta que no controla quien lanzó el instalador: el hijo no hereda la carpeta de trabajo del paquete.
    $psi.WorkingDirectory = [Environment]::SystemDirectory
    # Sin Dispose() del proceso: cerraría el StreamWriter de StandardInput, que con una consola UTF-8 escribiría un BOM.
    # Aun así el BOM puede llegar al hijo (comprobado en el PC): lo quita dayana (setup::strip_bom).
    $proc = [System.Diagnostics.Process]::Start($psi)
    # Se lee el stderr en paralelo: si el hijo llena su búfer mientras se escribe el stdin, no se bloquea.
    $stdin = $proc.StandardInput.BaseStream
    $readErr = $proc.StandardError.ReadToEndAsync()
    try {
        $stdin.Write($Data, 0, $Data.Length)
        $stdin.WriteByte(10)
        $stdin.Flush()
    } catch [System.IO.IOException] {
        # El hijo cerró la entrada antes de leer (salió con error): el código de salida dice por qué.
    } finally { $stdin.Close() }
    if (-not $proc.WaitForExit(30000)) {
        try { $proc.Kill() } catch [System.InvalidOperationException] { }   # terminó justo ahora
        throw "$Arguments no terminó en 30 segundos."
    }
    $script:LastDayanaStderr = ([string]$readErr.Result).Trim()
    return [int]$proc.ExitCode
}

# Primero las claves y al final la configuración, que es la marca de «ya configurada». Con -WhatIf solo informa.
function Save-InstallAnswers {
    param($Answers, [string]$Exe)
    if (($Answers.ApiKeys.Count -eq 0) -and ($null -eq $Answers.ConfigText)) { return }
    if (-not $script:Cmdlet.ShouldProcess($Exe, 'Guardar las claves (--set-key) y la configuración inicial (--init-config)')) { return }
    foreach ($entry in $Answers.ApiKeys) {
        $bytes = ConvertTo-KeyBytes $entry.Secure
        if ($null -eq $bytes) { throw "La clave de $($entry.Name) ya no es válida." }
        try { $code = Invoke-DayanaStdin $Exe "--set-key $($entry.Name)" $bytes } finally { [Array]::Clear($bytes, 0, $bytes.Length) }
        $entry.Secure.Dispose()
        if ($code -eq 4) { throw "Dayana no aceptó la clave de $($entry.Name) (no es válida). $script:LastDayanaStderr" }
        if ($code -ne 0) { throw "dayana.exe --set-key $($entry.Name) falló (código $code). $script:LastDayanaStderr" }
        Write-Host "  Clave de $($entry.Name) guardada."
    }
    if ($null -ne $Answers.ConfigText) {
        $code = Invoke-DayanaStdin $Exe '--init-config' ([Text.Encoding]::ASCII.GetBytes($Answers.ConfigText))
        if ($code -eq 3) { Write-Host '  La configuración ya existía: no se toca.' }
        elseif ($code -eq 4) { throw "dayana.exe --init-config no aceptó las respuestas (es un fallo del instalador, no tuyo). $script:LastDayanaStderr" }
        elseif ($code -ne 0) { throw "dayana.exe --init-config falló (código $code). $script:LastDayanaStderr" }
        else { Write-Host '  Configuración guardada.' }
    }
    if ($Answers.SkippedKeys.Count -gt 0) { Write-Host "  Sin clave por ahora: $($Answers.SkippedKeys -join ', '). Ponla en Ajustes." }
}

# ---------------------------------------------------------------------------------------------
# Descargas de terceros y modelos (W-13b-2)
# ---------------------------------------------------------------------------------------------

# $true si $Path es un archivo normal (no un enlace) con ese sha256.
function Test-FileSha {
    param([string]$Path, [string]$Sha)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf) -or (Test-IsLink $Path)) { return $false }
    return ((Get-Sha256Hex $Path) -ieq $Sha)
}

# $true si en la carpeta de binarios $Root están todos los archivos fijados de ese zip.
# shortcut: el contenido de espeak-ng-data no se vuelve a comprobar (la carpeta se pone entera, de un zip verificado).
function Test-ThirdParty {
    param([string]$Root, $Pkg)
    $source = $ZipSources[$Pkg.Zip]
    $dir = $Root
    if ($Pkg.Dir) { $dir = Join-Path $Root $Pkg.Dir }
    if ((Get-FolderState $dir) -ne 'Folder') { return $false }
    if ($source.Need -and -not (Test-Path -LiteralPath (Join-Path $dir $source.Need) -PathType Container)) { return $false }
    foreach ($line in $source.Files) {
        $name, $sha = $line -split ' '
        if (-not (Test-FileSha (Join-Path $dir $name) $sha)) { return $false }
    }
    # Un instalador viejo dejó el zip entero (p. ej. llama.dll) y la voz rechaza lo que no está fijado: con sobrantes
    # cuenta como no instalada y la fase 2 cambia la carpeta entera. Piper extrae todo el zip: solo vigila DLL sueltas.
    if ($Pkg.Dir) {
        $entries = [System.IO.Directory]::GetFileSystemEntries($dir)
        $known = @($source.Files | ForEach-Object { ($_ -split ' ')[0] })
        foreach ($entry in $entries) {
            $leaf = [System.IO.Path]::GetFileName($entry)
            if ($known -contains $leaf) { continue }
            if (-not $source.Need -or $leaf -like '*.dll') { return $false }
        }
    }
    return $true
}

# Baja $Url al archivo nuevo $Path por HTTPS con TLS 1.2, sin pasar de $Size bytes (con -AtMost, $Size es solo el tope).
# Con $HostPattern, el servidor final tras las redirecciones tiene que casar con él.
function Receive-File {
    param([string]$Url, [string]$Path, [long]$Size, [string]$HostPattern = '', [switch]$AtMost)
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $request = [System.Net.WebRequest]::Create($Url)
    $request.UserAgent = 'Dayana-installer'
    $request.Timeout = 60000
    $request.ReadWriteTimeout = 60000
    if ($script:DownloadClock.Elapsed.TotalMinutes -gt $DownloadLimitMinutes) { throw "se pasó el plazo total de descarga ($DownloadLimitMinutes min)." }
    $response = $request.GetResponse()
    try {
        if ($response.ResponseUri.Scheme -cne 'https') { throw 'el servidor redirigió fuera de HTTPS.' }
        if ($HostPattern -and ($response.ResponseUri.Host -cnotmatch $HostPattern)) { throw "el servidor redirigió a un host no permitido ($($response.ResponseUri.Host))." }
        $source = $response.GetResponseStream()
        $target = [System.IO.File]::Open($Path, [System.IO.FileMode]::CreateNew, [System.IO.FileAccess]::Write)
        try {
            $buffer = New-Object byte[] 1048576
            $total = [long]0
            while (($read = $source.Read($buffer, 0, $buffer.Length)) -gt 0) {
                $total += $read
                if ($script:DownloadClock.Elapsed.TotalMinutes -gt $DownloadLimitMinutes) { throw "se pasó el plazo total de descarga ($DownloadLimitMinutes min)." }
                if ($total -gt $Size) { throw "la descarga pasa del tamaño fijado ($Size bytes)." }
                $target.Write($buffer, 0, $read)
            }
            if (-not $AtMost -and ($total -ne $Size)) { throw "la descarga quedó en $total de $Size bytes." }
        } finally { $target.Dispose() }
    } finally { $response.Close() }
}

# Deja en $Path el archivo con ese tamaño y sha256: un intento y 3 reintentos. Nunca deja un archivo a medias.
function Save-Download {
    param([string]$Url, [string]$Path, [long]$Size, [string]$Sha)
    if (Test-FileSha $Path $Sha) {
        Write-Host "  $(Split-Path -Leaf $Path): ya estaba descargado."
        return
    }
    Write-Host ('  Descargando {0} ({1:N0} MB)...' -f (Split-Path -Leaf $Path), ($Size / 1MB))
    $part = "$Path.part"
    for ($attempt = 1; $attempt -le 4; $attempt++) {
        if ($script:DownloadClock.Elapsed.TotalMinutes -gt $DownloadLimitMinutes) {
            throw "Se pasó el plazo total de descarga ($DownloadLimitMinutes min). Vuelve a ejecutar install.ps1: lo ya descargado no se vuelve a bajar."
        }
        try {
            [System.IO.File]::Delete($part)
            Receive-File $Url $part $Size
            if ((Get-Sha256Hex $part) -ine $Sha) { throw 'el sha256 no coincide.' }
            [System.IO.File]::Delete($Path)
            [System.IO.File]::Move($part, $Path)
            return
        } catch {
            $cause = $_.Exception.Message
            Write-Host "  Intento $attempt de 4 fallido: $cause"
        } finally {
            try { [System.IO.File]::Delete($part) } catch { Write-Host "  Aviso: no se pudo borrar $part ($($_.Exception.Message)). Bórralo a mano si estorba." }
        }
        if ($attempt -lt 4) { Start-Sleep -Seconds (3 * $attempt) }
    }
    throw "No se pudo descargar $Url ($cause) No se instaló nada. Revisa la conexión y vuelve a ejecutar: powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 (lo ya descargado no se vuelve a bajar)."
}

# Baja a $Stage lo que no esté ya instalado e igual. Con -WhatIf solo dice qué bajaría.
function Save-Downloads {
    param([string]$Stage, [string]$ModelsDir, [string[]]$StageAces)
    $installDir = Get-InstallDir
    $needed = @()
    foreach ($p in Get-Zips) {
        if (Test-ThirdParty $installDir $p) { continue }
        $z = $ZipSources[$p.Zip]
        $needed += @{ Name = $p.Zip; Size = $z.Size; Sha = $p.Sha; Url = $z.Url }
    }
    $needed += @($Models | Where-Object { -not (Test-FileSha (Join-Path $ModelsDir $_.Name) $_.Sha) })
    if ($needed.Count -eq 0) {
        Write-Host '  Ya está todo: no se descarga nada.'
        return
    }
    # La carpeta de descargas tampoco la puede escribir el marcador.
    if (Initialize-DataFolder $Stage) { Add-AclEntries -Path $Stage -Aces $StageAces }
    $script:DownloadClock.Restart()
    foreach ($d in $needed) {
        if (-not $script:Cmdlet.ShouldProcess($d.Url, ('Descargar {0} ({1:N0} MB)' -f $d.Name, ($d.Size / 1MB)))) { continue }
        Save-Download $d.Url (Join-Path $Stage $d.Name) $d.Size $d.Sha
    }
}

# La versión del Visual C++ Redistributable 2015-2022 (x64) instalado, o $null si falta (clave del registro o alguna de las 5 DLL).
function Get-VcRedistVersion {
    $key = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\X64')
    if ($null -eq $key) { return $null }
    try {
        if (($key.GetValue('Installed') -ne 1) -or ([int]$key.GetValue('Major') -lt 14)) { return $null }
        $version = '{0}.{1}.{2}' -f $key.GetValue('Major'), $key.GetValue('Minor'), $key.GetValue('Bld')
    } finally { $key.Close() }
    foreach ($dll in $VcRedistDlls) {
        if (-not (Test-PathPresent (Join-Path ([Environment]::SystemDirectory) $dll))) { return $null }
    }
    return $version
}

# Falla cerrado: sin firma válida de Microsoft no se ejecuta lo descargado.
function Assert-MicrosoftSigned {
    param([string]$Path)
    $sig = Get-AuthenticodeSignature -LiteralPath $Path
    if (($sig.Status -ne 'Valid') -or ($null -eq $sig.SignerCertificate) -or ($sig.SignerCertificate.Subject -cnotmatch '(^|, )O=Microsoft Corporation(,|\z)')) {
        throw "Lo descargado no tiene una firma válida de Microsoft Corporation (estado: $($sig.Status)). Se borra y no se instala nada."
    }
}

# Si falta el VC++ Redistributable, lo dice, pide permiso, lo baja de Microsoft, comprueba su firma e instala tras el UAC.
# Con -WhatIf solo lo dice: no pregunta, no descarga y no instala.
function Install-VcRedist {
    param([string]$Stage, [string[]]$StageAces)
    $found = Get-VcRedistVersion
    if ($null -ne $found) {
        Write-Host "  VC++ Redistributable: ya instalado (v$found)."
        return
    }
    Write-Host '  Falta el Visual C++ Redistributable 2015-2022 (x64), que necesitan Whisper, Piper y ONNX Runtime (sin él la voz falla).'
    if ($WhatIfPreference) {
        Write-Host "  Instalaría VC++ Redistributable (se bajaría de $VcRedistUrl y se comprobaría su firma de Microsoft)."
        return
    }
    if (-not (Read-YesNo "¿Descargar de Microsoft ($VcRedistUrl) e instalar el Visual C++ Redistributable 2015-2022 (x64)?" $true)) {
        Write-Host '  No se instala el VC++ Redistributable: la voz no funcionará hasta que lo instales.'
        return
    }
    if (Initialize-DataFolder $Stage) { Add-AclEntries -Path $Stage -Aces $StageAces }
    $file = Join-Path $Stage 'vc_redist.x64.exe'
    $script:DownloadClock.Restart()
    $lock = $null
    try {
        [System.IO.File]::Delete($file)
        Write-Host '  Descargando vc_redist.x64.exe de Microsoft...'
        Receive-File $VcRedistUrl $file $VcRedistMaxBytes -AtMost -HostPattern $MicrosoftHostPattern
        # Abierto sin compartir escritura ni borrado hasta que termine la instalación: nadie puede cambiar lo ya verificado antes del UAC.
        $lock = [System.IO.File]::Open($file, 'Open', 'Read', 'Read')
        Assert-MicrosoftSigned $file
        Write-Host '  Instalando (pide permiso de administrador)...'
        try {
            $proc = Start-Process -FilePath $file -ArgumentList '/install', '/quiet', '/norestart' -Verb RunAs -Wait -PassThru
        } catch {
            for ($e = $_.Exception; $null -ne $e; $e = $e.InnerException) {
                if (($e -is [System.ComponentModel.Win32Exception]) -and ($e.NativeErrorCode -eq 1223)) {
                    throw 'Se canceló la petición de administrador (UAC) del VC++ Redistributable. No se instaló.'
                }
            }
            throw "No se pudo lanzar el instalador del VC++ Redistributable: $($_.Exception.Message)"
        }
        $code = [int]$proc.ExitCode
        if ($code -eq 3010) { Write-Host '  VC++ Redistributable instalado, pero Windows pide reiniciar para terminar (no se reinicia solo).' }
        elseif (($code -eq 0) -or ($code -eq 1638)) { Write-Host '  VC++ Redistributable instalado.' }
        else { throw "El instalador del VC++ Redistributable falló (código $code)." }
    } finally {
        if ($null -ne $lock) { $lock.Dispose() }
        try { [System.IO.File]::Delete($file) } catch { Write-Host "  Aviso: no se pudo borrar $file ($($_.Exception.Message)). Bórralo a mano si estorba." }
    }
}

# Copia los modelos a su carpeta: la copia nueva hereda sus permisos y se verifica antes de darle el nombre.
function Install-Models {
    param([string]$Stage, [string]$ModelsDir)
    foreach ($m in $Models) {
        $target = Join-Path $ModelsDir $m.Name
        if (Test-FileSha $target $m.Sha) {
            Write-Host "  $($m.Name): ya está."
            continue
        }
        if (-not $script:Cmdlet.ShouldProcess($target, 'Copiar el modelo y verificar su sha256')) { continue }
        $new = "$target.new"
        try {
            [System.IO.File]::Delete($new)
            [System.IO.File]::Copy((Join-Path $Stage $m.Name), $new)
            if (-not (Test-FileSha $new $m.Sha)) { throw "El sha256 de la copia de $($m.Name) no coincide. Borra $Stage y repite." }
            [System.IO.File]::Delete($target)
            [System.IO.File]::Move($new, $target)
        } catch {
            throw "No se pudo instalar $($m.Name): $($_.Exception.Message) Cierra lo que use el archivo (Dayana, el Explorador) y repite install.ps1; lo ya descargado no se vuelve a bajar."
        } finally {
            try { [System.IO.File]::Delete($new) } catch { Write-Host "  Aviso: no se pudo borrar $new ($($_.Exception.Message)). Bórralo a mano si estorba." }
        }
        Write-Host "  $($m.Name): instalado."
    }
}

# La voz solo acepta una carpeta de modelos del propio usuario: una creada elevado (dueño Administradores) no vale.
function Assert-OwnedByUser {
    param([string]$Path, [string]$UserSid)
    if ((Get-FolderState $Path) -ne 'Folder') { return }
    $owner = (Get-Acl -LiteralPath $Path).GetOwner([System.Security.Principal.SecurityIdentifier]).Value
    if ($owner -ne $UserSid) {
        throw "$Path no es de tu usuario (su dueño es $owner) y la voz no la aceptaría. Cambia su dueño o bórrala y repite. No se cambió nada."
    }
}

# ---------------------------------------------------------------------------------------------
# Desinstalación completa
# ---------------------------------------------------------------------------------------------

# Las ACE que la instalación pone en HKCU\Environment y en la clave Run: la denegación al marcador y la de OW.
function Get-KeyAces {
    param([string]$MarkerSid)
    return @(('(D;CI;0x000D0006;;;{0})' -f $MarkerSid), '(A;CI;RC;;;OW)')
}

# Los procesos de Dayana en marcha, por la ruta exacta de su exe. Los que no dejan leer su ruta (otro usuario o elevados)
# cuentan como en marcha: se falla cerrado, porque un exe abierto impide sustituirlo y borrarlo.
function Get-RunningDayana {
    $exes = @('dayana.exe', 'dayana-win-ui.exe' | ForEach-Object { Join-Path (Get-InstallDir) $_ })
    return @(Get-Process -Name 'dayana', 'dayana-win-ui' -ErrorAction SilentlyContinue | Where-Object { ($null -eq $_.Path) -or ($exes -contains $_.Path) })
}

# Se niega si Dayana está abierta, antes de cambiar nada; con -WhatIf solo avisa.
function Assert-DayanaClosed {
    param([string]$Action)
    if (@(Get-RunningDayana).Count -eq 0) { return }
    if (-not $WhatIfPreference) { throw "Cierra Dayana antes de $Action (hay procesos en marcha). No se cambió nada." }
    Write-Host "Aviso: Dayana está en marcha; una operación real se negaría hasta que la cierres."
}

# Quita de una clave de HKCU solo las ACE canónicas que puso la instalación; el resto de la DACL se queda como está.
function Remove-RegistryAces {
    param([string]$Path, [string[]]$Aces)
    $want = @(ConvertTo-CanonicalAces -Aces $Aces -Registry)
    $now = Get-CurrentDacl $Path -Registry
    if (@($now.Aces | Where-Object { $want -contains $_ }).Count -eq 0) {
        Write-Host "  ${Path}: no hay ACE nuestras."
        return
    }
    $rest = @($now.Aces | Where-Object { $want -notcontains $_ })
    if ($rest.Count -eq 0) {
        Write-Host "  Aviso: quitar las ACE de $Path dejaría la DACL vacía: no se toca y sigue la desinstalación."
        return
    }
    if (-not $script:Cmdlet.ShouldProcess($Path, 'Quitar las ACE del marcador')) { return }
    Write-RegistryDacl $Path ('D:' + $now.Flags + ($rest -join ''))
    $after = Get-CurrentDacl $Path -Registry
    if (@($after.Aces | Where-Object { $want -contains $_ }).Count -gt 0) {
        throw "Tras tocar la DACL de $Path siguen nuestras ACE. Leída: D:$($after.Flags)$($after.Aces -join '')"
    }
    Write-Host "  ${Path}: ACE quitadas."
}

# Borra una carpeta sin seguir enlaces: un enlace o una unión se quita sin entrar (Remove-Item -Recurse de 5.1 entra en las uniones).
# shortcut: rutas de más de 260 caracteres sin soporte y sin cerrar la carrera entre mirar y borrar; mejorar si hace falta.
function Remove-TreeNoFollow {
    param([string]$Path)
    foreach ($entry in [System.IO.Directory]::GetFileSystemEntries($Path)) {
        $attr = [int][System.IO.File]::GetAttributes($entry)
        $isDir = (($attr -band [int][System.IO.FileAttributes]::Directory) -ne 0)
        $isLink = (($attr -band [int][System.IO.FileAttributes]::ReparsePoint) -ne 0)
        if ($isDir -and -not $isLink) {
            Remove-TreeNoFollow $entry
            continue
        }
        if (($attr -band [int][System.IO.FileAttributes]::ReadOnly) -ne 0) { [System.IO.File]::SetAttributes($entry, [System.IO.FileAttributes]::Normal) }
        if ($isDir) { [System.IO.Directory]::Delete($entry) } else { [System.IO.File]::Delete($entry) }
    }
    # Una carpeta de solo lectura tampoco se borra.
    if (([int][System.IO.File]::GetAttributes($Path) -band [int][System.IO.FileAttributes]::ReadOnly) -ne 0) { [System.IO.File]::SetAttributes($Path, [System.IO.FileAttributes]::Normal) }
    [System.IO.Directory]::Delete($Path)
}

function Remove-DataFolder {
    param([string]$Path)
    $state = Get-FolderState $Path
    if ($state -eq 'Missing') { return }
    if ($state -eq 'Other') {
        Write-Host "  ${Path}: no es una carpeta normal (archivo, enlace o unión): no se toca."
        return
    }
    if ($script:Cmdlet.ShouldProcess($Path, 'Borrar la carpeta y todo lo que hay dentro (sin seguir enlaces)')) {
        try { Remove-TreeNoFollow $Path } catch {
            throw "No se pudo borrar $Path del todo ($($_.Exception.Message)). Cierra lo que lo use (Dayana, el Explorador) y repite la orden."
        }
        Write-Host "  ${Path}: borrada."
    }
}

# ---------------------------------------------------------------------------------------------
# Instalar y desinstalar
# ---------------------------------------------------------------------------------------------

# Comprueba el paquete (archivos y sha256 contra SHA256SUMS) ANTES de ejecutar nada de él.
# Al desinstalar, dayana.ico no se exige (ni se verifica): solo hace falta para instalar.
function Get-VerifiedPackage {
    param([switch]$ForUninstall)
    $null = Get-InstallDir   # falla pronto si no es la PowerShell de 64 bits
    $package = $PSScriptRoot
    foreach ($name in 'dayana.exe', 'dayana-win-ui.exe', 'dayana.ico', 'dayana.com', 'SHA256SUMS') {
        if ($ForUninstall -and ($name -ceq 'dayana.ico')) { continue }
        if (-not (Test-Path -LiteralPath (Join-Path $package $name) -PathType Leaf)) {
            throw "Falta $name en la carpeta del paquete ($package)."
        }
    }
    $hashes = Read-Manifest (Join-Path $package 'SHA256SUMS') -IcoOptional:$ForUninstall
    Assert-FileHash (Join-Path $package 'dayana.exe') $hashes['dayana.exe']
    Assert-FileHash (Join-Path $package 'dayana-win-ui.exe') $hashes['dayana-win-ui.exe']
    if (-not $ForUninstall) { Assert-FileHash (Join-Path $package 'dayana.ico') $hashes['dayana.ico'] }
    Assert-FileHash (Join-Path $package 'dayana.com') $hashes['dayana.com']
    return [pscustomobject]@{ Dir = $package; Exe = (Join-Path $package 'dayana.exe'); Hashes = $hashes }
}

# Quita la marca de Internet (Zone.Identifier) a los programas del paquete, ya comprobados contra SHA256SUMS, para que
# SmartScreen no avise al arrancar la copia instalada (#149). Un fallo solo se avisa.
# shortcut: SHA256SUMS viaja con el paquete, así que esto confía en quien lo preparó igual que el resto del instalador; mejorar con una firma.
function Unblock-Package {
    param([string]$Package)
    if (-not $script:Cmdlet.ShouldProcess($Package, 'Quitar la marca de Internet a los programas ya verificados')) { return }
    foreach ($name in 'dayana.exe', 'dayana-win-ui.exe', 'dayana.ico', 'dayana.com') {
        try { Unblock-File -LiteralPath (Join-Path $Package $name) } catch {
            Write-Host "  Aviso: no se pudo quitar la marca de Internet de $name ($($_.Exception.Message)); Windows podría avisar al arrancar."
        }
    }
}

# Restos .new y .old en Program Files\Dayana: la fase 2 los limpia, y si no pudo se avisa en vez de ignorarlos.
function Write-InstallLeftovers {
    $dir = Get-InstallDir
    if ((Get-FolderState $dir) -ne 'Folder') { return }
    $left = @([System.IO.Directory]::GetFileSystemEntries($dir) | Where-Object { $_ -match '\.(new|old)\z' } | ForEach-Object { Split-Path -Leaf $_ })
    if ($left.Count -gt 0) { Write-Host "  Aviso: quedaron restos de la instalación en ${dir}: $($left -join ', '). Bórralos con permisos de administrador si estorban." }
}

function Install-Dayana {
    $pkg = Get-VerifiedPackage
    $package = $pkg.Dir
    $hashes = $pkg.Hashes
    Unblock-Package $package
    $sids = Get-DetectedSids $pkg.Exe
    $roots = Get-DataRoots
    $modelsDir = Join-Path $roots.Local 'Dayana-models'
    $stage = Join-Path $roots.Local 'Dayana-descargas'
    Assert-OwnedByUser $modelsDir $sids.User
    Assert-OwnedByUser (Join-Path $modelsDir 'wake') $sids.User
    # Con Dayana abierta no se puede sustituir su exe: se niega ya, antes de preguntar y de descargar nada.
    Assert-DayanaClosed 'instalar'
    # Todas las preguntas, antes de cambiar nada y de pedir el UAC.
    Confirm-Ram $sids
    $answers = Get-InstallAnswers $sids $roots

    # Los modelos y lo temporal no se protegen: solo se les niega la escritura al marcador.
    # shortcut: las máscaras 0x000D0156 (carpetas) y 0x000D0006 (registro) solo viven aquí; el demonio no
    # tiene equivalente con que compararlas. Mejorar si el demonio llega a ponerlas.
    $folderAces = @(('(D;OICI;0x000D0156;;;{0})' -f $sids.Marker), '(A;OICI;RC;;;OW)')

    # El VC++ lo necesita la voz: antes de bajar nada más, y si falla se para aquí.
    Write-Host 'Visual C++ Redistributable:'
    Install-VcRedist $stage $folderAces

    # Antes de instalar nada: si una descarga falla, se para aquí.
    Write-Host 'Descargas (voz y PDF):'
    Save-Downloads $stage $modelsDir $folderAces

    Write-Host 'Carpetas de datos:'
    foreach ($dir in (Join-Path $roots.Roaming 'Dayana'), (Join-Path $roots.Local 'Dayana')) {
        if (Initialize-DataFolder $dir) { Set-PrivateDirAcl $dir $sids.Marker $sids.User }
    }
    foreach ($dir in $modelsDir, (Join-Path $roots.Local 'Dayana-tmp')) {
        if (Initialize-DataFolder $dir) { Add-AclEntries -Path $dir -Aces $folderAces }
    }
    Write-Host 'Modelos de voz:'
    Install-Models $stage $modelsDir

    Write-Host 'Registro:'
    $keyAces = Get-KeyAces $sids.Marker
    if (-not (Test-HkcuKey $RunKey) -and $script:Cmdlet.ShouldProcess($RunKey, 'Crear la clave')) {
        [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey((Get-HkcuSubKey $RunKey)).Close()
    }
    foreach ($key in $EnvironmentKey, $RunKey) {
        if (Test-HkcuKey $key) { Add-AclEntries -Path $key -Aces $keyAces -Registry }
    }

    Write-Host 'Program Files (pide permiso de administrador):'
    $installed = Invoke-Phase2OrReport 'install' $package $hashes['dayana.exe'] $hashes['dayana-win-ui.exe'] $hashes['dayana.ico'] $hashes['dayana.com'] $stage
    if ($installed) {
        # Cada archivo, otra vez, sobre la copia protegida de Program Files.
        foreach ($p in Get-Zips) {
            if (-not (Test-ThirdParty (Get-InstallDir) $p)) { throw "Lo instalado de $($p.Zip) no está completo o no coincide con sus sumas. Borra $stage y repite." }
        }
        Write-InstallLeftovers
    }
    if ($installed -or $WhatIfPreference) {
        $installedExe = Join-Path (Get-InstallDir) 'dayana.exe'
        # Siempre con la copia instalada y verificada de Program Files, nunca con la del paquete.
        Write-Host 'Claves y configuración:'
        try { Save-InstallAnswers $answers $installedExe } catch {
            throw "Dayana quedó instalada en $(Get-InstallDir), pero sin configurar: $($_.Exception.Message) Repite install.ps1 para terminar (lo ya descargado no se vuelve a bajar)."
        }
        # La clave Run y el AUMID, solo con todo lo anterior hecho: una instalación a medias no debe arrancar con la sesión.
        Write-Host 'Arranque y avisos:'
        # Sin argumentos el demonio en Windows no sabe qué hacer; --pipe lanza la tubería con la ventana.
        $command = '"' + $installedExe + '" --pipe'
        $current = Get-RegistryValue $RunKey 'Dayana'
        if (-not $answers.Autostart) {
            if (($null -ne $current) -and $script:Cmdlet.ShouldProcess("$RunKey\Dayana", 'Quitar el valor (no arrancar con la sesión)')) {
                Set-HkcuValue $RunKey 'Dayana' -Remove
                Write-Host '  Clave Run quitada.'
            }
        } elseif ($current -ceq $command) {
            Write-Host '  La clave Run ya está.'
        } elseif ($script:Cmdlet.ShouldProcess("$RunKey\Dayana", "Escribir $command")) {
            Set-HkcuValue $RunKey 'Dayana' $command
            Write-Host '  Clave Run escrita.'
        }
        # El icono del aviso es el de la copia instalada, por eso el AUMID se registra solo tras la fase 2.
        if ($script:Cmdlet.ShouldProcess($AumidKey, 'Registrar el AUMID de los avisos (nombre e icono)')) {
            [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey((Get-HkcuSubKey $AumidKey)).Close()
            Set-HkcuValue $AumidKey 'DisplayName' 'Dayana'
            Set-HkcuValue $AumidKey 'IconUri' (Join-Path (Get-InstallDir) 'dayana.ico')
            # Un activador propio de una clave anterior haría que el aviso no abriera Dayana.
            Set-HkcuValue $AumidKey 'CustomActivator' '' -Remove
            Write-Host '  AUMID de los avisos registrado.'
        }
    }
    if ($installed) {
        # Ya está todo en su sitio: las descargas sobran. Un fallo al borrarlas solo se avisa.
        try { Remove-DataFolder $stage } catch { Write-Host "  Aviso: $($_.Exception.Message)" }
        Write-Host ''
        $start = '.'
        if ($answers.Autostart) { $start = ' y arrancará al iniciar sesión.' }
        Write-Host ('Dayana quedó instalada en ' + (Get-InstallDir) + $start)
    }
}

function Uninstall-Dayana {
    $pkg = Get-VerifiedPackage -ForUninstall
    $sids = Get-DetectedSids $pkg.Exe
    $roots = Get-DataRoots
    # Antes de preguntar y de tocar nada: con Dayana abierta la carpeta quedaría a medio borrar (código 16) y la clave Run se quedaría.
    Assert-DayanaClosed 'desinstalar'
    $deleteData = $false
    if ($WhatIfPreference) {
        Write-Host 'Una desinstalación real preguntaría si se borran también tus datos (configuración, claves, notas, modelos y tus grabaciones de «Dayana»).'
    } else {
        $deleteData = Read-YesNo '¿Borrar también tus datos (configuración, claves, notas, modelos y tus grabaciones de «Dayana», en Dayana-models\wake)?' $false
    }
    Write-Host 'Program Files (pide permiso de administrador):'
    $removed = Invoke-Phase2OrReport 'uninstall' $PSScriptRoot ('0' * 64) ('0' * 64) ('0' * 64) ('0' * 64) ''
    if ($removed -or $WhatIfPreference) {
        if ($null -ne (Get-RegistryValue $RunKey 'Dayana')) {
            if ($script:Cmdlet.ShouldProcess("$RunKey\Dayana", 'Quitar el valor')) {
                Set-HkcuValue $RunKey 'Dayana' -Remove
                Write-Host '  Clave Run quitada.'
            }
        }
        if ((Test-HkcuKey $AumidKey) -and $script:Cmdlet.ShouldProcess($AumidKey, 'Borrar la clave del AUMID de los avisos')) {
            try {
                [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKeyTree((Get-HkcuSubKey $AumidKey), $false)
                Write-Host '  Clave del AUMID quitada.'
            } catch {
                Write-Host "  Aviso: no se pudo quitar la clave del AUMID ($($_.Exception.Message)); bórrala a mano ($AumidKey). Sigo con el resto."
            }
        }
        Write-Host 'Registro:'
        foreach ($key in $EnvironmentKey, $RunKey) {
            if (Test-HkcuKey $key) { Remove-RegistryAces -Path $key -Aces (Get-KeyAces $sids.Marker) }
        }
        # Restos de una instalación que no terminó: son descargas públicas, no datos del usuario.
        Remove-DataFolder (Join-Path $roots.Local 'Dayana-descargas')
        $dataDirs = @((Join-Path $roots.Roaming 'Dayana'), (Join-Path $roots.Local 'Dayana'), (Join-Path $roots.Local 'Dayana-models'), (Join-Path $roots.Local 'Dayana-tmp'))
        if ($deleteData) {
            Write-Host 'Datos del usuario:'
            foreach ($dir in $dataDirs) { Remove-DataFolder $dir }
        } elseif ($removed) {
            Write-Host 'Estos datos del usuario se quedan (bórralos a mano si quieres):'
            foreach ($dir in $dataDirs) { Write-Host "  $dir" }
        }
        Write-Host 'Documentos\Reuniones no se borra: son tus documentos.'
    }
    if ($removed) {
        Write-Host ''
        Write-Host 'Dayana se desinstaló.'
    }
}

try {
    # Primero el UAC: con EnableLUA=0 un administrador va siempre elevado y vería el mensaje equivocado.
    Assert-UacEnabled
    Assert-NotElevated
    if ($Uninstall) { Uninstall-Dayana } else { Install-Dayana }
} catch {
    $host.UI.WriteErrorLine('Error: ' + $_.Exception.Message)
    exit 1
}
exit 0

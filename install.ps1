<#
.SYNOPSIS
Instalador básico de Dayana para Windows (W-08c, CC-05, ADR-67 y ADR-68).

.DESCRIPTION
Uso, desde la carpeta del paquete (la que genera scripts/build-windows.sh: install.ps1, dayana.exe,
dayana-win-ui.exe, dayana.ico y SHA256SUMS), en una PowerShell SIN elevar y de 64 bits:

    powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 [-Uninstall] [-WhatIf]

Fase 1 (sin elevar): comprueba el UAC y el paquete, lee los SID y la RAM con "dayana.exe --detect", hace las
preguntas de CC-05 (todas antes de cambiar nada, para que haya un solo UAC), crea y protege las carpetas de datos,
pone las ACE del marcador en el registro y escribe la clave Run (si se quiere arrancar con la sesión).
Tras la fase 2 registra el AUMID de los avisos (HKCU\Software\Classes\AppUserModelId): nombre e icono de los toasts.
Fase 2 (elevada, un solo UAC): solo %ProgramFiles%\Dayana. Va como código en memoria (-EncodedCommand),
nunca relanza este archivo, que está en una carpeta que el usuario puede escribir. Sus argumentos viajan
en base64, así que el texto elevado no depende de nada que escriba quien descarga el paquete.
Después, sin elevar y con la copia ya instalada y verificada, guarda las claves ("dayana.exe --set-key <proveedor>",
una por ejecución) y la configuración ("dayana.exe --init-config"); los datos entran siempre por stdin, nunca por
argv, archivos ni variables de entorno.

-WhatIf no cambia nada, no pregunta nada ni pide la elevación; solo ejecuta "dayana.exe --detect" (lectura).
-Uninstall quita %ProgramFiles%\Dayana, la clave Run, la clave del AUMID y nuestras ACE del registro; pregunta si se borran también
los datos del usuario (CC-12.3, «no» por defecto) y nunca toca Documentos\Reuniones. Con Dayana en marcha se niega.

Códigos de salida de la fase 2 (la fase 1 los traduce a mensajes):
    0 bien                                     14 el sha256 de la copia no coincide
   10 no estaba elevada                        15 no se pudo sustituir (Dayana abierta)
   11 la carpeta es un enlace o no es carpeta  16 no se pudo borrar la carpeta (desinstalar)
   12 no se pudo poner el dueño o la ACL       17 argumentos o paquete no válidos
   13 no se pudo copiar el paquete             20 error inesperado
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
    if (-not (Test-Path -LiteralPath $Path)) { return 'Missing' }
    if ((Test-IsLink $Path) -or -not (Test-Path -LiteralPath $Path -PathType Container)) { return 'Other' }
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

# Fase 2, elevada. Devuelve el código de salida (tabla en la cabecera). No usa nada del script.
# Los argumentos llegan en base64 (UTF-8). Solo escribe en %ProgramFiles%\Dayana, nunca en rutas del usuario.
function Invoke-Phase2 {
    param([string]$ModeB64, [string]$PackageDirB64, [string]$DayanaShaB64, [string]$UiShaB64, [string]$IcoShaB64)
    $decode = { param([string]$Text) [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($Text)) }
    $mode = ''
    $files = @()
    $dest = $null
    $fail = 20
    try {
        if (-not (Test-Elevated)) { return 10 }
        $fail = 17
        $mode = & $decode $ModeB64
        $packageDir = & $decode $PackageDirB64
        $files = @(@{ Name = 'dayana.exe'; Sha = (& $decode $DayanaShaB64) }, @{ Name = 'dayana-win-ui.exe'; Sha = (& $decode $UiShaB64) }, @{ Name = 'dayana.ico'; Sha = (& $decode $IcoShaB64) })
        $shaOk = ($files[0].Sha -cmatch '^[0-9a-fA-F]{64}\z') -and ($files[1].Sha -cmatch '^[0-9a-fA-F]{64}\z') -and ($files[2].Sha -cmatch '^[0-9a-fA-F]{64}\z')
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
        $target = Get-InstallDir
        $state = Get-FolderState $target
        if ($state -eq 'Other') { return 11 }
        # Desde aquí la carpeta es real: ya se puede limpiar dentro de ella y escribir el diagnóstico.
        $dest = $target
        $errorFile = Join-Path $dest 'install-error.txt'
        if (($state -eq 'Folder') -and (Test-Path -LiteralPath $errorFile)) { Remove-Item -LiteralPath $errorFile -Force }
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
        $fail = 15
        # shortcut: si falla un Move-Item posterior al primero quedan archivos nuevos y viejos mezclados; mejorar con W-13b.
        foreach ($f in $files) {
            Move-Item -LiteralPath (Join-Path $dest ($f.Name + '.new')) -Destination (Join-Path $dest $f.Name) -Force
        }
        return 0
    } catch {
        $detail = $_.Exception.Message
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
    param([string]$Path)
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
    foreach ($name in 'dayana.exe', 'dayana-win-ui.exe', 'dayana.ico') {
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
    param([string]$Mode, [string]$PackageDir, [string]$DayanaSha, [string]$UiSha, [string]$IcoSha)
    # Lo primero que hace el proceso elevado: que no se autocarguen módulos de carpetas del usuario.
    $text = "`$env:PSModulePath = Join-Path `$PSHOME 'Modules'`n`$ErrorActionPreference = 'Stop'`nSet-StrictMode -Version Latest`n"
    foreach ($name in 'Get-InstallDir', 'Test-Elevated', 'Test-IsLink', 'Get-FolderState', 'Get-DaclParts', 'ConvertTo-CanonicalAces', 'Get-Sha256Hex', 'Invoke-Phase2') {
        $body = (Get-Command -Name $name -CommandType Function).ScriptBlock.ToString()
        $body = $body -replace '(?m)^[ \t]*#[^\r\n]*\r?\n', ''
        $text += "function $name {`n$body`n}`n"
    }
    # Todos los argumentos van en base64: el texto de la llamada solo lleva [A-Za-z0-9+/=].
    $text += '$r = @(Invoke-Phase2' + " -ModeB64 '$(ConvertTo-Base64 $Mode)'" + " -PackageDirB64 '$(ConvertTo-Base64 $PackageDir)'" +
        " -DayanaShaB64 '$(ConvertTo-Base64 $DayanaSha)'" + " -UiShaB64 '$(ConvertTo-Base64 $UiSha)'" + " -IcoShaB64 '$(ConvertTo-Base64 $IcoSha)'" + ")`nexit ([int]`$r[-1])`n"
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
        20 = 'error inesperado en la parte de administrador.'
    }
    if ($messages.ContainsKey($Code)) { return $messages[$Code] }
    return "código de salida desconocido ($Code)."
}

# La causa que dejó la fase 2 en Program Files\Dayana\install-error.txt, si hay (códigos 12, 13, 15, 16 y 20).
function Get-Phase2Detail {
    param([int]$Code)
    if ($Code -notin 12, 13, 15, 16, 20) { return '' }
    $file = Join-Path (Get-InstallDir) 'install-error.txt'
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { return '' }
    try {
        $raw = Get-Content -LiteralPath $file -Raw -Encoding UTF8
    } catch {
        return " (no se pudo leer el detalle en $file)"
    }
    if ([string]::IsNullOrWhiteSpace($raw)) { return '' }
    $text = $raw.Trim()
    if ($text.Length -gt 500) { $text = $text.Substring(0, 500) }
    return " Detalle: $text"
}

function Invoke-Phase2OrReport {
    param([string]$Mode, [string]$PackageDir, [string]$DayanaSha, [string]$UiSha, [string]$IcoSha)
    $target = Get-InstallDir
    $action = 'Pedir permiso de administrador (UAC) y ' + $(if ($Mode -eq 'install') { 'instalar' } else { 'desinstalar' })
    if (-not $script:Cmdlet.ShouldProcess($target, $action)) { return $false }
    $code = Invoke-ElevatedPhase -Mode $Mode -PackageDir $PackageDir -DayanaSha $DayanaSha -UiSha $UiSha -IcoSha $IcoSha
    if ($code -ne 0) { throw ('Falló la parte de administrador: ' + (Get-Phase2Message $code) + (Get-Phase2Detail $code)) }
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

# Pregunta hasta que $IsValid ({ param($v) ... } con la respuesta ya recortada) la acepte; Enter toma $Default.
function Read-Answer {
    param([string]$Prompt, [string]$Default, [scriptblock]$IsValid, [string]$Hint)
    Assert-Interactive
    $label = $Prompt
    if ($Default) { $label = "$Prompt [$Default]" }
    while ($true) {
        $answer = ([string](Read-Host $label)).Trim()
        if (($answer -eq '') -and $Default) { $answer = $Default }
        if (& $IsValid $answer) { return $answer }
        Write-Host "  No vale: $Hint"
    }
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

# Pide una clave sin eco; como mucho 3 intentos. Devuelve el SecureString, que no se vuelve a convertir hasta enviarlo.
function Read-ApiKey {
    param([string]$Name)
    Assert-Interactive
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        $secure = Read-Host -Prompt "Clave de $Name (no se muestra)" -AsSecureString
        $bytes = ConvertTo-KeyBytes $secure
        if ($null -ne $bytes) {
            [Array]::Clear($bytes, 0, $bytes.Length)
            return $secure
        }
        $secure.Dispose()
        Write-Host '  La clave está vacía o tiene caracteres que no admite (solo letras, números y . _ ~ + / = -).'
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
    $configured = Test-Path -LiteralPath (Join-Path (Join-Path $Roots.Roaming 'Dayana') 'config.toml')
    $hasKeys = Test-Path -LiteralPath (Join-Path (Join-Path $Roots.Local 'Dayana') 'secrets.bin')
    $answers = [pscustomobject]@{ ConfigText = $null; ApiKeys = @(); Autostart = $true }
    if ($configured) {
        Write-Host 'Ya está configurada: ajústala en Ajustes.'
        if (-not $hasKeys) { Write-Host '  Faltan las claves de API: ponlas también en Ajustes.' }
        # Se mantiene como esté: si ya arrancaba con la sesión se refresca el valor Run; si no, no se crea.
        $answers.Autostart = ($null -ne (Get-RegistryValue $RunKey 'Dayana'))
        return $answers
    }
    if ($WhatIfPreference) {
        Write-Host 'Una instalación real preguntaría: 3 proveedores y sus modelos, el Whisper, las claves (sin eco) y si arrancar con la sesión.'
        return $answers
    }
    Write-Host 'Preguntas de la instalación (Enter acepta lo que va entre corchetes):'
    $chosen = @()
    $lines = @()
    $vertexLines = @()
    for ($i = 0; $i -lt 3; $i++) {
        $taken = $chosen
        $kind = Read-Answer "Proveedor de IA n.º $($i + 1), por orden de prioridad ($($ProviderKinds -join ', '))" $DefaultProviders[$i] {
            param($v) ($ProviderKinds -ccontains $v) -and ($taken -cnotcontains $v)
        } 'tiene que ser uno de la lista y distinto de los ya elegidos.'
        $default = ''
        if ($DefaultModels.ContainsKey($kind)) { $default = $DefaultModels[$kind] }
        $model = Read-Answer "Modelo de $kind" $default { param($v) $v -cmatch '^[A-Za-z0-9._:/@-]{1,200}\z' } 'solo letras, números y . _ : / @ - (hasta 200).'
        $lines += "provider=$kind $model"
        $chosen += $kind
        if ($kind -ceq 'vertex') {
            # La misma regla que check_vertex_chars: van en la URL de Vertex.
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
            $answers.ApiKeys += [pscustomobject]@{ Name = $name; Secure = (Read-ApiKey $name) }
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
    # Sin Dispose() del proceso: cerraría el StreamWriter de StandardInput, que con una consola UTF-8 escribiría un BOM.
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
        if ($code -eq 4) { throw "Dayana no aceptó la clave de $($entry.Name) (no es válida)." }
        if ($code -ne 0) { throw "dayana.exe --set-key $($entry.Name) falló (código $code).$script:LastDayanaStderr" }
        Write-Host "  Clave de $($entry.Name) guardada."
    }
    if ($null -ne $Answers.ConfigText) {
        $code = Invoke-DayanaStdin $Exe '--init-config' ([Text.Encoding]::ASCII.GetBytes($Answers.ConfigText))
        if ($code -eq 3) { Write-Host '  La configuración ya existía: no se toca.' }
        elseif ($code -eq 4) { throw 'dayana.exe --init-config no aceptó las respuestas (es un fallo del instalador, no tuyo).' }
        elseif ($code -ne 0) { throw "dayana.exe --init-config falló (código $code).$script:LastDayanaStderr" }
        else { Write-Host '  Configuración guardada.' }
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

# Los procesos de Dayana en marcha, por la ruta exacta de su exe. Los que no dejan leer su ruta (otro usuario o elevados) no cuentan.
function Get-RunningDayana {
    $exes = @('dayana.exe', 'dayana-win-ui.exe' | ForEach-Object { Join-Path (Get-InstallDir) $_ })
    return @(Get-Process -Name 'dayana', 'dayana-win-ui' -ErrorAction SilentlyContinue | Where-Object { $exes -contains $_.Path })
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
    if ($rest.Count -eq 0) { throw "Quitar las ACE de $Path dejaría la DACL vacía: no se toca." }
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
        Remove-TreeNoFollow $Path
        Write-Host "  ${Path}: borrada."
    }
}

# ---------------------------------------------------------------------------------------------
# Instalar y desinstalar
# ---------------------------------------------------------------------------------------------

# Comprueba el paquete (archivos y sha256 contra SHA256SUMS) ANTES de ejecutar nada de él.
function Get-VerifiedPackage {
    $null = Get-InstallDir   # falla pronto si no es la PowerShell de 64 bits
    $package = $PSScriptRoot
    foreach ($name in 'dayana.exe', 'dayana-win-ui.exe', 'dayana.ico', 'SHA256SUMS') {
        if (-not (Test-Path -LiteralPath (Join-Path $package $name) -PathType Leaf)) {
            throw "Falta $name en la carpeta del paquete ($package)."
        }
    }
    $hashes = Read-Manifest (Join-Path $package 'SHA256SUMS')
    Assert-FileHash (Join-Path $package 'dayana.exe') $hashes['dayana.exe']
    Assert-FileHash (Join-Path $package 'dayana-win-ui.exe') $hashes['dayana-win-ui.exe']
    Assert-FileHash (Join-Path $package 'dayana.ico') $hashes['dayana.ico']
    return [pscustomobject]@{ Dir = $package; Exe = (Join-Path $package 'dayana.exe'); Hashes = $hashes }
}

function Install-Dayana {
    $pkg = Get-VerifiedPackage
    $package = $pkg.Dir
    $hashes = $pkg.Hashes
    $sids = Get-DetectedSids $pkg.Exe
    $roots = Get-DataRoots
    # Todas las preguntas, antes de cambiar nada y de pedir el UAC.
    Confirm-Ram $sids
    $answers = Get-InstallAnswers $sids $roots

    Write-Host 'Carpetas de datos:'
    foreach ($dir in (Join-Path $roots.Roaming 'Dayana'), (Join-Path $roots.Local 'Dayana')) {
        if (Initialize-DataFolder $dir) { Set-PrivateDirAcl $dir $sids.Marker $sids.User }
    }
    # Los modelos y lo temporal no se protegen: solo se les niega la escritura al marcador.
    # shortcut: las máscaras 0x000D0156 (carpetas) y 0x000D0006 (registro) solo viven aquí; el demonio no
    # tiene equivalente con que compararlas. Mejorar si el demonio llega a ponerlas.
    $folderAces = @(('(D;OICI;0x000D0156;;;{0})' -f $sids.Marker), '(A;OICI;RC;;;OW)')
    foreach ($dir in (Join-Path $roots.Local 'Dayana-models'), (Join-Path $roots.Local 'Dayana-tmp')) {
        if (Initialize-DataFolder $dir) { Add-AclEntries -Path $dir -Aces $folderAces }
    }

    Write-Host 'Registro:'
    $keyAces = Get-KeyAces $sids.Marker
    if (-not (Test-HkcuKey $RunKey) -and $script:Cmdlet.ShouldProcess($RunKey, 'Crear la clave')) {
        [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey((Get-HkcuSubKey $RunKey)).Close()
    }
    foreach ($key in $EnvironmentKey, $RunKey) {
        if (Test-HkcuKey $key) { Add-AclEntries -Path $key -Aces $keyAces -Registry }
    }

    Write-Host 'Program Files (pide permiso de administrador):'
    $installed = Invoke-Phase2OrReport 'install' $package $hashes['dayana.exe'] $hashes['dayana-win-ui.exe'] $hashes['dayana.ico']
    if ($installed -or $WhatIfPreference) {
        $installedExe = Join-Path (Get-InstallDir) 'dayana.exe'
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
            Write-Host '  AUMID de los avisos registrado.'
        }
        # Siempre con la copia instalada y verificada de Program Files, nunca con la del paquete.
        Write-Host 'Claves y configuración:'
        Save-InstallAnswers $answers $installedExe
    }
    if ($installed) {
        Write-Host ''
        $start = '.'
        if ($answers.Autostart) { $start = ' y arrancará al iniciar sesión.' }
        Write-Host ('Dayana quedó instalada en ' + (Get-InstallDir) + $start)
    }
}

function Uninstall-Dayana {
    $pkg = Get-VerifiedPackage
    $sids = Get-DetectedSids $pkg.Exe
    $roots = Get-DataRoots
    $running = @(Get-RunningDayana)
    if ($running.Count -gt 0) {
        if (-not $WhatIfPreference) { throw 'Cierra Dayana antes de desinstalar (hay procesos en marcha). No se cambió nada.' }
        Write-Host 'Aviso: Dayana está en marcha; una desinstalación real se negaría hasta que la cierres.'
    }
    $deleteData = $false
    if ($WhatIfPreference) {
        Write-Host 'Una desinstalación real preguntaría si se borran también tus datos (configuración, claves, notas, modelos).'
    } else {
        $deleteData = Read-YesNo '¿Borrar también tus datos (configuración, claves, notas, modelos)?' $false
    }
    Write-Host 'Program Files (pide permiso de administrador):'
    $removed = Invoke-Phase2OrReport 'uninstall' $PSScriptRoot ('0' * 64) ('0' * 64) ('0' * 64)
    if ($removed -or $WhatIfPreference) {
        if ($null -ne (Get-RegistryValue $RunKey 'Dayana')) {
            if ($script:Cmdlet.ShouldProcess("$RunKey\Dayana", 'Quitar el valor')) {
                Set-HkcuValue $RunKey 'Dayana' -Remove
                Write-Host '  Clave Run quitada.'
            }
        }
        if ((Test-HkcuKey $AumidKey) -and $script:Cmdlet.ShouldProcess($AumidKey, 'Borrar la clave del AUMID de los avisos')) {
            [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKeyTree((Get-HkcuSubKey $AumidKey), $false)
            Write-Host '  Clave del AUMID quitada.'
        }
        Write-Host 'Registro:'
        foreach ($key in $EnvironmentKey, $RunKey) {
            if (Test-HkcuKey $key) { Remove-RegistryAces -Path $key -Aces (Get-KeyAces $sids.Marker) }
        }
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

<#
.SYNOPSIS
Instalador básico de Dayana para Windows (W-08c, CC-05, ADR-67 y ADR-68).

.DESCRIPTION
Uso, desde la carpeta del paquete (la que genera scripts/build-windows.sh: install.ps1, dayana.exe,
dayana-win-ui.exe y SHA256SUMS), en una PowerShell SIN elevar y de 64 bits:

    powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 [-Uninstall] [-WhatIf]

Fase 1 (sin elevar): comprueba el UAC y el paquete, lee los SID con "dayana.exe --detect", crea y protege
las carpetas de datos, pone las ACE del marcador en el registro y escribe la clave Run.
Fase 2 (elevada, un solo UAC): solo %ProgramFiles%\Dayana. Va como código en memoria (-EncodedCommand),
nunca relanza este archivo, que está en una carpeta que el usuario puede escribir. Sus argumentos viajan
en base64, así que el texto elevado no depende de nada que escriba quien descarga el paquete.

-WhatIf no cambia nada ni pide la elevación; solo ejecuta "dayana.exe --detect" (lectura).
-Uninstall quita %ProgramFiles%\Dayana y la clave Run. Los datos del usuario se quedan (W-13b).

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

# Plantilla de la DACL de las carpetas privadas: {0} = marcador, {1} = usuario. Idéntica a la del demonio
# (una prueba de dayana-win32 las compara). La ACE OW con READ_CONTROL deja al dueño implícito sin
# WRITE_DAC (#78); sin máscara .NET la descartaría, y por eso el demonio y este script usan la misma.
$PrivateDirSddl = 'D:P(D;OICI;FA;;;{0})(A;OICI;FA;;;{1})(A;OICI;FA;;;SY)(A;OICI;RC;;;OW)'
$RunKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$EnvironmentKey = 'HKCU:\Environment'
$SidPattern = '^S-1-[0-9]+(-[0-9]+){1,14}\z'
$MarkerPattern = '^S-1-5-21-[0-9]+-[0-9]+-[0-9]+-[0-9]+\z'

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
    param([string]$ModeB64, [string]$PackageDirB64, [string]$DayanaShaB64, [string]$UiShaB64)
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
        $files = @(@{ Name = 'dayana.exe'; Sha = (& $decode $DayanaShaB64) }, @{ Name = 'dayana-win-ui.exe'; Sha = (& $decode $UiShaB64) })
        $shaOk = ($files[0].Sha -cmatch '^[0-9a-fA-F]{64}\z') -and ($files[1].Sha -cmatch '^[0-9a-fA-F]{64}\z')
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
        # shortcut: si falla el segundo Move-Item queda el primer exe nuevo y el otro viejo; mejorar con W-13b.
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
    foreach ($name in 'dayana.exe', 'dayana-win-ui.exe') {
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

# Ejecuta "dayana.exe --detect" y devuelve los SID ya validados (frontera de confianza: entran en un SDDL).
function Get-DetectedSids {
    param([string]$Exe)
    $out = & $Exe '--detect'
    if ($LASTEXITCODE -ne 0) { throw "dayana.exe --detect falló (código $LASTEXITCODE)." }
    $values = @{}
    foreach ($line in @($out)) {
        $i = ([string]$line).IndexOf('=')
        if ($i -gt 0) { $values[([string]$line).Substring(0, $i)] = ([string]$line).Substring($i + 1).Trim() }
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
    return [pscustomobject]@{ Marker = $values['marker_sid']; User = $values['user_sid'] }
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
    param([string]$Mode, [string]$PackageDir, [string]$DayanaSha, [string]$UiSha)
    # Lo primero que hace el proceso elevado: que no se autocarguen módulos de carpetas del usuario.
    $text = "`$env:PSModulePath = Join-Path `$PSHOME 'Modules'`n`$ErrorActionPreference = 'Stop'`nSet-StrictMode -Version Latest`n"
    foreach ($name in 'Get-InstallDir', 'Test-Elevated', 'Test-IsLink', 'Get-FolderState', 'Get-DaclParts', 'ConvertTo-CanonicalAces', 'Get-Sha256Hex', 'Invoke-Phase2') {
        $body = (Get-Command -Name $name -CommandType Function).ScriptBlock.ToString()
        $body = $body -replace '(?m)^[ \t]*#[^\r\n]*\r?\n', ''
        $text += "function $name {`n$body`n}`n"
    }
    # Todos los argumentos van en base64: el texto de la llamada solo lleva [A-Za-z0-9+/=].
    $text += '$r = @(Invoke-Phase2' + " -ModeB64 '$(ConvertTo-Base64 $Mode)'" + " -PackageDirB64 '$(ConvertTo-Base64 $PackageDir)'" +
        " -DayanaShaB64 '$(ConvertTo-Base64 $DayanaSha)'" + " -UiShaB64 '$(ConvertTo-Base64 $UiSha)'" + ")`nexit ([int]`$r[-1])`n"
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
    param([string]$Mode, [string]$PackageDir, [string]$DayanaSha, [string]$UiSha)
    $target = Get-InstallDir
    $action = 'Pedir permiso de administrador (UAC) y ' + $(if ($Mode -eq 'install') { 'instalar' } else { 'desinstalar' })
    if (-not $script:Cmdlet.ShouldProcess($target, $action)) { return $false }
    $code = Invoke-ElevatedPhase -Mode $Mode -PackageDir $PackageDir -DayanaSha $DayanaSha -UiSha $UiSha
    if ($code -ne 0) { throw ('Falló la parte de administrador: ' + (Get-Phase2Message $code) + (Get-Phase2Detail $code)) }
    return $true
}

function Install-Dayana {
    $null = Get-InstallDir   # falla pronto si no es la PowerShell de 64 bits
    $package = $PSScriptRoot
    foreach ($name in 'dayana.exe', 'dayana-win-ui.exe', 'SHA256SUMS') {
        if (-not (Test-Path -LiteralPath (Join-Path $package $name) -PathType Leaf)) {
            throw "Falta $name en la carpeta del paquete ($package)."
        }
    }
    $hashes = Read-Manifest (Join-Path $package 'SHA256SUMS')
    $exe = Join-Path $package 'dayana.exe'
    # El sha256 se comprueba ANTES de ejecutar nada del paquete.
    Assert-FileHash $exe $hashes['dayana.exe']
    Assert-FileHash (Join-Path $package 'dayana-win-ui.exe') $hashes['dayana-win-ui.exe']

    $sids = Get-DetectedSids $exe

    $roots = Get-DataRoots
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
    $keyAces = @(('(D;CI;0x000D0006;;;{0})' -f $sids.Marker), '(A;CI;RC;;;OW)')
    if (-not (Test-HkcuKey $RunKey) -and $script:Cmdlet.ShouldProcess($RunKey, 'Crear la clave')) {
        [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey((Get-HkcuSubKey $RunKey)).Close()
    }
    foreach ($key in $EnvironmentKey, $RunKey) {
        if (Test-HkcuKey $key) { Add-AclEntries -Path $key -Aces $keyAces -Registry }
    }

    Write-Host 'Program Files (pide permiso de administrador):'
    $installed = Invoke-Phase2OrReport 'install' $package $hashes['dayana.exe'] $hashes['dayana-win-ui.exe']
    if ($installed -or $WhatIfPreference) {
        $command = '"' + (Join-Path (Get-InstallDir) 'dayana.exe') + '"'
        if ((Get-RegistryValue $RunKey 'Dayana') -ceq $command) {
            Write-Host '  La clave Run ya está.'
        } elseif ($script:Cmdlet.ShouldProcess("$RunKey\Dayana", "Escribir $command")) {
            Set-HkcuValue $RunKey 'Dayana' $command
            Write-Host '  Clave Run escrita.'
        }
    }
    if ($installed) {
        Write-Host ''
        Write-Host ('Dayana quedó instalada en ' + (Get-InstallDir) + ' y arrancará al iniciar sesión.')
    }
}

function Uninstall-Dayana {
    $roots = Get-DataRoots
    Write-Host 'Program Files (pide permiso de administrador):'
    $removed = Invoke-Phase2OrReport 'uninstall' $PSScriptRoot ('0' * 64) ('0' * 64)
    if ($removed -or $WhatIfPreference) {
        if ($null -ne (Get-RegistryValue $RunKey 'Dayana')) {
            if ($script:Cmdlet.ShouldProcess("$RunKey\Dayana", 'Quitar el valor')) {
                Set-HkcuValue $RunKey 'Dayana' -Remove
                Write-Host '  Clave Run quitada.'
            }
        }
    }
    if ($removed) {
        Write-Host ''
        Write-Host 'Dayana se desinstaló. Estos datos del usuario se quedan (bórralos a mano si quieres):'
        foreach ($dir in (Join-Path $roots.Roaming 'Dayana'), (Join-Path $roots.Local 'Dayana'), (Join-Path $roots.Local 'Dayana-models'), (Join-Path $roots.Local 'Dayana-tmp')) {
            Write-Host "  $dir"
        }
        Write-Host 'Las ACE del marcador en HKCU\Environment y en la clave Run también se quedan (son inofensivas). La desinstalación completa llega con W-13b.'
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

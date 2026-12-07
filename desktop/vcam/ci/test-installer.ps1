# Teste do instalador NSIS no CI: instala em modo silencioso, confere que a DLL da Bezra Cam foi
# copiada e registrada (gancho NSIS_HOOK_POSTINSTALL), desinstala e confere que o registro saiu.
# Rode com BEZRA_INSTALLER_SKIP_VMIC=1 (o runner não precisa instalar o VB-CABLE).
$ErrorActionPreference = 'Stop'
$Clsid = '{4D4E7DB2-F31B-466F-AE5A-D6B930FB4128}'
$failed = $false
function Esc([string] $s) { $s -replace '%', '%25' -replace "`r", '%0D' -replace "`n", '%0A' }
function Note([string] $t, [string] $m) { Write-Output "::notice title=$t::$(Esc $m)" }
function Fail([string] $t, [string] $m) { Write-Output "::error title=$t::$(Esc $m)"; $script:failed = $true }
function Machine-Reg { (Get-ItemProperty "HKLM:\SOFTWARE\Classes\CLSID\$Clsid\InprocServer32" -ErrorAction SilentlyContinue).'(default)' }

$setup = Get-ChildItem desktop/target/release/bundle/nsis/*.exe | Select-Object -First 1
$p = Start-Process -FilePath $setup.FullName -ArgumentList '/S' -PassThru
if (-not $p.WaitForExit(600000)) { $p.Kill(); Fail 'Instalador' 'instalação silenciosa não terminou em 10 min'; exit 1 }
Note 'Instalador' "código $($p.ExitCode)"

$instdir = (Get-ItemProperty 'HKCU:\Software\Bezratech\Bezra Mic' -ErrorAction SilentlyContinue).'(default)'
if (-not $instdir) { $instdir = Join-Path $env:LOCALAPPDATA 'Bezra Mic' }
$dll = Join-Path $instdir 'resources\vcam\bezra-cam-x64.dll'
$dll86 = Join-Path $instdir 'resources\vcam\bezra-cam-x86.dll'
if (-not (Test-Path $dll) -or -not (Test-Path $dll86)) {
    $files = (Get-ChildItem -Recurse $instdir -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName }) -join "`n"
    Fail 'Arquivos' "DLLs não instaladas em $instdir`n$files"
} else {
    Note 'Arquivos' "DLLs em $(Split-Path $dll)"
}
$reg = Machine-Reg
if ($reg -ne $dll) { Fail 'Registro' "HKLM InprocServer32 = '$reg' (esperado '$dll')" }
else { Note 'Registro' "Bezra Cam registrada pelo instalador: $reg" }
$reg86 = (Get-ItemProperty "HKLM:\SOFTWARE\WOW6432Node\Classes\CLSID\$Clsid\InprocServer32" -ErrorAction SilentlyContinue).'(default)'
if ($reg86 -ne $dll86) { Fail 'Registro x86' "WOW6432Node InprocServer32 = '$reg86'" }
function User-Reg([string] $node) {
    $base = if ($node) { "HKCU:\Software\Classes\$node" } else { 'HKCU:\Software\Classes' }
    (Get-ItemProperty "$base\CLSID\$Clsid\InprocServer32" -ErrorAction SilentlyContinue).'(default)'
}
$u64 = User-Reg ''
$u86 = User-Reg 'WOW6432Node'
if ($u64 -ne $dll -or $u86 -ne $dll86) { Fail 'Registro usuário' "HKCU x64 = '$u64', x86 = '$u86'" }
else { Note 'Registro usuário' "HKCU x64 = $u64; x86 = $u86" }

# Atualização com a câmera em uso: um processo mantém a DLL carregada (como o Discord faria).
$lock = Start-Process pwsh -PassThru -WindowStyle Hidden -ArgumentList '-NoProfile', '-Command',
    "[void][Runtime.InteropServices.NativeLibrary]::Load('$dll'); Start-Sleep 300"
Start-Sleep 3
$p = Start-Process -FilePath $setup.FullName -ArgumentList '/S' -PassThru
[void]$p.WaitForExit(600000)
$old = @(Get-ChildItem (Split-Path $dll) -Filter '*.old*' -ErrorAction SilentlyContinue).Count
if ($p.ExitCode -ne 0 -or -not (Test-Path $dll)) { Fail 'Atualização em uso' "código $($p.ExitCode), DLL presente: $(Test-Path $dll)" }
else { Note 'Atualização em uso' "reinstalou com a DLL carregada por outro processo (código 0; cópias antigas renomeadas: $old)" }
Stop-Process -Id $lock.Id -Force -ErrorAction SilentlyContinue

# Reinstalação (mesma versão, silenciosa): não pode falhar nem desfazer o registro.
$p = Start-Process -FilePath $setup.FullName -ArgumentList '/S' -PassThru
[void]$p.WaitForExit(600000)
if ((Machine-Reg) -ne $dll) { Fail 'Reinstalação' "registro após reinstalar: '$(Machine-Reg)'" }

$un = Join-Path $instdir 'uninstall.exe'
$p = Start-Process -FilePath $un -ArgumentList '/S', "_?=$instdir" -PassThru
[void]$p.WaitForExit(300000)
$after = Machine-Reg
$afterUser = User-Reg ''
if ($after -or $afterUser) { Fail 'Desinstalação' "registro continua após desinstalar: '$after' / '$afterUser'" }
else { Note 'Desinstalação' 'registro removido pelo desinstalador' }

if ($failed) { exit 1 }

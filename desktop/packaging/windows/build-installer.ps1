# Gera o instalador do Windows (dist\BezraMic-Windows-Setup.exe) com o NSIS. Usado pelo CI.
#
#   ./desktop/packaging/windows/build-installer.ps1 [-Binary <bezra-mic.exe>] [-Out <saída.exe>]
#
# Antes: cargo build --release -p bezra-mic (em desktop/), o ADB em desktop/app/resources/adb e
# as DLLs da Bezra Cam em desktop/vcam/bin (build-dll.ps1). Sem o NSIS no PATH nem na pasta
# padrão, instala pelo Chocolatey.
param(
    [string] $Binary = '',
    [string] $Out = ''
)
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$desktop = (Resolve-Path (Join-Path $here '..\..')).Path
$root = (Resolve-Path (Join-Path $desktop '..')).Path
if (-not $Binary) { $Binary = Join-Path $desktop 'target\release\bezra-mic.exe' }
if (-not $Out) { $Out = Join-Path $root 'dist\BezraMic-Windows-Setup.exe' }
if (-not (Test-Path $Binary)) { throw "binário não encontrado: $Binary" }
# caminho absoluto: o makensis resolve OutFile relativo à pasta do .nsi, não à pasta atual
$Out = [System.IO.Path]::GetFullPath($Out, (Get-Location).Path)

# Versão: [workspace.package] de desktop/Cargo.toml
$version = $null
$section = ''
foreach ($line in Get-Content (Join-Path $desktop 'Cargo.toml')) {
    if ($line -match '^\s*\[') { $section = $line.Trim(); continue }
    if ($section -eq '[workspace.package]' -and $line -match '^\s*version\s*=\s*"([^"]+)"') { $version = $Matches[1]; break }
}
if (-not $version) { throw 'versão não encontrada em desktop/Cargo.toml [workspace.package]' }

$makensis = (Get-Command makensis.exe -ErrorAction SilentlyContinue).Source
if (-not $makensis) {
    foreach ($c in "${env:ProgramFiles(x86)}\NSIS\makensis.exe", "$env:ProgramFiles\NSIS\makensis.exe") {
        if (Test-Path $c) { $makensis = $c; break }
    }
}
if (-not $makensis) {
    Write-Output 'NSIS não encontrado: instalando pelo Chocolatey'
    choco install nsis -y --no-progress | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'falha ao instalar o NSIS' }
    $makensis = "${env:ProgramFiles(x86)}\NSIS\makensis.exe"
}
& $makensis -VERSION

New-Item -ItemType Directory -Force (Split-Path $Out) | Out-Null
# -WX: aviso vira erro. -V2: só avisos e erros. O script está em UTF-8 sem BOM.
& $makensis -V2 -WX -INPUTCHARSET UTF8 `
    "-DVERSION=$version" `
    "-DBINARY=$((Resolve-Path $Binary).Path)" `
    "-DAPPDIR=$(Join-Path $desktop 'app')" `
    "-DVCAMDIR=$(Join-Path $desktop 'vcam\bin')" `
    "-DOUTFILE=$Out" `
    (Join-Path $here 'installer.nsi')
if ($LASTEXITCODE -ne 0) { throw "makensis falhou ($LASTEXITCODE)" }
Write-Output "instalador: $Out ($version)"

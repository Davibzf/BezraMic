# Teste real do instalador no CI (Windows): instalação limpa e atualização por cima da 1.3.6.
#
#   ./desktop/packaging/windows/test-installer.ps1 -Setup dist/BezraMic-Windows-Setup.exe `
#       -Binary desktop/target/release/bezra-mic.exe
#
# 1) Instalação limpa (/S): arquivos, registro, atalhos, câmera virtual; desinstala e confere a
#    remoção.
# 2) Atualização: instala o BezraMic-Windows-Setup.exe da Release v1.3.6 (o instalador do Tauri,
#    conferido por SHA-256), abre o app antigo e roda o novo com "/S /UPDATE" (como o app faz, sem
#    o /R). Confere: o .exe novo no mesmo caminho, uma única entrada em "Aplicativos instalados",
#    atalhos válidos, settings.json preservado, app antigo fechado; depois desinstala.
# Rode com BEZRA_INSTALLER_SKIP_VMIC=1 (o runner não precisa instalar o VB-CABLE).
param(
    [Parameter(Mandatory)] [string] $Setup,
    [Parameter(Mandatory)] [string] $Binary,
    [string] $OldUrl = 'https://github.com/Davibzf/BezraMic/releases/download/v1.3.6/BezraMic-Windows-Setup.exe',
    [string] $OldSha256 = '1fe00728bfcbb18e4781a7b872be0511fd832ebc132d9a6dbc430544568e1502'
)
$ErrorActionPreference = 'Stop'
$failed = $false
function Esc([string] $s) { $s -replace '%', '%25' -replace "`r", '%0D' -replace "`n", '%0A' }
# Write-Host (e não Write-Output): as mensagens não podem virar valor de retorno das funções.
function Note([string] $t, [string] $m) { Write-Host "::notice title=$t::$(Esc $m)" }
function Fail([string] $t, [string] $m) { Write-Host "::error title=$t::$(Esc $m)"; $script:failed = $true }
function Check([bool] $ok, [string] $t, [string] $m) { if ($ok) { Write-Host "ok   $t" } else { Fail $t $m } }

$Setup = (Resolve-Path $Setup).Path
$Binary = (Resolve-Path $Binary).Path
$desktop = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$version = $null; $section = ''
foreach ($line in Get-Content (Join-Path $desktop 'Cargo.toml')) {
    if ($line -match '^\s*\[') { $section = $line.Trim(); continue }
    if ($section -eq '[workspace.package]' -and $line -match '^\s*version\s*=\s*"([^"]+)"') { $version = $Matches[1]; break }
}
$newHash = (Get-FileHash $Binary -Algorithm SHA256).Hash

$UninstKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Bezra Mic'
$ManuKey = 'HKCU:\Software\Bezratech\Bezra Mic'
$Clsid = '{4D4E7DB2-F31B-466F-AE5A-D6B930FB4128}'
$instdir = Join-Path $env:LOCALAPPDATA 'Bezra Mic'
$exe = Join-Path $instdir 'bezra-mic.exe'
$lnkDesktop = Join-Path ([Environment]::GetFolderPath('Desktop')) 'Bezra Mic.lnk'
$lnkStart = Join-Path ([Environment]::GetFolderPath('Programs')) 'Bezra Mic.lnk'
$cfgDir = Join-Path $env:APPDATA 'br.com.bezratech.mic'
$localDir = Join-Path $env:LOCALAPPDATA 'br.com.bezratech.mic'
$shell = New-Object -ComObject WScript.Shell

function Run([string] $file, [string[]] $argv, [int] $timeoutMs = 600000) {
    $p = Start-Process -FilePath $file -ArgumentList $argv -PassThru
    $null = $p.Handle  # sem isso o ExitCode pode vir vazio depois do WaitForExit
    if (-not $p.WaitForExit($timeoutMs)) { $p.Kill(); Fail 'Tempo' "$file $argv não terminou"; return -1 }
    return $p.ExitCode
}
# Entradas do Bezra Mic em "Aplicativos instalados" (usuário e computador, 64 e 32 bits).
function Uninstall-Entries {
    $roots = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall',
             'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall',
             'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall'
    @(foreach ($r in $roots) {
        Get-ChildItem $r -ErrorAction SilentlyContinue | ForEach-Object {
            $p = Get-ItemProperty $_.PSPath -ErrorAction SilentlyContinue
            if ($p.DisplayName -like 'Bezra Mic*') { "$($_.Name) = $($p.DisplayVersion)" }
        }
    })
}
function Lnk-Target([string] $lnk) { if (Test-Path $lnk) { $shell.CreateShortcut($lnk).TargetPath } else { $null } }
function Cam-User { (Get-ItemProperty "HKCU:\Software\Classes\CLSID\$Clsid\InprocServer32" -ErrorAction SilentlyContinue).'(default)' }
function Cam-Machine { (Get-ItemProperty "HKLM:\SOFTWARE\Classes\CLSID\$Clsid\InprocServer32" -ErrorAction SilentlyContinue).'(default)' }

# Confere uma instalação da versão nova em $instdir.
# $lnks: atalhos que têm de existir apontando para o .exe.
function Check-Installed([string] $stage, [string[]] $lnks = @($lnkStart, $lnkDesktop)) {
    Check (Test-Path $exe) "${stage}: .exe" "não existe $exe"
    if (Test-Path $exe) {
        Check ((Get-FileHash $exe -Algorithm SHA256).Hash -eq $newHash) "${stage}: .exe novo" "$exe não é o binário deste build"
    }
    foreach ($f in 'resources\adb\adb.exe', 'resources\windows\install-virtual-mic.ps1', 'resources\vcam\bezra-cam-x64.dll', 'resources\vcam\bezra-cam-x86.dll', 'uninstall.exe') {
        Check (Test-Path (Join-Path $instdir $f)) "${stage}: $f" "faltou $f em $instdir"
    }
    $u = Get-ItemProperty $UninstKey -ErrorAction SilentlyContinue
    Check ($u.DisplayVersion -eq $version) "${stage}: DisplayVersion" "DisplayVersion = '$($u.DisplayVersion)' (esperado $version)"
    Check ($u.InstallLocation -eq "`"$instdir`"") "${stage}: InstallLocation" "InstallLocation = '$($u.InstallLocation)'"
    Check ($u.UninstallString -eq "`"$instdir\uninstall.exe`"") "${stage}: UninstallString" "UninstallString = '$($u.UninstallString)'"
    Check ($u.MainBinaryName -eq 'bezra-mic.exe') "${stage}: MainBinaryName" "MainBinaryName = '$($u.MainBinaryName)'"
    Check ((Get-ItemProperty $ManuKey -ErrorAction SilentlyContinue).'(default)' -eq $instdir) "${stage}: pasta no registro" "$ManuKey sem a pasta"
    $e = Uninstall-Entries
    Check ($e.Count -eq 1) "${stage}: uma entrada de desinstalação" "entradas: $($e -join '; ')"
    foreach ($l in $lnks) {
        Check ((Lnk-Target $l) -eq $exe) "${stage}: atalho $(Split-Path -Leaf (Split-Path $l))" "$l -> '$(Lnk-Target $l)'"
    }
    $dll = Join-Path $instdir 'resources\vcam\bezra-cam-x64.dll'
    Check ((Cam-User) -eq $dll) "${stage}: Bezra Cam (usuário)" "HKCU = '$(Cam-User)'"
    Check ((Cam-Machine) -eq $dll) "${stage}: Bezra Cam (computador)" "HKLM = '$(Cam-Machine)'"
}

# Desinstala em silêncio e confere a remoção (as configurações ficam: sem /DELETEAPPDATA).
function Uninstall-And-Check([string] $stage) {
    $code = Run (Join-Path $instdir 'uninstall.exe') @('/S', "_?=$instdir") 300000
    Check ($code -eq 0) "${stage}: desinstalador" "código $code"
    Check (-not (Test-Path $exe)) "${stage}: .exe removido" "$exe continua"
    Check (-not (Test-Path (Join-Path $instdir 'resources'))) "${stage}: recursos removidos" "$instdir\resources continua"
    Check (-not (Test-Path $UninstKey)) "${stage}: entrada removida" "$UninstKey continua"
    Check ((Uninstall-Entries).Count -eq 0) "${stage}: nenhuma entrada" "entradas: $((Uninstall-Entries) -join '; ')"
    Check (-not (Test-Path $lnkStart)) "${stage}: atalho do Iniciar removido" "$lnkStart continua"
    Check (-not (Test-Path $lnkDesktop)) "${stage}: atalho da área de trabalho removido" "$lnkDesktop continua"
    Check (-not (Cam-User) -and -not (Cam-Machine)) "${stage}: Bezra Cam removida" "HKCU = '$(Cam-User)', HKLM = '$(Cam-Machine)'"
    # Com _?= o desinstalador roda no lugar e não consegue apagar a si mesmo (o instalador faz isso
    # quando chama o desinstalador; aqui, limpa o teste).
    Remove-Item -Force -ErrorAction SilentlyContinue (Join-Path $instdir 'uninstall.exe')
    Remove-Item -Force -Recurse -ErrorAction SilentlyContinue $instdir
}

if (Test-Path $UninstKey) { Fail 'Ambiente' 'o Bezra Mic já está instalado neste runner'; exit 1 }

# ------------------------------------------------------------------ 1) instalação limpa
Write-Host "== Instalação limpa ($version)"
$code = Run $Setup @('/S')
Check ($code -eq 0) 'limpa: instalador' "código $code"
Check-Installed 'limpa'
Uninstall-And-Check 'limpa'

# ------------------------------------------------------------------ 2) atualização da 1.3.6
Write-Host '== Atualização por cima da 1.3.6'
$old = Join-Path $env:RUNNER_TEMP 'bezra-old\BezraMic-Windows-Setup-1.3.6.exe'
New-Item -ItemType Directory -Force (Split-Path $old) | Out-Null
Invoke-WebRequest $OldUrl -OutFile $old
$got = (Get-FileHash $old -Algorithm SHA256).Hash.ToLowerInvariant()
if ($got -ne $OldSha256) { Fail 'Instalador 1.3.6' "SHA-256 não confere ($got)"; exit 1 }
$code = Run $old @('/S')
Check ($code -eq 0) 'antiga: instalador 1.3.6' "código $code"
Check ((Get-ItemProperty $UninstKey -ErrorAction SilentlyContinue).DisplayVersion -eq '1.3.6') 'antiga: versão 1.3.6' 'DisplayVersion da 1.3.6 não encontrada'
Check (Test-Path $exe) 'antiga: .exe' "a 1.3.6 não instalou em $exe"
# Atalhos criados pela 1.3.6: a atualização não cria atalhos novos, mas os que existem continuam valendo.
$oldLnks = @(@($lnkStart, $lnkDesktop) | Where-Object { (Lnk-Target $_) -eq $exe })
Note 'Atalhos da 1.3.6' ($oldLnks -join ', ')
Check ($oldLnks.Count -gt 0) 'antiga: atalhos' 'a 1.3.6 não criou atalhos'
Note 'Instalação 1.3.6' ((Get-ChildItem -Recurse $instdir | ForEach-Object { $_.FullName.Substring($instdir.Length + 1) }) -join ', ')

# Configurações do usuário (têm de sobreviver), dados do WebView2 (saem) e o instalador baixado
# pelo atualizador do app (fica).
New-Item -ItemType Directory -Force $cfgDir, (Join-Path $localDir 'EBWebView\Default'), (Join-Path $localDir 'updates') | Out-Null
$settings = Join-Path $cfgDir 'settings.json'
$settingsText = '{"teste_ci":"preservar","device_name":"PC de teste","port":48500}'
Set-Content -Path $settings -Value $settingsText -NoNewline -Encoding utf8
Set-Content -Path (Join-Path $localDir 'EBWebView\Default\x.txt') -Value 'x'
Set-Content -Path (Join-Path $localDir 'updates\BezraMic-Windows-Setup.exe') -Value 'x'
$settingsHash = (Get-FileHash $settings -Algorithm SHA256).Hash

# O app antigo aberto, como na atualização de verdade (ele chama o instalador e fecha).
$app = Start-Process -FilePath $exe -PassThru
$null = $app.Handle
Start-Sleep 8
$appRunning = -not $app.HasExited
if ($appRunning) { Note 'App 1.3.6' "aberto (PID $($app.Id)) durante a atualização" }
else { Note 'App 1.3.6' "fechou sozinho antes da atualização (código $($app.ExitCode)); teste segue sem ele" }

$code = Run $Setup @('/S', '/UPDATE')
Check ($code -eq 0) 'atualização: instalador' "código $code"
if ($appRunning) {
    Start-Sleep 2
    Check ($app.HasExited) 'atualização: app antigo fechado' "PID $($app.Id) continua aberto"
}
Get-Process bezra-mic -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Check-Installed 'atualização' $oldLnks
Check ((Test-Path $settings) -and (Get-FileHash $settings -Algorithm SHA256).Hash -eq $settingsHash) 'atualização: settings.json preservado' "conteúdo: '$(Get-Content -Raw $settings -ErrorAction SilentlyContinue)'"
Check (-not (Test-Path (Join-Path $localDir 'EBWebView'))) 'atualização: dados do WebView2 removidos' 'EBWebView continua'
Check (Test-Path (Join-Path $localDir 'updates')) 'atualização: pasta updates mantida' 'updates foi apagada'
$stale = @(Get-ChildItem $instdir -Filter '*.old*' -Recurse -ErrorAction SilentlyContinue | ForEach-Object { $_.Name })
if ($stale.Count) { Note 'Atualização' "arquivos antigos renomeados (apagados na reinicialização): $($stale -join ', ')" }

# Atualizar de novo pela mesma versão (o app pode reinstalar a versão atual): não pode quebrar.
$code = Run $Setup @('/S', '/UPDATE')
Check ($code -eq 0) 'reinstalação: instalador' "código $code"
Check-Installed 'reinstalação' $oldLnks

Uninstall-And-Check 'atualização'
Check ((Test-Path $settings) -and (Get-FileHash $settings -Algorithm SHA256).Hash -eq $settingsHash) 'desinstalação: settings.json mantido' 'as configurações foram apagadas sem /DELETEAPPDATA'

if ($failed) { exit 1 }
Write-Host 'Instalador: todos os testes passaram'

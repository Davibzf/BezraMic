# Teste de ponta a ponta da Bezra Cam no Windows (GitHub Actions, windows-latest).
#
# 1. registra a DLL de 64 bits pelo app de exemplo (API Rust register_elevated) e a de 32 bits
#    pelo regsvr32 do SysWOW64;
# 2. confere que o ffmpeg (DirectShow) lista "Bezra Cam";
# 3. captura com a câmera aberta ANTES do envio começar (tem de funcionar e dar preto);
# 4. inicia o envio de barras coloridas e captura: o quadro tem de ter cor (não preto);
# 5. repete a lista/captura com o registro só do usuário (HKCU, sem administrador).
#
# Falhas viram anotações ::error:: (os logs dos jobs exigem login para ler).
param(
    [Parameter(Mandatory)] [string] $Dll64,
    [Parameter(Mandatory)] [string] $Dll86,
    [Parameter(Mandatory)] [string] $Demo
)

$ErrorActionPreference = 'Stop'
$Clsid = '{4D4E7DB2-F31B-466F-AE5A-D6B930FB4128}'
$Work = Join-Path $env:RUNNER_TEMP 'bezra-cam-test'
New-Item -ItemType Directory -Force $Work | Out-Null
$script:failures = @()
$script:summary = New-Object System.Collections.Generic.List[string]

function Esc([string] $s) { $s -replace '%', '%25' -replace "`r", '%0D' -replace "`n", '%0A' }
# O GitHub guarda só 10 anotações de cada tipo por passo: as notas viram um resumo único no fim.
function Note([string] $title, [string] $msg) { Write-Output "[$title] $msg"; $script:summary.Add("[$title] $msg") }
function Fail([string] $title, [string] $msg) {
    Write-Output "::error title=$title::$(Esc $msg)"
    $script:failures += $title
}

function Run-Wait([string] $exe, [string[]] $argv) {
    $p = Start-Process -FilePath $exe -ArgumentList $argv -Wait -PassThru -NoNewWindow
    return $p.ExitCode
}

function List-Devices {
    $out = & ffmpeg -hide_banner -list_devices true -f dshow -i dummy 2>&1 | Out-String
    return $out
}

# Captura alguns quadros (reduzidos para 320x180 RGB) e devolve estatísticas do último.
function Capture([string] $tag, [int] $frames = 15) {
    $raw = Join-Path $Work "$tag.raw"
    Remove-Item $raw -ErrorAction SilentlyContinue
    $log = & ffmpeg -hide_banner -loglevel warning -y -f dshow -rtbufsize 64M -i 'video=Bezra Cam' `
        -frames:v $frames -vf 'scale=320:180' -pix_fmt rgb24 -f rawvideo $raw 2>&1 | Out-String
    $code = $LASTEXITCODE
    $frameLen = 320 * 180 * 3
    if ($code -ne 0 -or -not (Test-Path $raw) -or (Get-Item $raw).Length -lt $frameLen) {
        return [pscustomobject]@{ ok = $false; log = "ffmpeg código $code`n$log"; mean = 0; distinct = 0; frames = 0 }
    }
    $bytes = [IO.File]::ReadAllBytes($raw)
    $n = [math]::Floor($bytes.Length / $frameLen)
    $off = ($n - 1) * $frameLen
    $sum = 0L
    $colors = New-Object 'System.Collections.Generic.HashSet[int]'
    for ($i = $off; $i -lt $off + $frameLen; $i += 3) {
        $sum += [int]$bytes[$i] + [int]$bytes[$i + 1] + [int]$bytes[$i + 2]
        [void]$colors.Add((([int]$bytes[$i] -shr 4) -shl 8) -bor (([int]$bytes[$i + 1] -shr 4) -shl 4) -bor ([int]$bytes[$i + 2] -shr 4))
    }
    # amostra do pixel central (para o log)
    $c = $off + (90 * 320 + 160) * 3
    return [pscustomobject]@{
        ok = $true; log = $log; frames = $n
        mean = [math]::Round($sum / ($frameLen), 1)
        distinct = $colors.Count
        center = "$($bytes[$c]),$($bytes[$c + 1]),$($bytes[$c + 2])"
    }
}

function Start-Sender([string] $tag, [int] $seconds) {
    $p = Start-Process -FilePath $Demo -PassThru -NoNewWindow `
        -ArgumentList @('--dll', "`"$Dll64`"", '--seconds', "$seconds", '--input', '720x1280', '--require-connection') `
        -RedirectStandardOutput (Join-Path $Work "$tag.out") -RedirectStandardError (Join-Path $Work "$tag.err")
    Start-Sleep -Seconds 3
    return $p
}

function Sender-Log([string] $tag) {
    (Get-Content (Join-Path $Work "$tag.out") -Raw -ErrorAction SilentlyContinue) + (Get-Content (Join-Path $Work "$tag.err") -Raw -ErrorAction SilentlyContinue)
}

# Teste completo com o registro atual: lista, captura sem envio, captura com envio.
function Test-Camera([string] $scope, [bool] $mustWork) {
    $list = List-Devices
    if ($list -notmatch 'Bezra Cam') {
        if ($mustWork) { Fail "Lista ($scope)" "ffmpeg não listou a Bezra Cam:`n$list" }
        else { Note "Lista ($scope)" "Bezra Cam NÃO aparece com registro $scope." }
        return $false
    }
    Note "Lista ($scope)" 'ffmpeg (DirectShow) lista a Bezra Cam.'

    $idle = Capture "idle-$scope" 5
    if (-not $idle.ok) { Fail "Sem envio ($scope)" "Captura antes do envio falhou: $($idle.log)" }
    elseif ($idle.mean -gt 5) { Fail "Sem envio ($scope)" "Esperava preto antes do envio; média $($idle.mean)" }
    else { Note "Sem envio ($scope)" "Câmera abre antes do envio: $($idle.frames) quadros pretos (média $($idle.mean))." }

    $tag = "sender-$scope"
    $p = Start-Sender $tag 20
    $live = Capture "live-$scope" 30
    $p.WaitForExit(60000) | Out-Null
    $slog = Sender-Log $tag
    if (-not $live.ok) {
        Fail "Captura ($scope)" "Captura com envio falhou: $($live.log)`nRemetente:`n$slog"
    } elseif ($live.mean -lt 30 -or $live.distinct -lt 8) {
        Fail "Captura ($scope)" "Quadro sem imagem: média $($live.mean), cores $($live.distinct), centro $($live.center)`nRemetente:`n$slog"
    } else {
        Note "Captura ($scope)" "OK: $($live.frames) quadros, média $($live.mean), $($live.distinct) cores, centro RGB $($live.center)."
    }
    if ($p.ExitCode -ne 0) { Fail "Remetente ($scope)" "bezra_cam_demo saiu com $($p.ExitCode):`n$slog" }
    else { Note "Remetente ($scope)" ($slog.Trim()) }
    return $true
}

# --- ffmpeg ---------------------------------------------------------------------------------
if (-not (Get-Command ffmpeg -ErrorAction SilentlyContinue)) {
    Write-Output 'ffmpeg não está no runner; instalando pelo Chocolatey...'
    choco install ffmpeg -y --no-progress | Out-Null
    $env:PATH = [Environment]::GetEnvironmentVariable('PATH', 'Machine') + ';' + $env:PATH
}
Write-Output ((& ffmpeg -hide_banner -version 2>&1 | Select-Object -First 1) | Out-String)

# --- 1. registro no computador (API Rust register_elevated + regsvr32 32 bits) -----------------
$p = Start-Process -FilePath $Demo -ArgumentList @('--dll', "`"$Dll64`"", '--seconds', '0', '--register') `
    -Wait -PassThru -NoNewWindow -RedirectStandardOutput "$Work\reg.out" -RedirectStandardError "$Work\reg.err"
$regLog = (Get-Content "$Work\reg.out" -Raw) + (Get-Content "$Work\reg.err" -Raw)
$inproc = (Get-ItemProperty "HKLM:\SOFTWARE\Classes\CLSID\$Clsid\InprocServer32" -ErrorAction SilentlyContinue).'(default)'
if ($p.ExitCode -ne 0 -or -not $inproc) { Fail 'Registro x64' "register_elevated falhou ($($p.ExitCode)): $regLog" }
else { Note 'Registro x64' "HKLM InprocServer32 = $inproc" }

$code = Run-Wait "$env:WINDIR\SysWOW64\regsvr32.exe" @('/s', "`"$Dll86`"")
$inproc86 = (Get-ItemProperty "HKLM:\SOFTWARE\WOW6432Node\Classes\CLSID\$Clsid\InprocServer32" -ErrorAction SilentlyContinue).'(default)'
if ($code -ne 0 -or -not $inproc86) { Fail 'Registro x86' "regsvr32 32 bits: código $code" }
else { Note 'Registro x86' "WOW6432Node InprocServer32 = $inproc86" }
$friendly = (Get-ItemProperty "HKLM:\SOFTWARE\Classes\CLSID\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\Instance\Bezra Cam" -ErrorAction SilentlyContinue).FriendlyName
Note 'Categoria' "VideoInputDeviceCategory FriendlyName = '$friendly'"

# --- 2-4. teste com registro do computador ---------------------------------------------------
[void](Test-Camera 'computador' $true)

# --- 5. só usuário (HKCU) ----------------------------------------------------------------------
[void](Run-Wait "$env:WINDIR\System32\regsvr32.exe" @('/s', '/u', "`"$Dll64`""))
[void](Run-Wait "$env:WINDIR\SysWOW64\regsvr32.exe" @('/s', '/u', "`"$Dll86`""))
if (Test-Path "HKLM:\SOFTWARE\Classes\CLSID\$Clsid") { Fail 'Remoção' 'CLSID continua em HKLM após regsvr32 /u' }
$p = Start-Process -FilePath $Demo -ArgumentList @('--dll', "`"$Dll64`"", '--seconds', '0', '--register-user') `
    -Wait -PassThru -NoNewWindow -RedirectStandardOutput "$Work\regu.out" -RedirectStandardError "$Work\regu.err"
[void](Run-Wait "$env:WINDIR\SysWOW64\regsvr32.exe" @('/s', '/n', '/i:user', "`"$Dll86`""))
$userInproc = (Get-ItemProperty "HKCU:\Software\Classes\CLSID\$Clsid\InprocServer32" -ErrorAction SilentlyContinue).'(default)'
$userInproc86 = (Get-ItemProperty "HKCU:\Software\Classes\WOW6432Node\CLSID\$Clsid\InprocServer32" -ErrorAction SilentlyContinue).'(default)'
if ($userInproc -ne "$Dll64" -or $userInproc86 -ne "$Dll86") {
    Fail 'Registro usuário x86' "HKCU x64 = '$userInproc' (esperado $Dll64), x86 = '$userInproc86' (esperado $Dll86)"
}
$userInst = Test-Path "HKCU:\Software\Classes\CLSID\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\Instance\Bezra Cam"
if ($p.ExitCode -ne 0 -or -not $userInproc) {
    Fail 'Registro usuário' "register_user falhou ($($p.ExitCode)): $((Get-Content "$Work\regu.out" -Raw) + (Get-Content "$Work\regu.err" -Raw))"
} else {
    Note 'Registro usuário' "HKCU InprocServer32 = $userInproc; instância na categoria: $userInst"
    $whoami = (whoami /groups | Select-String 'Mandatory Label') -join ' '
    Note 'Integridade' $whoami
    if (-not (Test-Camera 'usuario' $false)) {
        # Processos elevados (o runner roda como administrador) ignoram registros COM por usuário.
        # Repete a lista num processo de usuário comum (integridade média), como o Discord/Chrome.
        $bat = Join-Path $Work 'list-basic.cmd'
        $outf = Join-Path $Work 'list-basic.txt'
        $ff = (Get-Command ffmpeg).Source
        Set-Content -Path $bat -Encoding ascii -Value @(
            '@echo off',
            "whoami /groups | findstr /c:`"Mandatory Label`" > `"$outf`"",
            "`"$ff`" -hide_banner -list_devices true -f dshow -i dummy >> `"$outf`" 2>&1",
            "echo FIM >> `"$outf`""
        )
        Remove-Item $outf -ErrorAction SilentlyContinue
        & runas.exe /trustlevel:0x20000 "`"$bat`"" | Out-Null
        $deadline = (Get-Date).AddSeconds(60)
        while ((Get-Date) -lt $deadline -and -not ((Test-Path $outf) -and ((Get-Content $outf -Raw) -match 'FIM'))) { Start-Sleep 1 }
        $basic = Get-Content $outf -Raw -ErrorAction SilentlyContinue
        $label = ($basic -split "`n" | Select-String 'Mandatory Label' | Select-Object -First 1) -replace '\s+', ' '
        if ($basic -match 'Bezra Cam') { Note 'Lista (usuario, comum)' "Bezra Cam aparece para processo comum com registro só do usuário. $label" }
        else { Note 'Lista (usuario, comum)' "Bezra Cam NÃO aparece nem para processo comum. $label`n$basic" }
    }
}
[void](Run-Wait "$env:WINDIR\System32\regsvr32.exe" @('/s', '/u', '/n', '/i:user', "`"$Dll64`""))
[void](Run-Wait "$env:WINDIR\SysWOW64\regsvr32.exe" @('/s', '/u', '/n', '/i:user', "`"$Dll86`""))
if (Test-Path "HKCU:\Software\Classes\CLSID\$Clsid") { Fail 'Remoção usuário' 'CLSID continua em HKCU após /u /i:user' }

Write-Output "::notice title=Resumo Bezra Cam::$(Esc ($script:summary -join "`n"))"
if ($script:failures.Count -gt 0) {
    Write-Output "Falhas: $($script:failures -join ', ')"
    exit 1
}
Write-Output 'Bezra Cam: todos os testes passaram.'

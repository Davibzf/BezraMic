# Bezra Mic: instala o microfone virtual (VB-CABLE, gratuito, da VB-Audio).
#
# Baixa o pacote oficial direto do site da VB-Audio, confere a assinatura digital do instalador
# e o executa em modo silencioso. O Windows pede duas confirmações: permissão de administrador
# e a instalação do driver de áudio.
#
# Última linha da saída (lida pelo app): ALREADY | INSTALLED | DOWNLOAD_FAILED | BAD_SIGNATURE |
# SETUP_NOT_FOUND | CANCELLED | NOT_DETECTED <código> | ERROR <mensagem>

$ErrorActionPreference = 'Stop'
$tmp = $null
$lock = $null
$ProgressPreference = 'SilentlyContinue' # a barra de progresso deixa o download muito lento no PS 5.1

function Test-Cable {
    try {
        $d = Get-CimInstance Win32_SoundDevice -ErrorAction Stop | Where-Object { $_.Name -like '*VB-Audio*Cable*' }
        return [bool]$d
    } catch { return $false }
}

try {
    if (Test-Cable) { Write-Output 'ALREADY'; exit 0 }

    # garante TLS 1.2 sem desligar o que o sistema já permite (ex.: TLS 1.3)
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    $tmp = Join-Path $env:TEMP ('bezramic-vbcable-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tmp | Out-Null
    $zip = Join-Path $tmp 'vbcable.zip'

    # 1) endereço do pacote atual (lido da página oficial), com alternativas conhecidas
    $base = [Uri]'https://vb-audio.com/Cable/'
    $urls = New-Object System.Collections.Generic.List[string]
    try {
        $page = Invoke-WebRequest -Uri $base -UseBasicParsing -TimeoutSec 20
        foreach ($l in $page.Links) {
            $h = [string]$l.href
            if ($h -match 'VBCABLE_Driver_Pack\d+\.zip$') { $urls.Add(([Uri]::new($base, $h)).AbsoluteUri) }
        }
    } catch { }
    foreach ($v in 45, 44, 43) { $urls.Add("https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack$v.zip") }

    $ok = $false
    foreach ($u in ($urls | Select-Object -Unique)) {
        $host_ = ([Uri]$u).Host
        if ($host_ -ne 'vb-audio.com' -and -not $host_.EndsWith('.vb-audio.com')) { continue }
        try {
            Invoke-WebRequest -Uri $u -OutFile $zip -UseBasicParsing -TimeoutSec 180
            if ((Get-Item $zip).Length -gt 100KB) { $ok = $true; break }
        } catch { }
    }
    if (-not $ok) { Write-Output 'DOWNLOAD_FAILED'; exit 2 }

    # 2) extrai e localiza o instalador
    Expand-Archive -Path $zip -DestinationPath $tmp -Force
    $name = if ([Environment]::Is64BitOperatingSystem) { 'VBCABLE_Setup_x64.exe' } else { 'VBCABLE_Setup.exe' }
    $setup = Get-ChildItem -Path $tmp -Recurse -Filter $name | Select-Object -First 1
    if (-not $setup) { Write-Output 'SETUP_NOT_FOUND'; exit 3 }

    # 3) só executa se for o instalador assinado pela VB-Audio. O arquivo fica aberto só para
    #    leitura (sem permitir escrita/exclusão por outros processos) da conferência até o fim da
    #    instalação, para não ser trocado no meio do caminho.
    $lock = [IO.File]::Open($setup.FullName, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    $sig = Get-AuthenticodeSignature -FilePath $setup.FullName
    $signer = $null
    if ($sig.SignerCertificate) {
        # nome comum (CN) exato do certificado, não um trecho qualquer do "Subject"
        $signer = $sig.SignerCertificate.GetNameInfo([Security.Cryptography.X509Certificates.X509NameType]::SimpleName, $false)
    }
    $publishers = @('Vincent Burel', 'VB-Audio Software', 'VB-AUDIO Software')
    if ($sig.Status -ne 'Valid' -or -not ($publishers -contains $signer)) {
        Write-Output 'BAD_SIGNATURE'; exit 4
    }

    # 4) instala em modo silencioso, como administrador
    try {
        $p = Start-Process -FilePath $setup.FullName -ArgumentList '-i', '-h' -WorkingDirectory $setup.DirectoryName -Verb RunAs -Wait -PassThru
    } catch {
        Write-Output 'CANCELLED'; exit 5
    } finally {
        $lock.Dispose(); $lock = $null
    }

    # o Windows leva alguns segundos para registrar o dispositivo novo
    for ($i = 0; $i -lt 15; $i++) {
        if (Test-Cable) { Write-Output 'INSTALLED'; exit 0 }
        Start-Sleep -Seconds 1
    }
    Write-Output ("NOT_DETECTED " + $p.ExitCode); exit 6
} catch {
    Write-Output ("ERROR " + $_.Exception.Message); exit 9
} finally {
    if ($lock) { $lock.Dispose() }
    if ($tmp -and (Test-Path $tmp)) { Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue }
}

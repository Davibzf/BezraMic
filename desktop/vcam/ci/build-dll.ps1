# Compila a DLL da Bezra Cam (x64 e x86) com o MSVC e copia para desktop/vcam/bin
# (de onde o Tauri empacota em resources/vcam). Uso: pwsh desktop/vcam/ci/build-dll.ps1
$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..')
$src = Join-Path $root 'softcam'
$bin = Join-Path $root 'bin'
$build = Join-Path ([IO.Path]::GetTempPath()) 'bezra-cam-build'

foreach ($arch in @(@('x64', 'x64'), @('x86', 'Win32'))) {
    $dir = Join-Path $build $arch[0]
    $log = Join-Path $build "$($arch[0]).log"
    New-Item -ItemType Directory -Force $dir | Out-Null
    & cmake -S $src -B $dir -A $arch[1] *>&1 | Tee-Object -FilePath $log
    if ($LASTEXITCODE -eq 0) { & cmake --build $dir --config Release *>&1 | Tee-Object -FilePath $log -Append }
    if ($LASTEXITCODE -ne 0) {
        $errs = Select-String -Path $log -Pattern 'error|erro' | Select-Object -First 25 | ForEach-Object { $_.Line }
        Write-Output "::error title=DLL $($arch[0])::$(($errs -join "`n") -replace '%','%25' -replace "`r",'%0D' -replace "`n",'%0A')"
        exit 1
    }
    Copy-Item (Join-Path $dir "out\bezra-cam-$($arch[0]).dll") $bin -Force
}
Get-ChildItem $bin -Filter *.dll | ForEach-Object { Write-Output "$($_.Name): $($_.Length) bytes" }

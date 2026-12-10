# OpenSpeak kurulum dosyasını üretir: dagitim\OpenSpeak-Kurulum.exe
#
#   powershell -ExecutionPolicy Bypass -File kurulum\derle.ps1            # sadece derle
#   powershell -ExecutionPolicy Bypass -File kurulum\derle.ps1 -Yayinla   # derle + GitHub'a sürüm olarak yükle
#
# Sürüm numarası Cargo.toml'daki [workspace.package] version'dan alınır. Yeni sürüm yayınlamadan önce
# orayı artır (ör. 0.1.0 -> 0.1.1); aynı sürüm tekrar yayınlanırsa GitHub'daki dosya güncellenir.
param([switch]$Yayinla)
$ErrorActionPreference = "Stop"
$kok = Split-Path -Parent $PSScriptRoot
Set-Location $kok
$env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User')

$surum = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
Write-Output "== OpenSpeak $surum derleniyor"
cargo build --release -p uygulama
if ($LASTEXITCODE -ne 0) { throw "derleme başarısız" }

$iscc = @("$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe", "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
    "C:\Program Files\Inno Setup 6\ISCC.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw "Inno Setup yok: winget install JRSoftware.InnoSetup --scope user" }
& $iscc /Qp "/DSurum=$surum" kurulum\openspeak.iss
if ($LASTEXITCODE -ne 0) { throw "kurulum dosyası üretilemedi" }
$cikti = Join-Path $kok "dagitim\OpenSpeak-Kurulum.exe"
Write-Output ("== Hazır: {0} ({1:N1} MB)" -f $cikti, ((Get-Item $cikti).Length / 1MB))

if ($Yayinla) {
    $etiket = "v$surum"
    $notlar = Join-Path $PSScriptRoot "surum-notu.md"
    # (PowerShell 5.1'de gh'nin hata çıktısı betiği durdurmasın diye cmd üzerinden soruluyor.)
    cmd /c "gh release view $etiket >nul 2>nul"
    if ($LASTEXITCODE -eq 0) {
        gh release upload $etiket $cikti --clobber
    } else {
        gh release create $etiket $cikti --title "OpenSpeak $surum" --notes-file $notlar --latest
    }
    if ($LASTEXITCODE -ne 0) { throw "GitHub'a yüklenemedi" }
    Write-Output "== GitHub'da yayınlandı: $etiket"
}

# OpenSpeak simgesini üretir: crates\uygulama\simge\openspeak.png (256 px) ve openspeak.ico (16-256 px).
# Çalıştırma: powershell -ExecutionPolicy Bypass -File kurulum\simge-uret.ps1
Add-Type -AssemblyName System.Drawing
$kok = Split-Path -Parent $PSScriptRoot
$hedef = Join-Path $kok "crates\uygulama\simge"
New-Item -ItemType Directory -Force $hedef | Out-Null

function Ciz([int]$boy) {
    $bmp = New-Object System.Drawing.Bitmap $boy, $boy
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = 'AntiAlias'
    $g.Clear([System.Drawing.Color]::Transparent)
    $o = $boy / 256.0
    # Yuvarlak köşeli mavi kare
    $yol = New-Object System.Drawing.Drawing2D.GraphicsPath
    $r = 56 * $o; $k = 8 * $o; $s = 240 * $o
    $yol.AddArc($k, $k, $r, $r, 180, 90); $yol.AddArc($k + $s - $r, $k, $r, $r, 270, 90)
    $yol.AddArc($k + $s - $r, $k + $s - $r, $r, $r, 0, 90); $yol.AddArc($k, $k + $s - $r, $r, $r, 90, 90)
    $yol.CloseFigure()
    $g.FillPath((New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 88, 101, 242))), $yol)
    # Beyaz konuşma balonu
    $beyaz = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::White)
    $balon = New-Object System.Drawing.Drawing2D.GraphicsPath
    $bx = 44 * $o; $by = 52 * $o; $bw = 168 * $o; $bh = 120 * $o; $br = 44 * $o
    $balon.AddArc($bx, $by, $br, $br, 180, 90); $balon.AddArc($bx + $bw - $br, $by, $br, $br, 270, 90)
    $balon.AddArc($bx + $bw - $br, $by + $bh - $br, $br, $br, 0, 90); $balon.AddArc($bx, $by + $bh - $br, $br, $br, 90, 90)
    $balon.CloseFigure()
    $g.FillPath($beyaz, $balon)
    $kuyruk = [System.Drawing.PointF[]]@(
        (New-Object System.Drawing.PointF (84 * $o), (166 * $o)),
        (New-Object System.Drawing.PointF (72 * $o), (210 * $o)),
        (New-Object System.Drawing.PointF (124 * $o), (168 * $o)))
    $g.FillPolygon($beyaz, $kuyruk)
    # Ses dalgası çubukları
    $mavi = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 88, 101, 242))
    $cubuklar = @(@(78, 36), @(103, 64), @(128, 84), @(153, 64), @(178, 36))
    foreach ($c in $cubuklar) {
        $x = ($c[0] - 7) * $o; $h = $c[1] * $o; $w = 14 * $o; $y = (112 * $o) - $h / 2
        $cp = New-Object System.Drawing.Drawing2D.GraphicsPath
        $cp.AddArc($x, $y, $w, $w, 180, 180); $cp.AddArc($x, $y + $h - $w, $w, $w, 0, 180); $cp.CloseFigure()
        $g.FillPath($mavi, $cp)
    }
    $g.Dispose()
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    if ($boy -eq 256) { $bmp.Save((Join-Path $hedef "openspeak.png"), [System.Drawing.Imaging.ImageFormat]::Png) }
    $bmp.Dispose()
    return , $ms.ToArray()
}

# ICO: PNG sıkıştırılmış girdiler (Windows Vista+).
$boylar = 16, 24, 32, 48, 64, 128, 256
$pngler = @(); foreach ($b in $boylar) { $pngler += , (Ciz $b) }
$ms = New-Object System.IO.MemoryStream
$w = New-Object System.IO.BinaryWriter $ms
$w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$boylar.Count)
$ofset = 6 + 16 * $boylar.Count
for ($i = 0; $i -lt $boylar.Count; $i++) {
    $b = $boylar[$i]; $v = $pngler[$i]
    $w.Write([byte]($b % 256)); $w.Write([byte]($b % 256)); $w.Write([byte]0); $w.Write([byte]0)
    $w.Write([uint16]1); $w.Write([uint16]32); $w.Write([uint32]$v.Length); $w.Write([uint32]$ofset)
    $ofset += $v.Length
}
foreach ($v in $pngler) { $w.Write($v) }
$w.Flush()
[System.IO.File]::WriteAllBytes((Join-Path $hedef "openspeak.ico"), $ms.ToArray())
Write-Output "Simge yazıldı: $hedef"

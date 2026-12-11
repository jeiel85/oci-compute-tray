# 앱 아이콘 원본(1024px PNG)을 그린다. 이후 `npx tauri icon assets/icon-source.png`로 각 크기를 만든다.
# 도안: 둥근 사각형 배경 위 서버 두 단 + 상태 점. 특정 회사 로고를 본뜨지 않는다.
Add-Type -AssemblyName System.Drawing
$size = 1024
$bmp = New-Object System.Drawing.Bitmap $size, $size
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.SmoothingMode = 'AntiAlias'
$g.Clear([System.Drawing.Color]::Transparent)

function RoundRect($x, $y, $w, $h, $r) {
  $p = New-Object System.Drawing.Drawing2D.GraphicsPath
  $p.AddArc($x, $y, $r, $r, 180, 90)
  $p.AddArc($x + $w - $r, $y, $r, $r, 270, 90)
  $p.AddArc($x + $w - $r, $y + $h - $r, $r, $r, 0, 90)
  $p.AddArc($x, $y + $h - $r, $r, $r, 90, 90)
  $p.CloseFigure()
  return $p
}

$m = 48; $w = $size - 2 * $m
$bg = [System.Drawing.Drawing2D.LinearGradientBrush]::new([System.Drawing.Point]::new(0, 0), [System.Drawing.Point]::new($size, $size), [System.Drawing.Color]::FromArgb(255, 20, 184, 166), [System.Drawing.Color]::FromArgb(255, 67, 56, 202))
$g.FillPath($bg, (RoundRect $m $m $w $w 220))

# 서버 두 단
$white = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(245, 255, 255, 255))
$dim = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 49, 46, 129))
foreach ($top in @(300, 560)) {
  $g.FillPath($white, (RoundRect 200 $top 624 200 70))
  $g.FillEllipse($dim, 270, $top + 70, 60, 60)
  $g.FillRectangle($dim, 400, $top + 88, 330, 24)
}

# 상태 점
$dot = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 34, 197, 94))
$g.FillEllipse([System.Drawing.Brushes]::White, 700, 130, 200, 200)
$g.FillEllipse($dot, 732, 162, 136, 136)

$out = Join-Path $PSScriptRoot 'icon-source.png'
$bmp.Save($out, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()
Write-Output $out

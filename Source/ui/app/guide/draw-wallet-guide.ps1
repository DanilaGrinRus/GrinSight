param(
    [string]$Output = (Join-Path $PSScriptRoot '../ui/assets/help')
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$copy = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'copy.json') -Encoding UTF8 -Raw | ConvertFrom-Json
$logo = [Drawing.Bitmap]::FromFile((Join-Path $PSScriptRoot '../images/icon.png'))
$null = New-Item -ItemType Directory -Path $Output -Force
$colours = @{}
$fonts = @{}
$centre = [Drawing.StringFormat]::new()
$centre.Alignment = 'Center'
$centre.LineAlignment = 'Center'
$body = [Drawing.StringFormat]::new()
$body.FormatFlags = 'LineLimit'

function Colour([string]$hex) {
    if (!$colours.ContainsKey($hex)) {
        $colours[$hex] = [Drawing.SolidBrush]::new([Drawing.ColorTranslator]::FromHtml($hex))
    }
    $colours[$hex]
}

function Font([int]$size, [bool]$bold) {
    $key = "$family-$size-$bold"
    if (!$fonts.ContainsKey($key)) {
        $style = if ($bold) { 'Bold' } else { 'Regular' }
        $fonts[$key] = [Drawing.Font]::new($family, $size, $style, 'Pixel')
    }
    $fonts[$key]
}

function Rect([float]$x, [float]$y, [float]$w, [float]$h) {
    [Drawing.RectangleF]::new($x, $y, $w, $h)
}

function Line([int]$x, [int]$y, [int]$x2, [int]$y2) {
    $graphics.DrawLine($edge, $x, $y, $x2, $y2)
}

function Card([int]$x, [int]$y, [int]$w, [int]$h, [string]$fill = '#111D2D', [int]$r = 16) {
    $d = $r * 2
    $path = [Drawing.Drawing2D.GraphicsPath]::new()
    try {
        $path.AddArc($x, $y, $d, $d, 180, 90)
        $path.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
        $path.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
        $path.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
        $path.CloseFigure()
        $graphics.FillPath((Colour $fill), $path)
        $graphics.DrawPath($edge, $path)
    } finally {
        $path.Dispose()
    }
}

function Label([string]$str, [int]$x, [int]$y, [int]$size = 22, [string]$hex = '#E8F0FB', [bool]$bold = $false) {
    $graphics.DrawString($str, (Font $size $bold), (Colour $hex), [float]$x, [float]$y)
}

function Button([string]$str, [int]$x, [int]$y, [int]$w, [int]$h = 42, [bool]$primary = $false) {
    $fill = if ($primary) { '#61B2FB' } else { '#101A29' }
    $ink = if ($primary) { '#071321' } else { '#E8F0FB' }
    Card $x $y $w $h $fill 9
    $size = 19
    while ($graphics.MeasureString($str, (Font $size $true)).Width -gt ($w - 10) -and $size -gt 13) { $size-- }
    $graphics.DrawString($str, (Font $size $true), (Colour $ink), (Rect $x $y $w $h), $centre)
}

function Dot([int]$x, [int]$y, [string]$colour = '#3AD6A2') {
    $graphics.FillEllipse((Colour $colour), $x, $y, 10, 10)
}

function Marker([int]$number, [int]$x, [int]$y) {
    $graphics.FillEllipse((Colour '#80CBFF'), $x, $y, 34, 34)
    $graphics.DrawString(('{0:D2}' -f $number), (Font 16 $true), (Colour '#091828'), (Rect $x $y 34 34), $centre)
}

# The compact screen labels come from the app's catalogues, just like the UI.
function Read-Catalogue([string]$lang) {
    $translated = @{}
    if ($lang -ne 'en') {
        $path = Join-Path $PSScriptRoot "../lang/$lang/LC_MESSAGES/fly-ui.po"
        $msgid = ''
        foreach ($line in Get-Content -LiteralPath $path -Encoding UTF8) {
            if ($line -match '^msgid (".*")$') {
                $msgid = $matches[1] | ConvertFrom-Json
            } elseif ($msgid -and $line -match '^msgstr (".*")$') {
                $value = $matches[1] | ConvertFrom-Json
                if ($value) { $translated[$msgid] = $value }
                $msgid = ''
            }
        }
    }
    if ($lang -eq 'ru') {
        $translated['Block headers'] = 'Заголовки блоков'
        $translated['Network state'] = 'Состояние сети'
        $translated['Blocks'] = 'Блоки'
        $translated['Tip'] = 'Вершина'
        $translated['Wallet'] = 'Кошелёк'
    }
    $translated
}

function Tr([string]$source) {
    if ($lang -eq 'en') { return $source }
    if (!$catalogue.ContainsKey($source)) { throw "Missing $lang guide label: $source" }
    $catalogue[$source]
}

function Draw-Sample {
    Card 38 144 1424 806 '#0C1421'
    $graphics.DrawImage($logo, 60, 162, 35, 35)
    Label 'GrinSight' 104 166 25 '#E8F0FB' $true
    Label 'Alex' 230 173 17 '#B0C4D9'
    Button 'MAINNET' 284 162 120 34
    Marker 1 416 162
    Label 'v0.4.8' 607 169 18 '#B0C4D9'
    Button (Tr 'Updates') 713 157 145
    Marker 2 670 161
    Button ((Tr 'Problems') + ' 1') 867 157 155
    Marker 3 1033 161
    Button (Tr 'Help') 1083 157 92
    Button (Tr 'Settings') 1182 157 122
    Button (Tr 'Lock') 1311 157 126
    Marker 4 1128 193

    Marker 5 60 209
    Label (Tr 'Wallet files have shared access') 104 214 21 '#FFC65E'
    Button (Tr 'Check access') 865 205 190 39

    Card 58 258 808 256
    Label (Tr 'Available') 77 276 22 '#B0C4D9'
    Marker 6 807 272
    Label '24.137' 74 312 60 '#E8F0FB' $true
    Label 'GRIN' 273 347 25 '#B0C4D9'
    Button (Tr 'Details') 583 358 116 39
    Button (Tr 'Outputs') 711 358 130 39
    Button (Tr 'Send') 76 437 367 54 $true
    Button (Tr 'Receive') 476 437 365 54
    Marker 7 442 447

    Card 879 258 563 256
    Label (Tr 'Connection and synchronisation') 898 270 21 '#E8F0FB' $true
    Marker 8 1394 270
    Button (Tr 'Tor bridges') 899 308 247 37
    Button (Tr 'Nostr relays') 1163 308 257 37
    Dot 901 362
    Label (Tr 'Ready to use') 920 354 24 '#3AD6A2' $true
    Label 'Tor' 1252 359 18 '#B0C4D9'
    Dot 1295 366 '#61B2FB'
    Label 'Nostr' 1321 359 18 '#B0C4D9'
    Dot 1403 366 '#61B2FB'
    Line 898 392 1420 392
    $stages = @('Block headers', 'Network state', 'Blocks', 'Tip', 'Wallet')
    for ($i = 0; $i -lt $stages.Count; $i++) {
        $x = if ($i % 2 -eq 0) { 899 } else { 1148 }
        $y = 404 + [Math]::Floor($i / 2) * 33
        Dot $x ($y + 7)
        Label (Tr $stages[$i]) ($x + 18) $y 19 '#B0C4D9'
    }
    Marker 9 1394 456

    Card 58 528 470 198
    Label (Tr 'My details') 76 540 23 '#E8F0FB' $true
    Marker 10 477 539
    Label 'grin16ftx…hw' 78 578 20 '#B0C4D9'
    Label 'npub1…' 78 604 20 '#B0C4D9'
    Button (Tr 'Copy') 300 578 96 35
    Button 'QR' 405 578 99 35
    Line 76 639 505 639
    Label (Tr 'Payment delivery') 77 644 18 '#B0C4D9'
    Marker 11 477 648
    Label ('Tor · ' + (Tr 'By hand') + ' · GlauxMail') 77 668 19
    Label (Tr 'Auto-receive') 77 695 17 '#B0C4D9'
    Dot 494 702 '#61B2FB'

    Card 541 528 325 198
    Label (Tr 'Recent contacts') 557 540 22 '#E8F0FB' $true
    Marker 12 818 538
    Button 'A' 561 586 37 34
    Label 'Alex' 609 588 22
    Button 'M' 561 627 37 34
    Label 'Mika' 609 629 22
    Button (Tr 'All contacts') 555 678 239 33

    Card 879 528 563 198
    Label (Tr 'Payments') 899 540 23 '#E8F0FB' $true
    Button (Tr 'All payments') 1123 537 252 36
    Marker 13 1394 538
    Line 899 583 1420 583
    Label '↙  Mika' 902 595 23
    Label '+2.00 GRIN' 1271 595 22 '#3AD6A2'
    Line 899 634 1420 634
    Label '↗  Alex' 902 648 23
    Label '−0.50 GRIN' 1271 648 22 '#B0C4D9'

    Card 58 739 808 188
    Label ((Tr 'Conversation') + ' · Alex') 77 751 23 '#E8F0FB' $true
    Marker 15 809 748
    Button (Tr 'Send GRIN') 551 748 242 36
    Card 79 794 340 45 '#1C3249' 10
    Label '0.50 GRIN' 94 803 23
    Line 79 851 841 851
    Button (Tr 'Message') 78 868 558 39
    Button (Tr 'Send') 681 868 159 39 $true
    Marker 16 637 871

    Card 879 739 563 188
    Label (Tr 'Waiting for you') 899 752 23 '#FFC65E' $true
    Marker 14 1394 748
    Line 899 793 1420 793
    Label '0.50 GRIN' 899 811 23
    Button (Tr 'Sign the payment') 1146 800 274 40 $true
    Label '1.00 GRIN' 899 868 23
    Button (Tr 'Accept') 1146 857 274 40
}

foreach ($lang in @('en', 'ru', 'de', 'fr', 'ja', 'ko', 'zh')) {
    $catalogue = Read-Catalogue $lang
    $family = switch ($lang) {
        'ja' { 'Yu Gothic' }
        'ko' { 'Malgun Gothic' }
        'zh' { 'Microsoft YaHei' }
        default { 'Segoe UI' }
    }
    $measureBitmap = [Drawing.Bitmap]::new(1, 1)
    $measure = [Drawing.Graphics]::FromImage($measureBitmap)
    $items = $copy.$lang
    if ($items.Count -ne 18) { throw "Expected 16 explanations in $lang" }
    $rowHeight = 104
    foreach ($item in $items[2..17]) {
        $candidate = [Math]::Ceiling($measure.MeasureString([string]$item[1], (Font 22 $false), 610).Height) + 59
        $rowHeight = [Math]::Max($rowHeight, $candidate)
    }
    $measure.Dispose()
    $measureBitmap.Dispose()

    $canvas = [Drawing.Bitmap]::new(1500, [int](1028 + 8 * $rowHeight), 'Format24bppRgb')
    $graphics = [Drawing.Graphics]::FromImage($canvas)
    $edge = [Drawing.Pen]::new([Drawing.ColorTranslator]::FromHtml('#293F57'), 1.5)
    try {
        $graphics.SmoothingMode = 'AntiAlias'
        $graphics.TextRenderingHint = 'AntiAliasGridFit'
        $graphics.Clear([Drawing.ColorTranslator]::FromHtml('#0D1523'))
        Label $items[0] 36 29 46 '#E8F0FB' $true
        Label $items[1] 39 91 25 '#B0C4D9'
        Draw-Sample
        for ($i = 0; $i -lt 16; $i++) {
            $x = if ($i -lt 8) { 38 } else { 762 }
            $y = 977 + ($i % 8) * $rowHeight
            $item = $items[$i + 2]
            Marker ($i + 1) $x ($y + 1)
            Label $item[0] ($x + 50) $y 26 '#E8F0FB' $true
            $graphics.DrawString($item[1], (Font 22 $false), (Colour '#B0C4D9'), (Rect ($x + 50) ($y + 36) 610 ($rowHeight - 40)), $body)
            if ($i % 8 -ne 7) { Line ($x + 50) ($y + $rowHeight - 6) ($x + 682) ($y + $rowHeight - 6) }
        }
        $file = Join-Path $Output "guide-$lang.png"
        $canvas.Save($file, [Drawing.Imaging.ImageFormat]::Png)
        Get-Item -LiteralPath $file | Select-Object Name, Length
    } finally {
        $edge.Dispose()
        $graphics.Dispose()
        $canvas.Dispose()
    }
}

foreach ($item in $colours.Values) { $item.Dispose() }
foreach ($item in $fonts.Values) { $item.Dispose() }
$body.Dispose()
$centre.Dispose()
$logo.Dispose()

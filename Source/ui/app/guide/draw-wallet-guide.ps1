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

function Card([int]$x, [int]$y, [int]$w, [int]$h, [string]$fill = '#13171B', [int]$r = 6) {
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

function Label([string]$str, [int]$x, [int]$y, [int]$size = 22, [string]$hex = '#DCE1E6', [bool]$bold = $false) {
    $graphics.DrawString($str, (Font $size $bold), (Colour $hex), [float]$x, [float]$y)
}

function Button([string]$str, [int]$x, [int]$y, [int]$w, [int]$h = 42, [bool]$primary = $false) {
    $fill = if ($primary) { '#6FE0FF' } else { '#161B20' }
    $ink = if ($primary) { '#03222B' } else { '#DCE1E6' }
    Card $x $y $w $h $fill 5
    $size = 19
    while ($graphics.MeasureString($str, (Font $size $true)).Width -gt ($w - 10) -and $size -gt 13) { $size-- }
    $graphics.DrawString($str, (Font $size $true), (Colour $ink), (Rect $x $y $w $h), $centre)
}

function Dot([int]$x, [int]$y, [string]$colour = '#3DDC97') {
    $graphics.FillEllipse((Colour $colour), $x, $y, 10, 10)
}

function Marker([int]$number, [int]$x, [int]$y) {
    $graphics.FillEllipse((Colour '#6FE0FF'), $x, $y, 34, 34)
    $graphics.DrawString(('{0:D2}' -f $number), (Font 16 $true), (Colour '#03222B'), (Rect $x $y 34 34), $centre)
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

# 0.4.9A «Прибор»: tabs that sit on the top edge of a block's frame; returns
# the x where they end.
function Tabs([string[]]$names, [int]$x, [int]$y, [int]$selected = 0) {
    $widths = @()
    foreach ($n in $names) { $widths += [int]([Math]::Ceiling($graphics.MeasureString($n, (Font 17 $true)).Width) + 26) }
    $total = 4
    foreach ($w in $widths) { $total += $w + 4 }
    Card $x $y $total 38 '#13171B' 6
    $cx = $x + 4
    for ($i = 0; $i -lt $names.Count; $i++) {
        if ($i -eq $selected) { Card $cx ($y + 4) $widths[$i] 30 '#133540' 5 }
        $ink = if ($i -eq $selected) { '#8BE8FF' } else { '#8E99A4' }
        $graphics.DrawString($names[$i], (Font 17 $true), (Colour $ink), (Rect $cx ($y + 4) $widths[$i] 30), $centre)
        $cx += $widths[$i] + 4
    }
    $x + $total
}

function Person([int]$x, [int]$y) {
    Card $x $y 34 30 '#161B20' 5
    $pen = [Drawing.Pen]::new([Drawing.ColorTranslator]::FromHtml('#8E99A4'), 1.8)
    try {
        $graphics.DrawEllipse($pen, $x + 12, $y + 5, 10, 10)
        $graphics.DrawArc($pen, $x + 8, $y + 17, 18, 16, 180, 180)
    } finally { $pen.Dispose() }
}

function Draw-Sample {
    Card 38 144 1424 806 '#101317'
    $graphics.DrawImage($logo, 60, 162, 35, 35)
    Label 'GrinSight' 104 166 25 '#DCE1E6' $true
    Label 'Alex' 230 173 17 '#8E99A4'
    Button 'MAINNET' 284 162 120 34
    Marker 1 416 162
    Label 'v0.4.9B' 586 169 18 '#8E99A4'
    Marker 2 670 161
    Button (Tr 'Updates') 713 157 145
    Button ((Tr 'Problems') + ' 1') 867 157 155
    Marker 3 1033 161
    Button (Tr 'Help') 1083 157 92
    Button (Tr 'Settings') 1182 157 122
    Button (Tr 'Lock') 1311 157 126

    # the balance: the check line and its scale, the money in cells, how
    # payments go, Send and Receive
    Card 58 214 808 320
    Card 76 228 34 26 '#123829' 5
    Label '✓' 84 227 18 '#3DDC97' $true
    Label '… 4 131 122' 122 229 18 '#8E99A4'
    Marker 5 810 224
    Line 76 268 846 268
    for ($t = 0; $t -le 20; $t++) { $tx = [int](76 + $t * 38.5); Line $tx 262 $tx 268 }
    Label (Tr 'Available') 76 276 20 '#8E99A4'
    Label '24.137' 72 298 54 '#DCE1E6' $true
    Label 'GRIN' 262 328 24 '#8E99A4'
    Line 76 372 846 372
    Label (Tr 'in reserve') 78 378 15 '#8E99A4'
    Label '0.00' 78 396 18
    Label (Tr 'maturing') 268 378 15 '#8E99A4'
    Label '0.00' 268 396 18
    Label (Tr 'in all') 458 378 15 '#8E99A4'
    Label '24.137' 458 396 18
    Label ((Tr 'Outputs') + ' ›') 690 388 18 '#6FE0FF'
    Marker 6 810 382
    Line 76 424 846 424
    Label (Tr 'Payment delivery') 78 440 17 '#8E99A4'
    $end = Tabs @('Tor', (Tr 'By hand')) 300 432 0
    Button 'GlauxMail' ($end + 10) 434 130 34
    Marker 7 ($end + 152) 434
    Button (Tr 'Send') 76 480 372 44 $true
    Button (Tr 'Receive') 474 480 372 44
    Marker 8 444 485

    Card 58 548 500 182
    Label (Tr 'My details') 76 560 22 '#DCE1E6' $true
    Marker 9 506 558
    Label 'grin16ftx…hw' 78 598 19 '#8E99A4'
    Label 'npub1…' 78 624 19 '#8E99A4'
    Button (Tr 'Copy') 330 600 100 32
    Button 'QR' 440 600 62 32
    Line 76 662 540 662
    Label (Tr 'Connection') 78 672 17
    Button (Tr 'Check') 300 668 110 30
    Button (Tr 'Settings') 418 668 124 30
    Label (Tr 'Auto-receive') 78 702 17
    $toggle = [int]([Math]::Ceiling($graphics.MeasureString((Tr 'Auto-receive'), (Font 17 $false)).Width)) + 90
    Card $toggle 702 44 22 '#6FE0FF' 11
    Dot ($toggle + 70) 709
    Label 'Tor' ($toggle + 84) 702 15 '#8E99A4'
    Dot ($toggle + 124) 709
    Label 'Nostr' ($toggle + 138) 702 15 '#8E99A4'
    Marker 10 250 666

    Card 571 548 295 182
    Label (Tr 'Recent contacts') 589 560 21 '#DCE1E6' $true
    Marker 11 818 558
    Button 'A' 591 602 34 32
    Label 'Alex' 635 604 20
    Button 'M' 591 644 34 32
    Label 'Mika' 635 646 20

    # the payments with their three filters
    Card 879 214 563 236
    Label (Tr 'Payments') 899 226 22 '#DCE1E6' $true
    Button '↗' 1112 224 34 30
    Button '↙' 1152 224 34 30
    Person 1192 224
    Label ((Tr 'All payments') + ' ›') 1240 230 16 '#6FE0FF'
    Line 899 266 1420 266
    Label '↙  Mika' 902 276 21
    Label '+2.00' 1330 276 21 '#3DDC97'
    Line 899 314 1420 314
    Label '↗  Alex' 902 324 21
    Label '−0.50' 1330 324 21 '#8E99A4'
    Line 899 362 1420 362
    Label '↗  Mika' 902 372 21
    Label '−1.20' 1330 372 21 '#8E99A4'
    Marker 12 1394 404
    # drawn after the card under it, so the card's edge does not hide it
    Marker 4 1128 190

    # the communication block on the right: its tabs on the top edge
    Card 879 481 563 249
    $end = Tabs @((Tr 'Chat'), (Tr 'Board'), (Tr 'Exchange service'), (Tr 'Swaps')) 897 462 0
    Marker 13 ($end + 8) 464
    Label 'Alex' 899 516 22 '#DCE1E6' $true
    Button (Tr 'Send GRIN') 1092 510 160 32
    Button '⧉' 1260 510 36 32
    Button '⋯' 1304 510 36 32
    Marker 14 1394 510
    Card 1180 566 160 40 '#133540' 8
    Label 'Hi!' 1196 573 19
    Button (Tr 'Message') 899 678 520 36

    # the second block: what the right one does not show
    Card 58 761 1384 120
    $end = Tabs @((Tr 'Board'), (Tr 'Exchange service'), (Tr 'Swaps')) 76 742 0
    Marker 15 ($end + 8) 744
    Label (Tr 'Classifieds') 76 796 21 '#DCE1E6' $true
    Button (Tr 'New listing') 1040 790 186 34
    Button (Tr 'My listings') 1236 790 186 34
    Label ((Tr 'Selling') + ' · ' + (Tr 'Buying') + ' · …') 76 836 18 '#8E99A4'

    # the bottom strip
    Card 58 896 1384 40 '#13171B' 5
    Marker 16 66 899
    $tail = (Tr 'Connection and synchronisation') + ' ›'
    $w = [int][Math]::Ceiling($graphics.MeasureString($tail, (Font 16 $false)).Width)
    Label $tail (1250 - $w) 905 16 '#6FE0FF'
    Dot 1264 912
    Label '✓' 1280 903 16 '#3DDC97' $true
    Label 'v0.4.9B' 1340 905 15 '#8E99A4'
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
    $edge = [Drawing.Pen]::new([Drawing.ColorTranslator]::FromHtml('#2B3138'), 1.5)
    try {
        $graphics.SmoothingMode = 'AntiAlias'
        $graphics.TextRenderingHint = 'AntiAliasGridFit'
        $graphics.Clear([Drawing.ColorTranslator]::FromHtml('#0D0F11'))
        Label $items[0] 36 29 46 '#DCE1E6' $true
        Label $items[1] 39 91 25 '#8E99A4'
        Draw-Sample
        for ($i = 0; $i -lt 16; $i++) {
            $x = if ($i -lt 8) { 38 } else { 762 }
            $y = 977 + ($i % 8) * $rowHeight
            $item = $items[$i + 2]
            Marker ($i + 1) $x ($y + 1)
            Label $item[0] ($x + 50) $y 26 '#DCE1E6' $true
            $graphics.DrawString($item[1], (Font 22 $false), (Colour '#8E99A4'), (Rect ($x + 50) ($y + 36) 610 ($rowHeight - 40)), $body)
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

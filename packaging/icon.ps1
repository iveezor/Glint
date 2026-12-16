# The designer-supplied transparent PNG is the single source of the Glint mark.
# Repackage it for Windows without re-drawing the glyph or changing its padding.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$root = (Resolve-Path -LiteralPath "$PSScriptRoot\..").Path
$source = [IO.File]::ReadAllBytes((Join-Path $root 'docs\glint.png'))
$inputStream = [IO.MemoryStream]::new($source)
$original = [Drawing.Image]::FromStream($inputStream)
$sizes = @(16,20,24,28,32,36,40,44,48,56,64,72,80,96,128,144,192,240,256)
if ($original.Width -ne 240 -or $original.Height -ne 240) {throw 'Expected the 240 px square Glint artwork.'}
$frames = [Collections.Generic.List[byte[]]]::new()
$attrs = [Drawing.Imaging.ImageAttributes]::new()
$attrs.SetWrapMode([Drawing.Drawing2D.WrapMode]::TileFlipXY)
try {
    foreach ($size in $sizes) {
        if ($size -eq $original.Width) {
            $frames.Add($source)
            continue
        }
        $bitmap = [Drawing.Bitmap]::new($size, $size, [Drawing.Imaging.PixelFormat]::Format32bppArgb)
        $graphics = [Drawing.Graphics]::FromImage($bitmap)
        $png = [IO.MemoryStream]::new()
        try {
            $graphics.CompositingMode = [Drawing.Drawing2D.CompositingMode]::SourceCopy
            $graphics.CompositingQuality = [Drawing.Drawing2D.CompositingQuality]::HighQuality
            $graphics.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
            $graphics.PixelOffsetMode = [Drawing.Drawing2D.PixelOffsetMode]::Half
            $rect = [Drawing.Rectangle]::new(0, 0, $size, $size)
            $graphics.DrawImage($original, $rect, 0, 0, $original.Width, $original.Height, [Drawing.GraphicsUnit]::Pixel, $attrs)
            $bitmap.Save($png, [Drawing.Imaging.ImageFormat]::Png)
            $frames.Add($png.ToArray())
        } finally { $graphics.Dispose(); $bitmap.Dispose(); $png.Dispose() }
    }
} finally { $attrs.Dispose(); $original.Dispose(); $inputStream.Dispose() }
$ico = [IO.MemoryStream]::new()
$writer = [IO.BinaryWriter]::new($ico)
try {
    $writer.Write([uint16]0)
    $writer.Write([uint16]1)
    $writer.Write([uint16]$sizes.Count)
    $offset = 6 + 16 * $sizes.Count
    for ($i=0; $i -lt $sizes.Count; $i++) {
        $pixel = [byte]($sizes[$i] % 256)
        $writer.Write($pixel)
        $writer.Write($pixel)
        $writer.Write([uint16]0)
        $writer.Write([uint16]1)
        $writer.Write([uint16]32)
        $writer.Write([uint32]$frames[$i].Length)
        $writer.Write([uint32]$offset)
        $offset += $frames[$i].Length
    }
    foreach ($frame in $frames) { $writer.Write([byte[]]$frame) }
    $writer.Flush()
    [IO.File]::WriteAllBytes((Join-Path $root 'glint.ico'), $ico.ToArray())
} finally { $writer.Dispose(); $ico.Dispose() }
# Keep the pre-existing URL valid for consumers of the repository artwork.
$encoded = [Convert]::ToBase64String($source)
$svg = '<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 240 240" width="240" height="240"><image width="240" height="240" xlink:href="data:image/png;base64,' + $encoded + '"/></svg>'
[IO.File]::WriteAllText((Join-Path $root 'docs\glint.svg'), $svg + [char]10, [Text.Encoding]::ASCII)
Write-Output "Packaged $($sizes.Count) sizes. Original PNG preserved in the 240px frame."

$ErrorActionPreference = 'Stop'
$exe = Get-Item -LiteralPath 'target/release/glint.exe'
$version = (cargo metadata --format-version 1 --no-deps --locked | ConvertFrom-Json).packages |
    Where-Object name -eq 'glint' | Select-Object -ExpandProperty version
if (!$version -or $exe.VersionInfo.ProductVersion -ne $version) {
    throw "Expected Glint $version, got '$($exe.VersionInfo.ProductVersion)'"
}

# Latin-1 maps each byte to one character for an exact ordinal search.
$bytes = [IO.File]::ReadAllBytes((Resolve-Path -LiteralPath 'glint.ico').Path)
$binary = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($exe.FullName))
$count = [BitConverter]::ToUInt16($bytes, 4)
if (!$count) { throw 'Empty icon' }
for ($i = 0; $i -lt $count; $i++) {
    $length = [BitConverter]::ToUInt32($bytes, 14 + 16 * $i)
    $offset = [BitConverter]::ToUInt32($bytes, 18 + 16 * $i)
    if (!$length -or !$binary.Contains([Text.Encoding]::Latin1.GetString($bytes, $offset, $length))) {
        throw "Missing Glint icon image $i"
    }
}
Write-Output "Verified Glint $version and $count embedded icon sizes."

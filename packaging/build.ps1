# Run from Windows with a prebuilt x64 release binary and WiX v3.14.1.
param(
    [Parameter(Mandatory)][string]$WixBin,
    [string]$Target = "$PSScriptRoot\..\target",
    [string]$WebViewLoader,
    [string]$OutDir = "$PSScriptRoot\..\dist"
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..").Path
$bin = (Resolve-Path $WixBin).Path
$exe = (Get-Item (Join-Path $Target 'release\glint.exe'))
$version = $exe.VersionInfo.ProductVersion
if ($version -notmatch '^\d+\.\d+\.\d+$' -or !(Select-String -LiteralPath "$root\Cargo.toml" -SimpleMatch "version = `"$version`"" -Quiet)) {throw 'Version mismatch'}
$out = (New-Item -ItemType Directory -Force -Path $OutDir).FullName
$tmp = (New-Item -ItemType Directory -Force -Path (Join-Path $Target 'installer')).FullName
$license = (Get-Content -LiteralPath "$root\LICENSE" -Raw).Trim().Replace('\','\\').Replace('{','\{').Replace('}','\}') -replace '\r?\n','\par '
'{\rtf1\ansi\deff0{\fonttbl{\f0 Segoe UI;}}\f0\fs19 ' + $license + '}' | Set-Content "$tmp\License.rtf" -Encoding ascii
Push-Location $tmp
try {
    $msi = Join-Path $out "Glint-$version-Windows11-x64.msi"
    $optional = @()
    if ($WebViewLoader) { $optional += "-dLoader=$((Resolve-Path -LiteralPath $WebViewLoader).Path)" }
    & "$bin\candle.exe" -nologo -arch x64 @optional "-dVersion=$version" "-dRoot=$root" "-dExe=$($exe.FullName)" "-dLicense=$tmp\License.rtf" -out "$tmp\Glint.wixobj" "$PSScriptRoot\Glint.wxs"
    if ($LASTEXITCODE) { throw 'candle failed' }
    & "$bin\light.exe" -nologo -ext "$bin\WixUIExtension.dll" -cultures:en-us -spdb -out $msi "$tmp\Glint.wixobj"
    if ($LASTEXITCODE) { throw 'light failed' }
    $sum = (Get-FileHash -LiteralPath $msi -Algorithm SHA256).Hash.ToLowerInvariant()
    "$sum  $(Split-Path -Leaf $msi)" | Set-Content "$out\SHA256SUMS.txt" -Encoding ascii
    Write-Output "$msi  $sum"
} finally { Pop-Location }

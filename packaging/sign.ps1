# PowerShell 7. The private key is supplied only to this step, in memory.
param(
    [Parameter(Mandatory)][string]$Installer,
    [Parameter(Mandatory)][ValidatePattern('^[a-f0-9]{40}$')][string]$Commit,
    [Parameter(Mandatory)][string]$OutDir
)
$ErrorActionPreference='Stop'
$installerFile = Get-Item -LiteralPath $Installer
if ($installerFile.Name -cnotmatch '^Glint-(\d+\.\d+\.\d+)-Windows11-x64\.msi$') { throw 'Unexpected installer name' }
$version=$Matches[1]
if ($installerFile.Length -lt 1 -or $installerFile.Length -gt 64MB) { throw 'Unexpected installer size' }
# Check the actual installer metadata before signing anything.
function Read-MsiIdentity([string]$Path) {
    $engine=New-Object -ComObject WindowsInstaller.Installer
    $db=$engine.OpenDatabase($Path,0)
    $query=$db.OpenView('SELECT * FROM Property')
    $query.Execute()
    $values=@{}
    while ($record=$query.Fetch()) { $values[$record.StringData(1)]=$record.StringData(2) }
    $query.Close()
    return $values
}
$identity=Read-MsiIdentity $installerFile.FullName
if ($identity.ProductName -cne 'Glint' -or $identity.ProductVersion -cne $version -or
    $identity.UpgradeCode -ine '{9CC4EC96-C5CE-40C8-B6E2-ABFE8C92C243}') {
    throw 'Installer product identity or version mismatch'
}
$out=[IO.Directory]::CreateDirectory($OutDir).FullName
$package = Join-Path $out 'Glint-Windows11-x64.msi'
Copy-Item -LiteralPath $installerFile.FullName -Destination $package -Force
$size = (Get-Item -LiteralPath $package).Length
$digest=(Get-FileHash -LiteralPath $package -Algorithm SHA256).Hash.ToLowerInvariant()
$message=@('Glint/iveezor/Glint/windows-x64/v1',$version,$Commit,$size,$digest,'') -join [char]10
$bytes=[Text.Encoding]::ASCII.GetBytes($message)
$key=[Security.Cryptography.ECDsa]::Create()
try {
    if (!$env:GLINT_UPDATE_SIGNING_KEY) { throw 'Missing signing key' }
    $secret=[Convert]::FromBase64String($env:GLINT_UPDATE_SIGNING_KEY)
    $env:GLINT_UPDATE_SIGNING_KEY=$null
    $consumed=0
    $key.ImportPkcs8PrivateKey($secret,[ref]$consumed)
    $params=$key.ExportParameters($false)
    $pinned=[IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\src\update\public-key.hex')).Trim()
    if ($consumed -ne $secret.Length -or $params.Curve.Oid.Value -ne '1.2.840.10045.3.1.7' -or
        [Convert]::ToHexString($params.Q.X+$params.Q.Y).ToLowerInvariant() -cne $pinned) {
        throw 'Signing key does not match the embedded verification key'
    }
    $sha256=[Security.Cryptography.HashAlgorithmName]::SHA256
    $format=[Security.Cryptography.DSASignatureFormat]::IeeeP1363FixedFieldConcatenation
    $signature=$key.SignData($bytes,$sha256,$format)
    if (!$key.VerifyData($bytes,$signature,$sha256,$format)) { throw 'Signature verification failed' }
} finally {
    if ($secret) { [Array]::Clear($secret,0,$secret.Length) }
    $key.Dispose()
}
$manifest=[ordered]@{
    version=$version
    commit=$Commit
    size=$size
    sha256=$digest
    signature=[Convert]::ToHexString($signature).ToLowerInvariant()
}
$manifest | ConvertTo-Json -Compress | Set-Content -LiteralPath (Join-Path $out 'windows-x64.json') -Encoding ascii
"$digest  Glint-Windows11-x64.msi" | Set-Content -LiteralPath (Join-Path $out 'SHA256SUMS.txt') -Encoding ascii
Write-Output "Prepared signed Glint update $version for $Commit"

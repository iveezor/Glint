# Exercise Windows Installer in the disposable Windows CI VM only. The desktop
# SKU condition is replaced *only in the temporary fixture*, since the runner
# is Windows Server. These MSIs never enter dist/ or the download artifact.
param([Parameter(Mandatory)][string]$WixBin)
$ErrorActionPreference='Stop'
if ($env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or $env:GITHUB_ACTIONS -cne 'true') {
    throw 'Run only on a disposable GitHub-hosted runner'
}
$root=(Resolve-Path -LiteralPath "$PSScriptRoot\..").Path
$case='GlintMsiCheck'+[guid]::NewGuid().ToString('N').Substring(0,10)
$out=[IO.Directory]::CreateDirectory((Join-Path $env:RUNNER_TEMP $case)).FullName
$app=Join-Path $env:LOCALAPPDATA "Programs\$case"
$registry="HKCU:\Software\DCode\$case"
$shortcut=Join-Path ([Environment]::GetFolderPath('Programs')) "$case.lnk"
foreach ($path in $app,$registry,$shortcut) {
    if (Test-Path -LiteralPath $path) {throw 'Unexpected test fixture collision'}
}
$xml=Get-Content -LiteralPath "$root\packaging\Glint.wxs" -Raw
$xml=$xml.Replace('Name="Glint"',('Name="'+$case+'"')).Replace('Software\DCode\Glint',"Software\DCode\$case")
$xml=$xml.Replace(' AND MsiNTProductType = 1','')
$xml=[regex]::Replace($xml,'(UpgradeCode|Guid)="[0-9A-F-]+"',{
    param($match)
    $match.Groups[1].Value+'="'+[guid]::NewGuid().ToString('D').ToUpperInvariant()+'"'
})
if ($xml.Contains('9CC4EC96') -or $xml.Contains('CC7F215C') -or $xml.Contains('537AE4EF') -or $xml.Contains('Name="Glint"') -or $xml.Contains('Software\DCode\Glint"')) {
    throw 'Test fixture is not isolated'
}
$codes=@{}
function New-TestPackage([string]$Version,[bool]$Fail) {
    $id=[guid]::NewGuid().ToString('B').ToUpperInvariant()
    $codes[$Version]=$id
    $copy=$xml.Replace('Product Id="*"',('Product Id="'+$id+'"'))
    if ($Fail) {
        $copy=$copy.Replace('<InstallExecuteSequence>', '<CustomAction Id="TestRollback" Error="Intentional rollback test"/><InstallExecuteSequence><Custom Action="TestRollback" After="InstallFiles">NOT Installed</Custom>')
    }
    $copy | Set-Content -LiteralPath "$out\Fixture.wxs" -Encoding utf8
    & "$WixBin\candle.exe" -nologo -arch x64 "-dVersion=$Version" "-dRoot=$root" "-dExe=$root\target\release\glint.exe" "-dLicense=$root\target\installer\License.rtf" -out "$out\Fixture.wixobj" "$out\Fixture.wxs"
    if ($LASTEXITCODE) {throw 'Test compile failed'}
    & "$WixBin\light.exe" -nologo -sice:ICE91 -ext "$WixBin\WixUIExtension.dll" -cultures:en-us -spdb -out "$out\$Version.msi" "$out\Fixture.wixobj"
    if ($LASTEXITCODE) {throw 'Test link failed'}
}
function Invoke-TestInstaller([string]$Version,[string]$Mode,[int]$Expected) {
    $log="$out\$Mode-$Version.log"
    $argsText="/$Mode ""$out\$Version.msi"" /qn /norestart MSIRESTARTMANAGERCONTROL=Disable /l*v ""$log"""
    $process=Start-Process -FilePath "$env:SystemRoot\System32\msiexec.exe" -ArgumentList $argsText -WindowStyle Hidden -PassThru
    if (!$process.WaitForExit(90000)) {throw 'Installer timed out'}
    if ($process.ExitCode -ne $Expected) {
        Select-String -LiteralPath $log -Pattern 'Return value 3|Product: |Error [0-9]+' | Select-Object -First 10
        throw "Unexpected $Mode result for $Version. Exit code $($process.ExitCode)"
    }
    if (Select-String -LiteralPath $log -Pattern 'Action start [^ ]+ StartGlint\.' -Quiet) { throw 'Silent install opened the app' }
    if ($Expected -ne 0 -and !(Select-String -LiteralPath $log -SimpleMatch 'Intentional rollback test' -Quiet)) {
        throw 'Failure came from the wrong action'
    }
}
$engine=New-Object -ComObject WindowsInstaller.Installer
function Assert-Fixture([string]$Expected) {
    foreach ($version in $codes.Keys) {
        $state=$engine.ProductState($codes[$version])
        if ($state -ne $(if ($version -eq $Expected) {5} else {-1})) {throw "Unexpected state $state for $version"}
    }
    if ($Expected) {
        if ((Get-ItemProperty -LiteralPath $registry).Version -cne $Expected -or !(Test-Path -LiteralPath "$app\Glint.exe") -or !(Test-Path -LiteralPath $shortcut)) {
            throw "Expected $Expected to be intact"
        }
    } else {
        foreach ($path in $app,$registry,$shortcut) { if (Test-Path -LiteralPath $path) { throw 'Installer left a test fixture behind' } }
    }
}
New-TestPackage '1.0.0' $false
New-TestPackage '1.0.1' $true
New-TestPackage '1.0.2' $false
Assert-Fixture ''
Invoke-TestInstaller '1.0.0' 'i' 0
Assert-Fixture '1.0.0'
Invoke-TestInstaller '1.0.1' 'i' 1603
Assert-Fixture '1.0.0'
Invoke-TestInstaller '1.0.2' 'i' 0
Assert-Fixture '1.0.2'
Invoke-TestInstaller '1.0.2' 'x' 0
Assert-Fixture ''
Write-Output 'Verified silent installation, rollback, upgrade, registration and clean removal.'

# An earlier deployment may already be running the exact released image when
# Windows Installer becomes available. Keep it read-locked like a live dock.
New-TestPackage '1.0.3' $false
[void][IO.Directory]::CreateDirectory($app)
Copy-Item -LiteralPath "$root\target\release\glint.exe" -Destination "$app\Glint.exe"
$open=[IO.File]::Open("$app\Glint.exe",[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
try {
    Invoke-TestInstaller '1.0.3' 'i' 0
    Assert-Fixture '1.0.3'
    if ((Get-FileHash -LiteralPath "$app\Glint.exe").Hash -ne (Get-FileHash -LiteralPath "$root\target\release\glint.exe").Hash) {
        throw 'Image changed while registering the matching package'
    }
} finally { $open.Dispose() }
Invoke-TestInstaller '1.0.3' 'x' 0
Assert-Fixture ''
Write-Output 'Verified registration of an already deployed, in-use payload without a restart.'

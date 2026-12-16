# Stamp an isolated CI checkout before invoking cargo --locked.
param([Parameter(Mandatory)][ValidateRange(1,65535)][int]$Build)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath "$PSScriptRoot\..").Path
$utf = [Text.UTF8Encoding]::new($false)
$toml = [IO.File]::ReadAllText((Join-Path $root 'Cargo.toml'))
if ($toml -notmatch '(?m)^version = "(\d+\.\d+)\.0"\r?$') { throw 'Expected a major.minor.0 base version' }
$base = $Matches[1]
$next = "$base.$Build"
$from = "$base.0"
foreach ($file in 'Cargo.toml','Cargo.lock','glint.rc','glint.manifest','THIRD-PARTY.txt') {
    $path = Join-Path $root $file
    $source = [IO.File]::ReadAllText($path)
    if ($file -eq 'Cargo.lock') {
        $pattern = '(?m)^name = "glint"\r?\nversion = "' + [regex]::Escape($from) + '"'
        $result = $source -replace $pattern,("name = " + '"glint"' + [char]10 + 'version = "' + $next + '"')
    } elseif ($file -eq 'glint.rc') {
        $result = $source.Replace($from, $next).Replace($from.Replace('.',',')+',0',$next.Replace('.',',')+',0')
    } elseif ($file -eq 'THIRD-PARTY.txt') {
        $result = $source.Replace("Glint $from dependency notices","Glint $next dependency notices")
    } elseif ($file -eq 'Cargo.toml') {
        $result = $source.Replace("version = ""$from""","version = ""$next""")
    } else {
        $result = $source.Replace("version=""$from.0""","version=""$next.0""")
    }
    if ($source -ceq $result) { throw "Failed to stamp $file" }
    [IO.File]::WriteAllText($path, $result, $utf)
}
Write-Output "Building Glint $next"

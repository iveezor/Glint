# Run after cargo fetch --locked and npm ci --ignore-scripts in phone-web.
$ErrorActionPreference = 'Stop'
$project = (Resolve-Path -LiteralPath "$PSScriptRoot\..").Path
Push-Location $project
try {
    $meta = cargo metadata --locked --offline --filter-platform x86_64-pc-windows-gnu --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE) {throw 'Could not read the locked dependency graph.'}
    $root = $meta.packages | Where-Object { $_.name -eq 'glint' }
    $parts = [Collections.Generic.List[string]]::new()
    $parts.Add("Glint $($root.version) dependency notices")
    $parts.Add('Windows application and embedded phone transfer page')
    foreach ($p in ($meta.packages | Sort-Object -Property name,version)) {
        if ($p.name -eq 'glint' -or $p.name -like 'webview2-com*') {continue}
        $dir = Split-Path -LiteralPath $p.manifest_path
        $section = [Collections.Generic.List[string]]::new()
        $section.Add("$($p.name) $($p.version)")
        $section.Add('----------------------------------------')
        if ($p.name -eq 'qrcodegen') {
            $header = (Get-Content -LiteralPath "$dir\src\lib.rs" -Raw).Split('*/', 2, [StringSplitOptions]::None)[0].Substring(2)
            $section.Add(($header -replace '(?m)^\s*\* ?','').Trim())
        } else {
            $mit = Get-Item -LiteralPath "$dir\LICENSE-MIT","$dir\LICENSE" -ErrorAction SilentlyContinue | Select-Object -First 1
            if (!$mit -or $p.license -notmatch '\bMIT\b') {throw "Review $($p.name) license"}
            if (Test-Path -LiteralPath "$dir\COPYRIGHT") { $section.Add((Get-Content -LiteralPath "$dir\COPYRIGHT" -Raw).Trim()) }
            $section.Add((Get-Content -LiteralPath $mit.FullName -Raw).Trim())
            if (Test-Path -LiteralPath "$dir\LICENSE-UNICODE") { $section.Add((Get-Content -LiteralPath "$dir\LICENSE-UNICODE" -Raw).Trim()) }
        }
        $parts.Add($section -join [char]10)
    }
    $parts.Add((Get-Content -LiteralPath "$PSScriptRoot\WebView2-LICENSE.txt" -Raw).Trim())
    $noble = Get-Content -LiteralPath 'phone-web\node_modules\@noble\ciphers\package.json' -Raw | ConvertFrom-Json
    $pinned = (Get-Content -LiteralPath 'phone-web\package.json' -Raw | ConvertFrom-Json).dependencies.'@noble/ciphers'
    if ($noble.version -ne $pinned) {throw 'Browser dependencies need npm ci'}
    $parts.Add("@noble/ciphers $pinned" + [char]10 + '----------------------------------------' + [char]10 + (Get-Content -LiteralPath 'phone-web\node_modules\@noble\ciphers\LICENSE' -Raw).Trim())
    $body = (($parts -join ([string][char]10 * 2)) -replace '\r','') -replace '(?m)[ \t]+$',''
    [IO.File]::WriteAllText((Join-Path $project 'THIRD-PARTY.txt'), $body.TrimEnd() + [char]10, [Text.UTF8Encoding]::new($false))
    Write-Output "Wrote $($parts.Count - 2) dependency notices."
} finally { Pop-Location }

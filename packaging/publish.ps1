# Commit the package, checksum and signature together. No tag, release,
# force push or publisher credential is exposed to the build job.
param([Parameter(Mandatory)][string]$Feed)
$ErrorActionPreference='Stop'
$repo='iveezor/Glint'
$branch='glint-updates'
if ($env:GITHUB_EVENT_NAME -cne 'push' -or $env:GITHUB_REF -cne 'refs/heads/main' -or
    $env:GITHUB_REPOSITORY -cne $repo -or $env:GITHUB_REPOSITORY_ID -ne '1498347150' -or !$env:GH_TOKEN) {
    throw 'A trusted push to the Glint main branch is required.'
}
function Invoke-FeedApi([string]$Route,[string]$Method='GET',$Data=$null) {
    $uri = "https://api.github.com/repos/$repo/$Route"
    $params=@{
        Uri=$uri
        Headers=@{Authorization="Bearer $env:GH_TOKEN";Accept='application/vnd.github+json'}
        Method=$Method
        MaximumRedirection=0
        TimeoutSec=90
    }
    if ($null -ne $Data) {
        $params.ContentType='application/json'
        $params.Body=[Text.Encoding]::UTF8.GetBytes(($Data | ConvertTo-Json -Compress -Depth 9))
    }
    Invoke-RestMethod @params
}
function Test-MainTip {
    return (Invoke-FeedApi 'git/ref/heads/main').object.sha -ceq $env:GITHUB_SHA
}
if (!(Test-MainTip)) { Write-Output 'A newer push already exists.'; return }
$m = Get-Content -LiteralPath (Join-Path $Feed 'windows-x64.json') -Raw | ConvertFrom-Json
if ($m.commit -cne $env:GITHUB_SHA -or $m.version -cnotmatch '^\d+\.\d+\.\d+$' -or
    $m.signature -cnotmatch '^[a-f0-9]{128}$') {throw 'Invalid update identity'}
$package=Get-Item -LiteralPath (Join-Path $Feed 'Glint-Windows11-x64.msi')
if ($m.size -ne $package.Length -or $m.sha256 -ine (Get-FileHash -LiteralPath $package.FullName -Algorithm SHA256).Hash) {
    throw 'Installer changed after signing'
}
$refs = Invoke-FeedApi "git/matching-refs/heads/$branch"
$prior = $refs | Where-Object ref -ceq "refs/heads/$branch" | Select-Object -First 1
if ($prior) {
    $prev = Invoke-FeedApi "contents/windows-x64.json?ref=$($prior.object.sha)"
    $old = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($prev.content)) | ConvertFrom-Json
    if ($old.commit -ceq $m.commit -and $old.version -ceq $m.version) { Write-Output 'Already published.'; return }
    if ([version]$m.version -le [version]$old.version) { throw 'Refusing a stale or non-increasing version' }
}
$entries=foreach ($name in 'Glint-Windows11-x64.msi','windows-x64.json','SHA256SUMS.txt') {
    $data=[IO.File]::ReadAllBytes((Join-Path $Feed $name))
    $blob=Invoke-FeedApi 'git/blobs' 'POST' @{encoding='base64';content=[Convert]::ToBase64String($data)}
    if (!$blob.sha) { throw "Failed to upload $name" }
    @{path=$name;mode='100644';type='blob';sha=$blob.sha}
}
$tree=Invoke-FeedApi 'git/trees' 'POST' @{tree=$entries}
$body=@{message="Glint $($m.version) from $($m.commit)";tree=$tree.sha;parents=@()}
if ($prior) { $body.parents=@($prior.object.sha) }
$commit=Invoke-FeedApi 'git/commits' 'POST' $body
if (!(Test-MainTip)) { Write-Output 'Superseded while preparing the feed.'; return }
if ($prior) {
    $ref=Invoke-FeedApi "git/refs/heads/$branch" 'PATCH' @{sha=$commit.sha;force=$false}
} else {
    $ref=Invoke-FeedApi 'git/refs' 'POST' @{ref="refs/heads/$branch";sha=$commit.sha}
}
if ($ref.object.sha -cne $commit.sha) { throw 'Feed ref did not advance' }
Write-Output "Published signed Glint $($m.version) in $($commit.sha)"

# Puts the files of dist\ on GitHub as a release. tools/release.ps1 runs this.
#   tools/github-upload.ps1 -SetToken            once, and when the token has expired
#   tools/github-upload.ps1 -CheckToken          only tries the token
# Run with PowerShell 7 (pwsh).
# Token: a fine-grained GitHub token for this one repository with "Contents: Read and write". -SetToken asks for it,
# tries it and keeps it in %USERPROFILE%\.crawlspace, encrypted with DPAPI: only this Windows user on this PC can
# read it. $env:GITHUB_TOKEN goes first. It is never printed.
# Safe to run again: it uploads only what is missing. A new release stays a draft until all of its files are there.
param([string]$Tag, [string]$Commit, [string]$Title, [string]$Notes, [switch]$Pre, [switch]$SetToken, [switch]$CheckToken)
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
if ($PSVersionTable.PSVersion.Major -lt 7) { throw "run this with PowerShell 7 (pwsh)" }
$Repo = "bakedleo/Crawlspace"

# The token, and calls to GitHub
$tokenFile = Join-Path $HOME ".crawlspace\github-token.dpapi"
$setCommand = "pwsh $PSCommandPath -SetToken"
$token = $null
if ($SetToken) {
    $token = Read-Host "GitHub token for $Repo" -AsSecureString
    if (-not $token.Length) { throw "no token given; nothing was saved" }
} else {
    if ($env:GITHUB_TOKEN) { $token = ConvertTo-SecureString $env:GITHUB_TOKEN.Trim() -AsPlainText -Force }
    elseif (Test-Path $tokenFile) {
        # (ConvertFrom-SecureString without a key is DPAPI for this user)
        $token = try { Get-Content $tokenFile -Raw | ConvertTo-SecureString } catch { throw "the saved GitHub token cannot be read by this Windows user; run: $setCommand" }
    } else { throw "no GitHub token is saved; run: $setCommand" }
}
$common = @{
    Authentication          = "Bearer"
    Token                   = $token
    Headers                 = @{ Accept = "application/vnd.github+json"; "X-GitHub-Api-Version" = "2022-11-28" }
    UserAgent               = "crawlspace-upload"
}
$api = "https://api.github.com/repos/$Repo"
function Invoke-GitHub([string]$method, [string]$url, $body) {
    $more = $null -eq $body ? @{} : @{ ContentType = "application/json; charset=utf-8"; Body = [Text.Encoding]::UTF8.GetBytes(($body | ConvertTo-Json)) }
    Invoke-RestMethod -Method $method -Uri $url @common @more
}
# Tries the token before anything is downloaded or built. A release without a tag name is refused as incomplete
# (422) when the token may write, so this makes nothing.
function Test-Token {
    $answer = Invoke-WebRequest -Method Get -Uri $api @common -SkipHttpErrorCheck
    switch ([int]$answer.StatusCode) {
        200 { }
        401 { throw "GitHub refused the token: it has expired, was revoked or is mistyped. Make a new one and run: $setCommand" }
        404 { throw "GitHub shows no repository $Repo to this token: the repository is not made yet, has another name, or the token is not for it" }
        default { throw "GitHub answered $_ to the token check; try again later" }
    }
    $write = Invoke-WebRequest -Method Post -Uri "$api/releases" @common -ContentType "application/json" -Body "{}" -SkipHttpErrorCheck
    if ([int]$write.StatusCode -in 403, 404) { throw "the token may read $Repo but not write to it: it needs 'Contents: Read and write'. Change that on GitHub, or run: $setCommand" }
    if ([int]$write.StatusCode -ne 422) { throw "GitHub answered $([int]$write.StatusCode) to the write check; try again later" }
    $ends = "$($answer.Headers["github-authentication-token-expiration"])" -replace " UTC$", "Z" -replace " ", "T"
    $when = [DateTimeOffset]::MinValue
    if ([DateTimeOffset]::TryParse($ends, [ref]$when)) {
        $days = [int]($when - [DateTimeOffset]::Now).TotalDays
        Write-Host "GitHub token works; it ends on $($when.LocalDateTime.ToString("yyyy-MM-dd"))"
        if ($days -lt 21) { Write-Warning "the GitHub token ends in $days days. Make a new one and run: $setCommand" }
    } else { Write-Host "GitHub token works" }
}
Test-Token
if ($SetToken) {
    New-Item -ItemType Directory -Force (Split-Path $tokenFile) | Out-Null
    ConvertFrom-SecureString $token | Set-Content $tokenFile -NoNewline
    Write-Host "saved, encrypted for this Windows user"
}
if ($SetToken -or $CheckToken) { return }

if (-not $Tag -or -not $Commit -or -not $Notes) { throw "-Tag, -Commit and -Notes are needed" }
$dist = Join-Path $PSScriptRoot "..\dist"
$names = foreach ($n in "crawlspace-setup-x64.exe", "crawlspace-windows-x64.zip") { $n; "$n.sha256"; "$n.minisig" }
foreach ($n in $names) { if (-not (Test-Path (Join-Path $dist $n))) { throw "dist\$n is missing" } }
$gh = Invoke-GitHub Get "$api/releases?per_page=100" | ForEach-Object { $_ } | Where-Object tag_name -eq $Tag | Select-Object -First 1
if ($gh -and -not $gh.draft) { throw "$Tag is on GitHub already" }
if (-not $gh) {
    $gh = Invoke-GitHub Post "$api/releases" @{ tag_name = $Tag; target_commitish = $Commit; name = $Title; body = [IO.File]::ReadAllText((Resolve-Path $Notes)); prerelease = [bool]$Pre; draft = $true }
}
$upload = $gh.upload_url -replace '\{.*$'
if (([uri]$upload).Host -ne "uploads.github.com") { throw "unexpected upload address" }
foreach ($n in $names) {
    $file = Join-Path $dist $n
    $digest = "sha256:" + (Get-FileHash $file -Algorithm SHA256).Hash.ToLower()
    $old = $gh.assets | Where-Object name -eq $n
    if ($old -and $old.state -eq "uploaded" -and $old.digest -eq $digest) { Write-Host "$n is already there"; continue }
    if ($old) { Invoke-GitHub Delete "$api/releases/assets/$($old.id)" | Out-Null }  # of an attempt that broke off
    $new = Invoke-RestMethod -Method Post -Uri "${upload}?name=$n" @common -ContentType "application/octet-stream" -InFile $file
    if ($new.state -ne "uploaded" -or ($new.digest -and $new.digest -ne $digest)) { throw "$n did not arrive whole; run this again" }
    Write-Host "uploaded $n"
}
$gh = Invoke-GitHub Patch "$api/releases/$($gh.id)" @{ draft = $false; prerelease = [bool]$Pre; make_latest = $Pre ? "false" : "true" }
Write-Host "published: $($gh.html_url)"

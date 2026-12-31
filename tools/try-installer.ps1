# Installs the app on a Windows PC that is only for tests, over a copy from a zip that runs, updates it twice (the
# second one does not start, so the old one must come back) and uninstalls it. Used on GitHub's Windows machines.
#   pwsh tools/try-installer.ps1               after tools/release.ps1 -Unsigned
$ErrorActionPreference = "Stop"
if (-not $env:GITHUB_ACTIONS) { throw "this changes the installed app and its settings: only for a test PC" }
$repo = Resolve-Path (Join-Path $PSScriptRoot "..")
$stage = Join-Path $repo "dist\stage"
$setup = Join-Path $repo "dist\crawlspace-setup-x64.exe"
$app = Join-Path $env:LOCALAPPDATA "Programs\Crawlspace"
$exe = Join-Path $app "Crawlspace.exe"
$data = Join-Path $env:LOCALAPPDATA "Crawlspace"
$log = Join-Path $data "crawlspace.log"
$settings = Join-Path $env:APPDATA "Crawlspace\settings.json"
$run = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$entry = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{C20706E6-D810-42CC-BAA9-0D2F5E752ABD}_is1"
$name = "crawlspace"

function Check([string]$what, [scriptblock]$is, [int]$seconds = 1) {
    for ($n = 0; $n -lt $seconds * 4; $n++) {
        if (& $is) { Write-Host "ok: $what"; return }
        Start-Sleep -Milliseconds 250
    }
    throw "not so: $what"
}
function Get-App { @(Get-Process $name -ErrorAction SilentlyContinue) }
function Logged([string]$text) { [bool](Select-String -Path $log -SimpleMatch $text -Quiet) }
# Puts a version where the app keeps the ones it has downloaded and checked
function Add-Version([string]$version) {
    $dir = Join-Path $data "update\$version"
    New-Item -ItemType Directory -Force $dir | Out-Null
    Copy-Item (Join-Path $stage "*") $dir
    Set-Content (Join-Path $dir "verified") $version -NoNewline
    $dir
}

try {
    Get-App | Stop-Process -Force
    New-Item -ItemType Directory -Force (Split-Path $settings) | Out-Null
    Set-Content $settings '{ "sshUser": "kept-by-the-installer" }'
    $old = Join-Path $env:RUNNER_TEMP "from-a-zip"
    New-Item -ItemType Directory -Force $old | Out-Null
    Copy-Item (Join-Path $stage "Crawlspace.exe") $old
    $before = Start-Process (Join-Path $old "Crawlspace.exe") -PassThru
    Start-Sleep 4
    if ($before.HasExited) { throw "the copy from the zip does not run" }

    $p = Start-Process $setup -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/TASKS=startup", "/LOG=$env:RUNNER_TEMP\setup.log" -Wait -PassThru
    if ($p.ExitCode) { Get-Content "$env:RUNNER_TEMP\setup.log" | Select-Object -Last 40; throw "Setup ended with $($p.ExitCode)" }
    Check "the copy from the zip was closed" { $before.HasExited } 5
    Check "it quit by itself" { Logged "Crawlspace stopped" }
    Check "the program is there" { Test-Path $exe }
    Check "it is in the list of apps" { (Get-ItemProperty $entry).DisplayName -eq "Crawlspace" -and (Get-ItemProperty $entry).Publisher -eq "Zehner Software" }
    Check "it is in the Start menu" { Test-Path (Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Crawlspace.lnk") }
    Check "it starts with Windows" { (Get-ItemProperty $run).Crawlspace -eq "`"$exe`" --autostart" }

    [void](Add-Version "9.9.9")
    $first = Start-Process $exe -ArgumentList "--autostart", "--install", "9.9.9" -PassThru
    Check "the update started and the old one went" { $first.HasExited -and (Logged "new version started; exiting") } 45
    Check "one copy runs, the installed one" { (Get-App).Count -eq 1 -and (Get-App)[0].Path -eq $exe }
    Check "the uninstaller came along" { Logged "uninstaller updated" }
    Get-App | Stop-Process -Force
    Start-Sleep 1

    $good = (Get-FileHash $exe).Hash
    $bad = Add-Version "9.9.10"
    Copy-Item "$env:SystemRoot\System32\where.exe" (Join-Path $bad "Crawlspace.exe") -Force
    $second = Start-Process $exe -ArgumentList "--autostart", "--install", "9.9.10" -PassThru
    Check "an update that does not start is taken back" { Logged "update to 9.9.10 did not start; rolling back" } 45
    Start-Sleep 1
    Check "the old one goes on" { -not $second.HasExited -and (Get-FileHash $exe).Hash -eq $good }
    Check "that version is not tried again" { (Get-Content $settings -Raw) -match "9\.9\.10" }
    Check "the settings are kept" { (Get-Content $settings -Raw) -match "kept-by-the-installer" }

    Start-Process (Join-Path $app "unins000.exe") -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART" -Wait
    Check "uninstalling removes the program" { -not (Test-Path $exe) -and -not (Test-Path $entry) } 30
    Check "and its start with Windows" { -not (Get-ItemProperty $run).PSObject.Properties["Crawlspace"] }
    Check "but not the settings" { Test-Path $settings }
    "The installer and the updates work."
} catch {
    Get-Content $log -ErrorAction SilentlyContinue | Select-Object -Last 60
    throw
}

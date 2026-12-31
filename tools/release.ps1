# Builds, signs and publishes a Crawlspace release on GitHub, where the app looks for updates.
#   tools/release.ps1 -Notes notes.md              version from Cargo.toml; "-mN" versions go out as pre-releases
#   tools/release.ps1 -Notes notes.md -DryRun      build, zip and sign only (dist\)
#   tools/release.ps1 -Notes notes.md -Pre         goes out as a pre-release whatever the version is called; take the
#                                                  mark off on GitHub once an older copy has updated itself to it
#   tools/release.ps1 -Unsigned                    packs target\release\crawlspace.exe as it is, without signatures and
#                                                  without publishing: for GitHub Actions, and to try the installer
# Run with PowerShell 7 (pwsh). Needs: Rust, node, Inno Setup 6, the release key (tools/release-key.ps1 -New, once), the
# code-signing certificate that all of our apps share (tools/codesign.ps1) and the GitHub token
# (tools/github-upload.ps1 -SetToken).
param([string]$Notes, [switch]$DryRun, [switch]$Pre, [switch]$Unsigned)
$ErrorActionPreference = "Stop"
$repo = Resolve-Path (Join-Path $PSScriptRoot "..")
Set-Location $repo

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$tag = "v$version"
$isPre = $Pre -or $version.Contains("-")
Write-Host "Crawlspace $version ($(if ($isPre) { 'pre-release' } else { 'release' }))"

if (-not $Unsigned) {
if (-not $Notes) { throw "-Notes is needed" }
& (Join-Path $PSScriptRoot "codesign.ps1") -Show  # stops here, before the long build, when the certificate is missing
# the app only takes updates that are signed with this key, so it must be in the build
if (-not (Get-Content assets\release.pub.b64 -Raw)) { throw "Crawlspace has no release key yet: run tools\release-key.ps1 -New, then commit assets\release.pub.b64" }

if (-not $DryRun) {
    if (git status --porcelain) { throw "commit first: the working tree has changes" }
    $head = (git rev-parse HEAD).Trim()
    $remote = (git ls-remote origin refs/heads/main) -split "\s+" | Select-Object -First 1
    if ($remote -ne $head) { throw "push main first (origin/main is $remote, HEAD is $head)" }
    & (Join-Path $PSScriptRoot "github-upload.ps1") -CheckToken  # stops here, before the long build
}

cargo test --lib --quiet
if ($LASTEXITCODE) { throw "tests failed" }
# Rust keeps source file names in the program, for panic messages. Left alone, they show this PC's
# user name and folders; these flags shorten them.
$cargoHome = $env:CARGO_HOME ? $env:CARGO_HOME : (Join-Path $HOME ".cargo")
$rustupHome = $env:RUSTUP_HOME ? $env:RUSTUP_HOME : (Join-Path $HOME ".rustup")
$oldFlags = $env:CARGO_ENCODED_RUSTFLAGS
# when several match, rustc takes the last one, so the widest folder comes first
$env:CARGO_ENCODED_RUSTFLAGS = @(
    "--remap-path-prefix=$HOME=home"
    "--remap-path-prefix=$rustupHome=rustup"
    "--remap-path-prefix=$cargoHome=cargo"
    "--remap-path-prefix=$repo=crawlspace"
) -join [char]0x1f
try { cargo build --release } finally { $env:CARGO_ENCODED_RUSTFLAGS = $oldFlags }
if ($LASTEXITCODE) { throw "build failed" }
}

# Stops the release when a file holds this PC's user folder or build folder, in ASCII or UTF-16
function Assert-NoLocalPaths([string[]]$files) {
    $paths = (Split-Path $HOME -NoQualifier), (Split-Path $repo -NoQualifier)
    $needles = foreach ($p in $paths) { $p; $p.Replace("\", "/"); $p.Replace("\", "\\") }
    foreach ($file in $files) {
        $text = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($file))
        foreach ($n in $needles) {
            $wide = [Text.Encoding]::Latin1.GetString([Text.Encoding]::Unicode.GetBytes($n))
            if ($text.Contains($n, "OrdinalIgnoreCase") -or $text.Contains($wide, "OrdinalIgnoreCase")) {
                throw "$(Split-Path $file -Leaf) contains a local path: $n"
            }
        }
    }
    Write-Host "no local paths in: $(($files | Split-Path -Leaf) -join ', ')"
}

$dist = Join-Path $repo "dist"
$stage = Join-Path $dist "stage"
if (Test-Path $dist) { Remove-Item -Recurse -Force $dist }
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item target\release\crawlspace.exe (Join-Path $stage "Crawlspace.exe")  # the name Task Manager shows
# Authenticode, before the hash and the minisign signature. The uninstaller stays unsigned on purpose: a signed
# one needs an unins000.msg next to it, which installs updated from an older version would not have.
if (-not $Unsigned) { & (Join-Path $PSScriptRoot "codesign.ps1") -Sign (Join-Path $stage "Crawlspace.exe") }
Copy-Item README.md, LICENSE $stage
# The licences of everything inside go into the same file: a new file would stay behind when a copy that was
# updated in the app is uninstalled
node (Join-Path $PSScriptRoot "notices.mjs") (Join-Path $stage "LICENSE")
if ($LASTEXITCODE) { throw "the licences of the libraries are not complete" }
# The uninstaller program goes into the zip too, so that an in-app update can replace the installed one
$iscc = Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe"
if (-not (Test-Path $iscc)) { $iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" }
$numeric = ($version -split "-")[0]
$un = Join-Path $dist "uninstaller"
& $iscc /Qp "/DAppVer=$version" "/DFileVer=$numeric" "/DOutDir=$un" (Join-Path $repo "installer\uninstaller.iss")
if ($LASTEXITCODE) { throw "uninstaller build failed" }
Start-Process (Join-Path $un "uninstaller-build.exe") -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/DIR=`"$un\app`"" -Wait
Copy-Item (Join-Path $un "app\unins000.exe") (Join-Path $stage "uninstaller.bin")

# everything in the zip; the installer packs the same files
if (-not $Unsigned) { Assert-NoLocalPaths (Get-ChildItem $stage -File).FullName }

$zipName = "crawlspace-windows-x64.zip"
$zip = Join-Path $dist $zipName
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip -CompressionLevel Optimal
$hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
Set-Content -Path "$zip.sha256" -Value "$hash  $zipName" -NoNewline -Encoding ascii
if (-not $Unsigned) {
    & (Join-Path $PSScriptRoot "release-key.ps1") -Sign $zip -Version $version
    if (-not (Test-Path "$zip.minisig")) { throw "signing failed" }
}
Write-Host "dist ready: $zipName  sha256 $hash"

# Per-user installer (Inno Setup); version info needs plain numbers
& $iscc /Qp "/DAppVer=$version" "/DFileVer=$numeric" "/DSrcDir=$stage" "/DOutDir=$dist" (Join-Path $repo "installer\crawlspace.iss")
if ($LASTEXITCODE) { throw "installer build failed" }
$setup = Join-Path $dist "crawlspace-setup-x64.exe"
if ($Unsigned) { Write-Host "installer ready, unsigned"; return }
Assert-NoLocalPaths $setup
& (Join-Path $PSScriptRoot "codesign.ps1") -Sign $setup
$shash = (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower()
Set-Content -Path "$setup.sha256" -Value "$shash  crawlspace-setup-x64.exe" -NoNewline -Encoding ascii
& (Join-Path $PSScriptRoot "release-key.ps1") -Sign $setup -Version $version
if (-not (Test-Path "$setup.minisig")) { throw "signing the installer failed" }
Write-Host "installer ready: sha256 $shash"
# as the app will see them
foreach ($f in $zip, $setup) {
    node (Join-Path $PSScriptRoot "minisign.mjs") verify $f $version (Join-Path $repo "assets\release.pub.b64")
    if ($LASTEXITCODE) { throw "the signature of $f is wrong" }
}
if ($DryRun) { return }
& (Join-Path $PSScriptRoot "github-upload.ps1") -Tag $tag -Commit $head -Title "Crawlspace $version" -Notes $Notes -Pre:$isPre

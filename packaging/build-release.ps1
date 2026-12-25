# Builds target\dist\ConsoleLabs-<version>-setup.exe: runs the tests, builds the program, then runs Inno Setup.
# The version is the one in Cargo.toml.
#
#   packaging\build-release.ps1                             build
#   packaging\build-release.ps1 -Publish -Notes notes.md    ... and release it on GitHub
#
# Installed copies read https://api.github.com/repos/limburatorul/console-labs/releases/latest (src\update.rs) and run
# the installer only when its size and the SHA-256 GitHub publishes for it match.
param([switch]$Publish, [string]$Notes)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
Set-Location $root
# Signs with the studio's certificate; a checkout without the tools folder beside it builds unsigned.
$sign = "$(Split-Path $root)\tools\sign.ps1"; if (Test-Path $sign) { . $sign } else { $innoSign = @(); function Set-Signature { } }
if ($Publish) {
    if (git status --porcelain) { throw 'uncommitted changes: commit first, a release must match its source' }
    if (-not (Test-Path $Notes)) { throw 'no release notes: -Notes <file>' }
}
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
"Console Labs $version"

# no Visual C++ runtime to install, and no folders of this PC in the program
$env:CARGO_ENCODED_RUSTFLAGS = '-Ctarget-feature=+crt-static', "--remap-path-prefix=$env:USERPROFILE\.cargo=cargo", "--remap-path-prefix=$root=." -join [char]0x1f
cargo test --locked
if ($LASTEXITCODE -ne 0) { throw 'the tests failed: nothing is built from a failing tree' }
cargo build --release --locked
if ($LASTEXITCODE -ne 0) { throw 'the build failed' }
Set-Signature target\release\ConsoleLabs.exe

# The licences of what is inside the program.
New-Item -ItemType Directory -Force target\dist | Out-Null
$seen = @{}
$texts = foreach ($package in (cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json).packages | Where-Object source) {
    "=== $($package.name) $($package.version) ($($package.license)) $($package.repository)"
    foreach ($file in Get-ChildItem (Split-Path $package.manifest_path) -File | Where-Object Name -match '^(licen[cs]e|copying|notice)') {
        $text = (Get-Content $file.FullName -Raw).Trim()
        if ($seen[$text]) { "The same text as for $($seen[$text])." } else { $seen[$text] = "$($package.name), $($file.Name)"; "--- $($file.Name)"; $text }
    }
    ''
}
@('Console Labs contains these works, each under its own licence, and the Rust standard library (MIT or Apache-2.0).', '',
    '=== conpty.dll and OpenConsole.exe (MIT) https://github.com/microsoft/terminal', (Get-Content conpty\LICENSE.txt -Raw).Trim(), '') + $texts |
    Set-Content target\dist\THIRD-PARTY.txt -Encoding utf8

$iscc = "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw 'ISCC.exe not found: install Inno Setup 6' }
& $iscc /Q @innoSign "/DAppVersion=$version" packaging\ConsoleLabs.iss
if ($LASTEXITCODE -ne 0) { throw 'Inno Setup failed' }
$setup = "$root\target\dist\ConsoleLabs-$version-setup.exe"
"$setup  $([math]::Round((Get-Item $setup).Length / 1MB, 1)) MB"

if ($Publish) {
    # The commit first, then the tag on it, then the release on the tag; any failure stops the rest.
    foreach ($step in { git push origin HEAD }, { git tag "v$version" }, { git push origin "v$version" },
        { gh release create "v$version" $setup --repo limburatorul/console-labs --verify-tag --title "Console Labs $version" --notes-file $Notes }) {
        & $step
        if ($LASTEXITCODE -ne 0) { throw "failed: $step" }
    }
    if ((git rev-parse "v$version") -ne (git rev-parse HEAD)) { throw "tag v$version is not HEAD" }
}

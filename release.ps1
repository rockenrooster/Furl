# Makes a release of the commit that is checked out: builds it in a folder of its own on the system drive, runs the quick
# tests, packs ZIP file, installer and the package for Linux, and signs the installer's update manifest with the key in keys\. Run from PowerShell 7.
#
#   .\release.ps1              everything into dist\, nothing is published
#   .\release.ps1 -Publish     the same, then the tag v<version>, a push, and the release on GitHub
#   .\release.ps1 -Publish -NotBuilt     publishes what the last run without -Publish has made from this same commit
#   .\release.ps1 -Quick       with the tests of the app alone, for a small fix in the app that touches nothing else
#
# The version stands in Cargo.toml. CHANGELOG.md needs a "## <version>" section: the app shows it to people who are offered the
# update, and it becomes the text of the release.
param([switch]$Publish, [switch]$NotBuilt, [switch]$Quick)

$ErrorActionPreference = 'Stop'
$repository = 'rockenrooster/Furl'
$root = $PSScriptRoot
$dist = Join-Path $root 'dist'

function Run {
    & $args[0] @($args | Select-Object -Skip 1)
    if ($LASTEXITCODE -ne 0) { throw "$($args -join ' ') failed" }
}

function Write-SignedManifest([string]$Version, [string]$Setup) {
    $manifest = [ordered]@{
        schemaVersion = 1
        version       = $Version
        tag           = "v$Version"
        assetName     = 'Furl-Setup.exe'
        downloadUrl   = "https://github.com/$repository/releases/download/v$Version/Furl-Setup.exe"
        sha256        = (Get-FileHash $Setup -Algorithm SHA256).Hash.ToLowerInvariant()
        sizeBytes     = (Get-Item $Setup).Length
        createdUtc    = (Get-Date).ToUniversalTime().ToString('o')
    } | ConvertTo-Json -Compress
    $bytes = [Text.UTF8Encoding]::new($false).GetBytes($manifest)
    $sha, $pkcs1 = [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1
    $rsa = [Security.Cryptography.RSA]::Create()
    try {
        $rsa.ImportFromPem((Get-Content (Join-Path $root 'keys\update-signing-private.pem') -Raw))
        $signature = $rsa.SignData($bytes, $sha, $pkcs1)
    } finally { $rsa.Dispose() }
    # Installed copies trust the key that is compiled in. What they would refuse is not published.
    $source = Get-Content (Join-Path $root 'crates\furl-app\src\update\key.rs') -Raw
    if ($source -notmatch '(?s)-----BEGIN PUBLIC KEY-----.+?-----END PUBLIC KEY-----') { throw 'No key in crates\furl-app\src\update\key.rs.' }
    $public = [Security.Cryptography.RSA]::Create()
    try {
        $public.ImportFromPem($matches[0])
        if (!$public.VerifyData($bytes, $signature, $sha, $pkcs1)) { throw 'The key in keys\ is not the one that installed copies trust.' }
    } finally { $public.Dispose() }
    [IO.File]::WriteAllBytes("$Setup.manifest.json", $bytes)
    [IO.File]::WriteAllBytes("$Setup.manifest.sig", $signature)
}

Push-Location $root
try {
    if ((Get-Content Cargo.toml -Raw) -notmatch '(?m)^version = "(\d+\.\d+\.\d+)"') { throw 'No version in Cargo.toml.' }
    $version = $matches[1]
    $tag = "v$version"
    $notes = [regex]::Match((Get-Content CHANGELOG.md -Raw), "(?ms)^## $([regex]::Escape($version))\b[^\r\n]*\r?\n(.*?)(?=^## |\z)").Groups[1].Value.Trim()
    if (!$notes) { throw "CHANGELOG.md has nothing about $version." }
    if (git status --porcelain) { throw 'There are changes that are not committed.' }
    $commit = (git rev-parse HEAD).Trim()
    if ($Publish) {
        # A commit carries the address of its author, and the repository is public.
        if ((git config user.email) -notmatch '^\d+\+[^@]+@users\.noreply\.github\.com$') { throw 'git user.email must be a users.noreply.github.com address.' }
        if (git tag --list $tag) { throw "There is a tag $tag already." }
        if (git ls-remote --tags origin "refs/tags/$tag") { throw "GitHub has a tag $tag already." }
    }

    $names = 'Furl-Setup.exe', "Furl-$version.zip", "furl-$version-linux-x64.tar.gz"
    if (!$NotBuilt) {
        $work = Join-Path ([IO.Path]::GetTempPath()) "furl-release-$PID"
        New-Item -ItemType Directory $work | Out-Null
        $target, $env:CARGO_TARGET_DIR = $env:CARGO_TARGET_DIR, $null # build.ps1 looks for the programs in the folder
        $env:SOURCE_DATE_EPOCH = git log -1 --format=%ct # what the files for Linux are dated, as nobody can ask Git there
        try {
            Run git archive --format=zip -o "$work.zip" HEAD
            Expand-Archive "$work.zip" $work
            Push-Location $work
            try {
                $tested = if ($Quick) { @('-p', 'furl-app') } else { @() }
                $output = @(cargo test -q --locked --profile quick @tested 2>&1 | ForEach-Object { "$_" })
                if ($LASTEXITCODE -ne 0) { throw "The tests failed:`n$($output -join "`n")" }
                $passed = [regex]::Matches($output -join "`n", 'test result: ok\. (\d+) passed') | ForEach-Object { [int]$_.Groups[1].Value }
                Write-Host "$(($passed | Measure-Object -Sum).Sum) tests passed."
                .\build.ps1
                if (!(Test-Path dist\Furl-Setup.exe)) { throw 'There is no installer.' }
                if (!(Test-Path "dist\furl-$version-linux-x64.tar.gz")) { throw 'There is no package for Linux.' }
            } finally { Pop-Location }
            New-Item -ItemType Directory -Force $dist | Out-Null
            foreach ($name in $names) { Copy-Item (Join-Path $work "dist\$name") $dist -Force }
            Copy-Item (Join-Path $work "dist\Furl-$version") $dist -Recurse -Force
        } finally {
            $env:CARGO_TARGET_DIR = $target
            $env:SOURCE_DATE_EPOCH = $null
            Remove-Item "$work.zip" -ErrorAction SilentlyContinue
            Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
        }
        Write-SignedManifest $version (Join-Path $dist 'Furl-Setup.exe')
        $sums = foreach ($name in $names) { "$((Get-FileHash (Join-Path $dist $name) -Algorithm SHA256).Hash.ToLowerInvariant())  $name" }
        [IO.File]::WriteAllText((Join-Path $dist 'SHA256SUMS.txt'), ($sums -join "`n") + "`n")
        Set-Content (Join-Path $dist 'commit.txt') $commit
        Write-Host "Furl $version is in dist\, signed." -ForegroundColor Green
    } elseif ((Get-Content (Join-Path $dist 'commit.txt')) -ne $commit) { throw 'dist\ was made from another commit.' }
    if (!$Publish) { return }

    $assets = ($names + 'Furl-Setup.exe.manifest.json', 'Furl-Setup.exe.manifest.sig', 'SHA256SUMS.txt') | ForEach-Object { Join-Path $dist $_ }
    $text = Join-Path $dist 'notes.md'
    $notes += "`n`n**Install:** download ``Furl-Setup.exe`` and start it. It installs Furl for everybody who uses the PC, so Windows asks for administrator rights. Furl can update itself afterwards. Windows may warn because the program is not signed with a bought certificate.`n`n" +
        "**Without installing:** unpack ``Furl-$version.zip`` anywhere and start ``FurlApp.exe``.`n`n" +
        "**Linux** (the command line tool, for x86-64): unpack ``furl-$version-linux-x64.tar.gz`` and start ``./furl``. ``SHA256SUMS.txt`` has the checksums."
    [IO.File]::WriteAllText($text, $notes)
    Run git push origin HEAD
    Run git tag $tag
    Run git push origin $tag
    Run gh release create $tag @assets -R $repository --verify-tag --title "Furl $version" --notes-file $text
    Write-Host "Published: https://github.com/$repository/releases/tag/$tag" -ForegroundColor Green
} finally { Pop-Location }

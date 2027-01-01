# Builds Furl and puts what people get into dist\: the folder Furl-<version>, the same as Furl-<version>.zip (but for what only the installer can use), the installer
# Furl-Setup.exe (that needs Inno Setup 6), and the command line tool for Linux, furl-<version>-linux-x64.tar.gz and -arm64.tar.gz (that needs the Bash of
# Git for Windows, see build-linux.sh). Run from PowerShell 7. release.ps1 calls this, signs the result and publishes it.
#
#   .\build.ps1                 everything
#   .\build.ps1 -ProgramsOnly   only target\release\FurlApp.exe, furl.exe, FurlBackup.exe, FurlNoAVX2.dll, Furl.sfx and FurlMenu.dll
#
# The version stands in Cargo.toml, under [workspace.package].
param([switch]$ProgramsOnly)

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$dist = Join-Path $root 'dist'

function Run {
    & $args[0] @($args | Select-Object -Skip 1)
    if ($LASTEXITCODE -ne 0) { throw "$($args -join ' ') failed" }
}

if ((Get-Content (Join-Path $root 'Cargo.toml') -Raw) -notmatch '(?m)^version = "(\d+\.\d+\.\d+)"') { throw 'No version in Cargo.toml.' }
$version = $matches[1]

# Cargo reads .cargo\config.toml (static C runtime, AVX2) and rust-toolchain.toml from the current folder. Only these
# packages: the tests switch on things in the engine that the programs must not have.
# Messages about mistakes name the source file that they come from. Where that lies on this PC, with the name of its user, is
# nobody's business.
$hide = "target.x86_64-pc-windows-msvc.rustflags=['--remap-path-prefix=$HOME=~', '--remap-path-prefix=$root=.']"
# FurlNoAVX2.dll is all three of them once more, for processors without AVX2: see crates\furl-no-avx2. Furl.sfx, which self-extracting archives begin with, is the app with next to nothing in it: see
# crates\furl-app\src\extractor.rs. Like FurlMenu.dll for the right-click menu of Windows 11 it has to be small, and to work on every processor, as nothing lies beside it.
# All of them are made at the same time, in folders of their own. The linker writes down where every function has come to lie (NAME.map).
$noAvx2 = '.cargo\no-avx2.toml'
$map = "target.x86_64-pc-windows-msvc.rustflags=['-C', 'link-arg=/MAP']"
$builds = @(
    , @('build', '--release', '--locked', '--config', $hide, '--config', $map, '-p', 'furl-app', '-p', 'furl-cli', '-p', 'furl-backup-app')
    , @('build', '--release', '--locked', '--config', $hide, '--config', $noAvx2, '-p', 'furl-no-avx2', '--target-dir', 'target\no-avx2')
    , @('build', '--profile', 'small', '--locked', '--config', $hide, '--config', $noAvx2, '-p', 'furl-app', '--features', 'furl-app/extractor', '-p', 'furl-menu', '--target-dir', 'target\extractor')
)
$codes = $builds | ForEach-Object -Parallel {
    Set-Location $using:root
    $arguments = $_
    cargo @arguments 2>&1 | ForEach-Object { "$_" } | Out-Host # what cargo tells would count as an error out here
    $LASTEXITCODE
}
if (@($codes | Where-Object { $_ -ne 0 }).Count -or @($codes).Count -ne 3) { throw 'The programs do not compile.' }
Copy-Item "$root\target\extractor\small\FurlApp.exe" "$root\target\release\Furl.sfx" -Force
Copy-Item "$root\target\extractor\small\FurlMenu.dll" "$root\target\release" -Force
Copy-Item "$root\target\no-avx2\release\FurlNoAVX2.dll" "$root\target\release" -Force
$programs = 'FurlApp.exe', 'furl.exe', 'FurlNoAVX2.dll', 'Furl.sfx' | ForEach-Object { Join-Path $root "target\release\$_" }
$library, $backup = 'FurlMenu.dll', 'FurlBackup.exe' | ForEach-Object { Join-Path $root "target\release\$_" }
foreach ($program in $programs + $library + $backup) {
    $text = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($program))
    # They must start on a clean Windows, where there is no runtime of Visual C++.
    if ($text -match '(?i)vcruntime\d+\.dll|api-ms-win-crt-') {
        throw "$program links the C runtime dynamically; .cargo\config.toml was not applied."
    }
    if ($text.Contains($HOME) -or $text.Contains($root)) { throw "$program contains paths of this PC." }
    # Tools for work on Furl (the features capture and trace of the engine), which write files where an environment variable says.
    if ($text -match 'FURL_(CAPTURE|TRACE)') { throw "$program was built with $($matches[0])." }
    if ((Get-Item $program).VersionInfo.ProductVersion -notlike "$version*") { throw "$program has another version than $version." }
}
# A single instruction that a processor without AVX2 lacks would end Furl there, and nobody here would notice.
$python = Get-Command python -ErrorAction SilentlyContinue
if ($python) {
    Run $python.Source "$root\tools\no_avx2.py" check "$root\target\no-avx2\release\deps\FurlNoAVX2.dll" "$root\target\extractor\small\deps\FurlApp.exe" "$root\target\extractor\small\deps\FurlMenu.dll"
    Run $python.Source "$root\tools\no_avx2.py" begins "$root\target\release\deps\furl.exe" "$root\target\release\deps\FurlApp.exe" "$root\target\release\deps\FurlBackup.exe"
} else {
    Write-Warning 'Python is not there, so nobody has looked for instructions that processors without AVX2 lack.'
}
# An archive that unpacks itself has to do so.
$try = Join-Path ([IO.Path]::GetTempPath()) "furl-build-$PID"
New-Item -ItemType Directory "$try\in", "$try\without" | Out-Null
# Neither of these shows a window, but for a message if something is wrong with it, and that nobody would ever close.
function Start-Quietly([string]$program, [string[]]$words, [string]$trouble) {
    $p = Start-Process $program -ArgumentList $words -WindowStyle Hidden -PassThru
    if (!$p.WaitForExit(60000)) { $p.Kill(); throw $trouble }
    $p.ExitCode
}
$isSame = { param($out) foreach ($f in Get-ChildItem "$try\in") { (Get-FileHash $f.FullName).Hash -eq (Get-FileHash "$out\in\$($f.Name)" -ErrorAction SilentlyContinue).Hash } }
try {
    Copy-Item "$root\README.md", "$root\LICENSE", $programs[0] "$try\in"
    Run $programs[1] a "$try\try.furl.exe" "$try\in" -q
    if ($python) {
        # The same programs on a processor without AVX2, or so they believe: the library has to do all the work.
        foreach ($program in 'furl.exe', 'FurlApp.exe') { Run $python.Source "$root\tools\no_avx2.py" pretend "$root\target\release\$program" "$try\without\$program" }
        Copy-Item $programs[2], $programs[3] "$try\without"
        Run "$try\without\furl.exe" a "$try\second.furl.exe" "$try\in" -q
        Run "$try\without\furl.exe" x "$try\try.furl.exe" -o "$try\out-1" -q
        Run $programs[1] x "$try\second.furl.exe" -o "$try\out-2" -q
        $code = Start-Quietly "$try\without\FurlApp.exe" ('--state', '--below', 'Software\FurlTest', '--settings', "`"$try\settings.json`"") 'The app does not come to an end with FurlNoAVX2.dll.'
        if ($code -ne 0 -or @(& $isSame "$try\out-1") + @(& $isSame "$try\out-2") -contains $false) { throw "FurlNoAVX2.dll does not do its work ($code)." }
    }
    $code = Start-Quietly "$try\try.furl.exe" ('-s', '-o', "`"$try\out`"") 'A self-extracting archive does not come to an end.'
    $same = & $isSame "$try\out"
    # It has to look like Furl in Explorer.
    Add-Type -AssemblyName System.Drawing
    $icons = foreach ($f in "$try\try.furl.exe", $programs[0]) {
        $m = [IO.MemoryStream]::new()
        [Drawing.Icon]::ExtractAssociatedIcon($f).ToBitmap().Save($m, [Drawing.Imaging.ImageFormat]::Bmp)
        [Convert]::ToBase64String($m.ToArray())
    }
    if ($icons[0] -ne $icons[1]) { throw 'A self-extracting archive does not have the icon of Furl.' }
    if ($code -ne 0 -or @($same).Count -ne 3 -or $same -contains $false) { throw "A self-extracting archive does not unpack itself ($code)." }
} finally { Remove-Item $try -Recurse -Force }
if ($ProgramsOnly) { return }

$name = "Furl-$version"
$folder, $archive, $setup = "$dist\$name", "$dist\$name.zip", "$dist\Furl-Setup.exe"
foreach ($old in $folder, $archive, $setup) { if (Test-Path $old) { Remove-Item $old -Recurse } }
New-Item -ItemType Directory $folder | Out-Null
Copy-Item $programs $folder
Copy-Item "$root\third_party\7-Zip\7z.dll" $folder
Copy-Item "$root\third_party\7-Zip\License.txt" "$folder\7-Zip License.txt"
Copy-Item "$root\LICENSE" "$folder\License.txt"
Copy-Item "$root\THIRD-PARTY-NOTICES.md" "$folder\Third-party notices.txt"
$readme = @"
Furl $version

FurlApp.exe      the app. Drop files on it to furl them, or an archive to unfurl it.
furl.exe         the same for the command line; start it without anything for a list of commands.
FurlNoAVX2.dll   used automatically on CPUs without AVX2. Keep it in the same folder as the programs.
Furl.sfx         what self-extracting archives begin with. Keep it in the same folder as the programs.
7z.dll           opens RAR, 7z and others. Keep it in the same folder as the programs.

Requires Windows 10 or 11 and a CPU with SSE4.2 (Intel since 2009, AMD since 2011). There is nothing to install.
Furl is free software under the MIT License: https://github.com/rockenrooster/Furl

7z.dll is the library of 7-Zip by Igor Pavlov (https://www.7-zip.org, where its source code is, too). 7-Zip is licensed
under the GNU LGPL, some parts under BSD licenses, and its code for RAR may not be used to make a program that creates RAR
archives. See "7-Zip License.txt".
"@
[IO.File]::WriteAllText("$folder\Read me.txt", ($readme -replace "`r?`n", "`r`n") + "`r`n")
[IO.Compression.ZipFile]::CreateFromDirectory($folder, $archive, [IO.Compression.CompressionLevel]::SmallestSize, $true)
# Only an administrator can add these to Windows, for everybody. A copy that somebody has unpacked is for that person alone.
Copy-Item $library, $backup $folder
& "$root\installer\package\pack.ps1" "$folder\Furl.msix"

$iscc = Get-ChildItem "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" -ErrorAction SilentlyContinue |
    Select-Object -First 1
if ($iscc) {
    Run $iscc.FullName /Q "/DAppVersion=$version" "/DSourceDir=$folder" "/DOutputDir=$dist" "$root\installer\Furl.iss"
} else {
    Write-Warning 'Inno Setup 6 is not there, so there is no installer.'
}
$bash = Get-ChildItem "$env:ProgramFiles\Git\bin\bash.exe", "$env:LOCALAPPDATA\Programs\Git\bin\bash.exe" -ErrorAction SilentlyContinue |
    Select-Object -First 1
if ($bash) {
    Run $bash.FullName "$($root -replace '\\', '/')/build-linux.sh"
    Run $bash.FullName "$($root -replace '\\', '/')/build-linux.sh" --arm64
} else {
    Write-Warning 'Git for Windows is not there, so there is no package for Linux.'
}
Get-Item $archive, $setup, "$dist\furl-$version-linux-x64.tar.gz", "$dist\furl-$version-linux-arm64.tar.gz" -ErrorAction SilentlyContinue | ForEach-Object { '{0,12:N0}  {1}' -f $_.Length, $_.Name }
Get-ChildItem $folder | ForEach-Object { '{0,12:N0}    {1}' -f $_.Length, $_.Name }

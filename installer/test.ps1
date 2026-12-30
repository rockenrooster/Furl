#Requires -RunAsAdministrator
<#
.SYNOPSIS
    Tries the installer on this PC under a name of its own ("Furl Test"), beside whatever is installed here.

.DESCRIPTION
    Nothing of the real Furl is touched: AppId, folder, shortcuts, the package for the menu of Windows 11 and all places in the registry are others, and
    everything is gone in the end. Windows of Furl open and close a few times. Run build.ps1 first.

    .\installer\test.ps1                everything, takes about three minutes
    .\installer\test.ps1 -Only move     only the cases with this in their names
#>
param([string]$Only = '')
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$id = '{7D0C2F55-9A0B-4C57-A9A4-5B1F0B6E1F01}_is1'
$uninstall = 'Software\Microsoft\Windows\CurrentVersion\Uninstall'
$new = @{ App = "$env:ProgramFiles\Furl Test"; Entry = "HKLM:\$uninstall\$id"; Registry = 'HKLM:\Software\FurlTest'; Root = [Microsoft.Win32.Registry]::LocalMachine }
$old = @{ App = "$env:LOCALAPPDATA\Programs\Furl Test"; Entry = "HKCU:\$uninstall\$id"; Registry = 'HKCU:\Software\FurlTest'; Root = [Microsoft.Win32.Registry]::CurrentUser }
$desktop = "$([Environment]::GetFolderPath('CommonDesktopDirectory'))\Furl Test.lnk"
$oldDesktop = "$([Environment]::GetFolderPath('Desktop'))\Furl Test.lnk"
$menu = "$([Environment]::GetFolderPath('CommonPrograms'))\Furl Test.lnk"
$work = Join-Path ([IO.Path]::GetTempPath()) "furl-setup-test-$PID"
$settings = "$work\settings.json"
# The menu without "Show more options" is there from Windows 11 on.
$package, $class = 'Furl.Menu.Test', '59fe793d-b3ce-485b-80c0-c2784b1e6439'
$hasNewMenu = [Environment]::OSVersion.Version.Build -ge 22000

function Wait-Until([int]$seconds, [scriptblock]$test) {
    for ($w = [Diagnostics.Stopwatch]::StartNew(); $w.Elapsed.TotalSeconds -lt $seconds; Start-Sleep -Milliseconds 100) {
        if (& $test) { return $true }
    }
    $false
}
function Start-Setup([string]$file, [string[]]$more = @()) {
    $p = Start-Process $file -ArgumentList (@('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=`"$work\setup.log`"") + $more) -PassThru
    $p.WaitForExit()
    if ($p.ExitCode) { throw "$file ended with $($p.ExitCode)" }
}
function Install([string[]]$more = @()) { Start-Setup "$work\Furl-Setup.exe" $more }
function Install-Old([string[]]$more = @()) { Start-Setup "$work\Furl-Setup-Old.exe" $more }
# As the app does it when it updates itself.
function Update {
    $p = Start-Process "$work\Furl-Setup.exe" -ArgumentList '/SILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/CLOSEAPPLICATIONS', "/LOG=`"$work\setup.log`"" -PassThru
    $p.WaitForExit()
    if ($p.ExitCode) { throw "The update ended with $($p.ExitCode)" }
}
# The window of a copy that somebody else has started, or nothing.
function Find-App($copy) {
    $script:found = $null
    [void](Wait-Until 20 {
        $script:found = Get-Process FurlApp -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$($copy.App)\*" -and $_.MainWindowHandle -ne 0 }
        $script:found
    })
    $script:found
}
function Uninstall($copy) {
    if (!(Test-Path "$($copy.App)\unins000.exe")) { return }
    Start-Setup "$($copy.App)\unins000.exe"
    # its second process goes on after the first one has ended
    [void](Wait-Until 20 { !(Test-Path $copy.App) -and !(Get-Process _unins*, _iu* -ErrorAction SilentlyContinue) })
}
function Start-App($copy) {
    # with settings of its own: what the others write into theirs is not for it
    $app = Start-Process "$($copy.App)\FurlApp.exe" "--settings `"$work\app.json`"" -PassThru
    [void](Wait-Until 20 { $app.Refresh(); $app.MainWindowHandle -ne 0 })
    $app
}
# what is switched on in Explorer: 2 .furl files, 4 menu, 8 other archives
function Read-State {
    $p = Start-Process "$($new.App)\FurlApp.exe" '--state --below Software\FurlTest' -PassThru -Wait
    $p.ExitCode
}
function Read-Path($copy) {
    $k = $copy.Root.OpenSubKey('Software\FurlTest\Environment')
    if ($k) {
        try { $k.GetValue('Path', $null, 'DoNotExpandEnvironmentNames') } finally { $k.Dispose() }
    }
}
function Set-Path($copy, $text) {
    $k = $copy.Root.CreateSubKey('Software\FurlTest\Environment')
    try {
        if ($null -eq $text) { $k.DeleteValue('Path', $false) } else { $k.SetValue('Path', $text, 'ExpandString') }
    } finally { $k.Dispose() }
}
# What the tests are about, one line each.
$script:bad = 0
$begun = Get-Date
function Check([string]$what, [bool]$good, $seen) {
    if (!$good) { $script:bad++ }
    '  {0}  {1}{2}' -f $(if ($good) { 'ok    ' } else { 'WRONG ' }), $what, $(if (!$good -and $null -ne $seen) { ": $seen" })
}
# The package as Windows has it: for everybody, with all its files where the installer has put them, and without a signature.
function Find-Package([string]$which = 'FindProvisionedPackages') {
    # only Windows PowerShell knows these functions
    powershell.exe -NoProfile -Command "[void][Windows.Management.Deployment.PackageManager, Windows.Management.Deployment, ContentType = WindowsRuntime]
        foreach (`$p in [Windows.Management.Deployment.PackageManager]::new().$which()) {
            if (`$p.Id.Name -eq '$package') { `$p.EffectiveExternalPath + ', signature: ' + `$p.SignatureKind + ', good: ' + `$p.Status.VerifyIsOK() }
        }"
}
function Test-Gone($copy) {
    if ($hasNewMenu) { Check 'the package is gone, for everybody' (!(Find-Package) -and !(Find-Package 'FindPackages')) (Find-Package 'FindPackages') }
    $left = @($copy.App, $copy.Entry, $desktop, $menu, "$($copy.Registry)\Classes", "$($copy.Registry)\Furl", "$($copy.Registry)\RegisteredApplications" |
        Where-Object { Test-Path -LiteralPath $_ })
    Check 'nothing stays behind' (!$left) ($left -join ', ')
}
# As the settings of 1.1.1 know what is in the right-click menu, and the registry has it.
function Write-OldMenu {
    $key, $command = '*\shell\Furl.Create', "`"$($old.App)\FurlApp.exe`" --create `"%1`""
    $values = @(, @($key, 'MUIVerb', 'Furl into an archive')) + , @("$key\command", '', $command)
    $record = @{ explorerMenu = @{ values = $values; keys = @('*', '*\shell', $key, "$key\command") }; updatesChecked = '1' }
    [IO.File]::WriteAllText($settings, ($record | ConvertTo-Json -Depth 5))
    foreach ($v in $values) {
        $k = $old.Root.CreateSubKey("Software\FurlTest\Classes\$($v[0])")
        $k.SetValue($v[1], $v[2])
        $k.Dispose()
    }
}
# As 1.2 and 1.3 have written it, each command by itself.
function Write-FormerMenu {
    $all = [ordered]@{}
    foreach ($what in '*', 'Directory') { $all["$what\shell\Furl.Create1Here"] = 'Furl here', '--create-here'; $all["$what\shell\Furl.Create2To"] = 'Furl into an archive...', '--create' }
    foreach ($e in '.furl', '.zip') {
        $all["SystemFileAssociations\$e\shell\Furl.Extract1Here"] = 'Unfurl here', '--extract-here'
        $all["SystemFileAssociations\$e\shell\Furl.Extract2To"] = 'Unfurl to...', '--extract'
    }
    foreach ($key in $all.Keys) {
        $k = $new.Root.CreateSubKey("Software\FurlTest\Classes\$key")
        $k.SetValue('MUIVerb', $all[$key][0])
        $k.SetValue('Icon', "`"$($new.App)\FurlApp.exe`",0")
        if ($key -like '*Create*') { $k.SetValue('MultiSelectModel', 'Player') }
        $c = $k.CreateSubKey('command')
        $c.SetValue('', "`"$($new.App)\FurlApp.exe`" $($all[$key][1]) `"%1`"")
        $c.Dispose(); $k.Dispose()
    }
}
# Explorer has the library run in a process of its own. This does the same, and leaves it in use until Stop-Using. Windows does not show such classes to programs with
# administrator rights, so the Explorer of the desktop starts one without.
function Use-Library {
    New-Item "$work\use" -ItemType File -Force | Out-Null
    $script = "`$it = [Activator]::CreateInstance([Type]::GetTypeFromCLSID('$class')); if (`$it) { New-Item '$work\used' }; while (Test-Path '$work\use') { Start-Sleep -Milliseconds 100 }"
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($script))
    $desktop = (New-Object -ComObject Shell.Application).Windows().Item([uint32]8) # SWC_DESKTOP
    $desktop.Document.Application.ShellExecute("$PSHOME\pwsh.exe", "-NoProfile -EncodedCommand $encoded", '', 'open', 0)
    Wait-Until 20 { Test-Path "$work\used" }
}
function Stop-Using { Remove-Item "$work\use", "$work\used" -ErrorAction SilentlyContinue }
# What Explorer shows of Furl: a single entry everywhere, with these commands in it, and the same in the menu of Windows 11.
function Test-Menu {
    $create = 'Furl here', 'Furl into an archive...'
    $extract = 'Unfurl here', 'Unfurl to...'
    New-Item -ItemType Directory "$work\menu\folder" -Force | Out-Null
    'a.txt', 'b.txt', 'a.zip', 'a.furl' | ForEach-Object { Set-Content "$work\menu\$_" 'x' }
    $cases = [ordered]@{ 'a.txt' = $create; 'folder' = $create; 'a.txt,b.txt,folder' = $create; 'a.zip' = $extract + $create; 'a.furl' = $extract + 'Test archive' + $create }
    # from 101 on Windows leaves out what starts a program for each of them
    1..120 | ForEach-Object { New-Item -ItemType Directory "$work\menu\folder $_" -Force | Out-Null }
    $cases[(1..120 | ForEach-Object { "folder $_" }) -join ','] = $create
    foreach ($case in $cases.Keys) {
        $files = ($case -split ',' | ForEach-Object { "'$work\menu\$_'" }) -join ','
        $library = if ($hasNewMenu) { "$($new.App)\FurlMenu.dll" }
        $lines = @(pwsh -NoProfile -STA -Command "& '$PSScriptRoot\menu.ps1' '$($new.Registry)\Classes' $files '$library'")
        $ours = @($lines | Where-Object { $_ -match 'furl|Test archive|^Windows 11$' })
        $what = if ($case.Length -gt 100) { "$(@($case -split ',').Count) folders" } else { $case }
        $entry = @('Furl') + ($cases[$case] | ForEach-Object { "    $_" })
        Check "one entry on $what" (($ours -join '|') -ceq (($entry + $(if ($hasNewMenu) { @('Windows 11') + $entry })) -join '|')) ($lines -join '|')
    }
}

$tests = [ordered]@{
    'PATH'              = {
        $cases = [ordered]@{
            'nothing there'      = $null
            'empty'              = ''
            'one'                = 'C:\Tools'
            'ends with ;'        = 'C:\Tools;'
            'variables'          = '%SystemRoot%\system32;%SystemRoot%;%LOCALAPPDATA%\Microsoft\WindowsApps;'
            'empty parts'        = 'C:\A;;C:\B;'
            'quotes and unicode' = "`"C:\With; semicolon`";D:\$([char]0x8CC7)$([char]0x6599)\bin;C:\$([char]0xDC)ml"
            'very long'          = (1..200 | ForEach-Object { "C:\Some Folder $_\bin" }) -join ';'
        }
        foreach ($name in $cases.Keys) {
            $before = $cases[$name]
            Set-Path $new $before
            Install '/TASKS="path"'
            $with = Read-Path $new
            Install '/TASKS="path"'  # it must not be there twice
            $again = Read-Path $new
            Install  # an update
            $updated = Read-Path $new
            Uninstall $new
            $after = Read-Path $new
            $semicolon = if ($before -and !$before.EndsWith(';')) { ';' } else { '' }
            $want = if ($null -ne $before) { "$before$semicolon$($new.App)" }  # what is not there is not made
            # a semicolon at the end may stay
            $good = $with -ceq $want -and $again -ceq $with -and $updated -ceq $with -and ($after -ceq $before -or $after -ceq "$before;")
            Check $name $good "`n    before $before`n    with   $with`n    again  $again`n    update $updated`n    after  $after"
        }
    }
    'new, then updates' = {
        Set-Path $new 'C:\Tools'
        Install
        $all = 'FurlApp.exe', 'furl.exe', 'FurlNoAVX2.dll', 'Furl.sfx', '7z.dll', 'License.txt', '7-Zip License.txt' | ForEach-Object { "$($new.App)\$_" }
        Check 'everything is in Program Files and in the start menu' (!($all + $menu | Where-Object { !(Test-Path $_) }))
        Check 'Windows knows where' ((Get-ItemProperty $new.Entry).InstallLocation.TrimEnd('\') -eq $new.App)
        Check 'Explorer has everything' ((Read-State) -eq 14) (Read-State)
        Test-Menu
        if ($hasNewMenu) {
            Check 'Windows 11 has the package, for everybody' ((Find-Package) -eq "$($new.App), signature: None, good: True") (Find-Package)
            Check 'and its picture' (Test-Path "$($new.App)\Furl.png")
            Check 'and starts its library' (Use-Library)
            Install
            Check 'an update replaces it while it is in use' (Test-Path "$($new.App)\FurlMenu.*.old")
            Check 'and leaves the package' ((Find-Package) -eq "$($new.App), signature: None, good: True") (Find-Package)
            Stop-Using
        } else {
            $parts = 'FurlMenu.dll', 'Furl.msix', 'Furl.png' | Where-Object { Test-Path "$($new.App)\$_" }
            Check 'Windows 10 has nothing of the package' (!$parts) ($parts -join ', ')
        }
        $about = Get-ItemProperty "$($new.Registry)\Furl\Capabilities\FileAssociations"
        Check 'and offers Furl for other archives' ($about.'.furl' -eq 'Furl.Archive' -and $about.'.zip' -eq 'Furl.OtherArchive')
        Check 'PATH has it, the desktop does not' ((Read-Path $new) -eq "C:\Tools;$($new.App)" -and !(Test-Path $desktop))
        # what somebody has switched off in the settings and elsewhere
        Start-Process "$($new.App)\FurlApp.exe" '--register "open" --below Software\FurlTest' -Wait
        Set-Path $new 'C:\Tools'
        Install
        Check 'an update leaves it switched off' ((Read-State) -eq 2 -and (Read-Path $new) -eq 'C:\Tools') "$(Read-State), $(Read-Path $new)"
        if ($hasNewMenu) { Check 'the package as well' (!(Find-Package)) (Find-Package) }
        Install '/TASKS="menu,desktopicon"'
        Check 'the boxes count when they are there' ((Read-State) -eq 4 -and (Test-Path $desktop)) (Read-State)
        $app = Start-App $new
        Update
        Check 'an update closes the app' $app.HasExited
        $app = Find-App $new
        Check 'and opens it again' ($null -ne $app)
        if ($hasNewMenu) { Check 'the library is in use again' (Use-Library) }
        $clock = [Diagnostics.Stopwatch]::StartNew()
        Uninstall $new
        Check 'the uninstaller does, too' $app.HasExited
        Check 'and does not wait for Explorer' ($clock.Elapsed.TotalSeconds -lt 20) $clock.Elapsed
        Stop-Using
        Test-Gone $new
    }
    'menu of 1.3'       = {
        Install '/TASKS="open"'
        Write-FormerMenu
        Install
        Check 'an update knows what was switched on' ((Read-State) -eq 14) (Read-State)
        Test-Menu
        Write-FormerMenu
        Uninstall $new
        Test-Gone $new
    }
    'could never run'   = {
        # As up to 1.6.1 on Windows 10 before version 2004: all that the old copy does is to say that the processor is not good enough. These programs do that because they ask for one thing more than AVX2,
        # which no processor has ever had, and have no library beside them.
        Set-Path $new 'C:\Tools'
        Install '/TASKS=""'
        Remove-Item "$($new.App)\FurlNoAVX2.dll"
        foreach ($program in 'furl.exe', 'FurlApp.exe') {
            $bytes = [IO.File]::ReadAllBytes("$($new.App)\$program")
            $looks = "$([char]0xF7)$([char]0xC3)$([char]0x28)$([char]1)$([char]0)$([char]0)" # test ebx, BMI1 | AVX2 | BMI2
            $bytes[[Text.Encoding]::Latin1.GetString($bytes).IndexOf($looks, [StringComparison]::Ordinal) + 4] = 0x40
            [IO.File]::WriteAllBytes("$($new.App)\$program", $bytes)
        }
        & "$($new.App)\furl.exe" --version 2>$null
        Check 'it does not run any more' ($LASTEXITCODE -eq 2) $LASTEXITCODE
        Install
        Check 'the next version is as good as a new installation' ((Read-State) -eq 14 -and (Read-Path $new) -eq "C:\Tools;$($new.App)") "$(Read-State), $(Read-Path $new)"
        Check 'and runs' ((& "$($new.App)\furl.exe" --version) -like 'furl *')
        Uninstall $new
        Test-Gone $new
    }
    'move from AppData' = {
        Set-Path $new 'C:\Tools'
        Set-Path $old 'C:\Mine'
        Install-Old '/TASKS="path,desktopicon"'
        Write-OldMenu
        $app = Start-App $old
        Update
        Check 'the old one has closed itself' $app.HasExited
        Check 'and the new one is open' ($null -ne (Find-App $new))
        $left = @($old.App, $old.Entry, $oldDesktop, "$($old.Registry)\Classes\*" | Where-Object { Test-Path -LiteralPath $_ })
        Check 'and is gone with all it had' (!$left) ($left -join ', ')
        Check 'PATH has moved' ((Read-Path $old) -in 'C:\Mine', 'C:\Mine;' -and (Read-Path $new) -eq "C:\Tools;$($new.App)") "$(Read-Path $old) $(Read-Path $new)"
        Check 'the right-click menu is there again, as before without other archives' ((Read-State) -eq 6) (Read-State)
        Check 'and the icon on the desktop' (Test-Path $desktop)
        Uninstall $new
        Test-Gone $new
    }
    'move of little'    = {
        Set-Path $new 'C:\Tools'
        Set-Path $old 'C:\Mine'
        Install-Old '/TASKS=""'
        if (Test-Path $settings) { Remove-Item $settings }
        Remove-Item $old.Entry  # as if somebody had cleaned up the list of programs
        Install
        Check 'what was switched off stays so' ((Read-State) -eq 2 -and (Read-Path $new) -eq 'C:\Tools' -and !(Test-Path $desktop)) (Read-State)
        Check 'the old one is gone' (!(Test-Path $old.App) -and !(Test-Path $old.Entry))
        Uninstall $new
        Test-Gone $new
    }
}

if ((Test-Path $new.Entry) -or (Test-Path $old.Entry)) { throw 'There is a "Furl Test" already, probably from an earlier run. Uninstall it first.' }
if ((Get-Content (Join-Path $root 'Cargo.toml') -Raw) -notmatch '(?m)^version = "(\d+\.\d+\.\d+)"') { throw 'No version in Cargo.toml.' }
$version = $matches[1]
$iscc = Get-ChildItem "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" -ErrorAction SilentlyContinue |
    Select-Object -First 1
New-Item -ItemType Directory $work | Out-Null
try {
    & "$PSScriptRoot\package\pack.ps1" "$work\Furl.msix" $package $class
    foreach ($script in 'Furl.iss', 'old.iss') {
        & $iscc.FullName /Q "/DAppVersion=$version" "/DTest=$work" "/DSourceDir=$root\dist\Furl-$version" "/DOutputDir=$work" (Join-Path $PSScriptRoot $script)
        if ($LASTEXITCODE) { throw "$script does not compile. Has build.ps1 been run?" }
    }
    foreach ($name in $tests.Keys | Where-Object { $_ -like "*$Only*" }) {
        $name
        & $tests[$name]
    }
} finally {
    Stop-Using
    Get-Process FurlApp -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$($new.App)\*" -or $_.Path -like "$($old.App)\*" } | Stop-Process
    Uninstall $old
    Uninstall $new
    foreach ($copy in $new, $old) { $copy.Root.DeleteSubKeyTree('Software\FurlTest', $false) }
    # An uninstaller works from a copy of itself that it cannot take away. The next one would do that, but looks in another folder.
    Get-ChildItem ([IO.Path]::GetTempPath()) -Directory -Filter 'is-*-uninstall.tmp' |
        Where-Object { $_.CreationTime -ge $begun -and (Test-Path "$($_.FullName)\_unins-done.tmp") } | Remove-Item -Recurse -Force
    if ($script:bad) { "$($script:bad) WRONG, see $work\setup.log" } else { Remove-Item $work -Recurse; 'all right' }
}
if ($script:bad) { exit 1 }

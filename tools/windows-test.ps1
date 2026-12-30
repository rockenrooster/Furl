# Furl on another Windows, for real. Makes a virtual PC from an installation image of Microsoft, installs Furl there over an earlier one, works with it as people do, updates it while it is open, and
# removes it. Nothing else shows what an old Windows does not know: up to 1.6.1 no Furl started on Windows 10 1809, and nobody had noticed. Nobody has to sit in front of it.
# Needs an elevated PowerShell 7, Hyper-V, what build.ps1 has made, 4 GB of memory, 15 GB on a disk and a quarter of an hour.
#
#   .\tools\windows-test.ps1 -Iso FILE [-WithoutAvx] [-Before FILE] [-App target\quick\FurlApp.exe] [-Index 1] [-Work FOLDER] [-Log FOLDER]
#
# -Iso: for x64. Microsoft offers trial versions in its Evaluation Center. The oldest Windows that Furl is for is 10 1809, and that is LTSC 2019. Its trial period may be over: then it goes off an hour after
#       it has started, which is long enough.
# -WithoutAvx: turns AVX off in that Windows, so FurlNoAVX2.dll has to do all the work, and any AVX instruction in it crashes. AVX stays on while the installer runs: Inno Setup only asks the CPU whether it has
#       AVX, not whether Windows uses it, so its installers crash there. On CPUs that really have no AVX, they work.
# -Before: the installer of an earlier version, usually the last release. The new one comes over it.
# -App: the app with its fake engine, as tools/app-test.py builds it. Its self-test runs there as well. For -WithoutAvx, `app-test.py --no-avx2` also makes its FurlNoAVX2.dll, in ..\no-avx2\quick beside it.
#
# The virtual PC has no network. Nothing is done to a disk that is not certainly the file that has just been made in the folder: Attach looks at that, and stops everything otherwise. In the end the virtual
# PC and the folder are gone, whatever has happened; what it said and the pictures stay in a new folder in -Log. It never removes anything that was there before.
param(
    [Parameter(Mandatory)][string]$Iso, [switch]$WithoutAvx, [string]$Before, [string]$App, [int]$Index = 1, [string]$Work = (Join-Path ([IO.Path]::GetTempPath()) "furl-windows-test-$PID"), [string]$Log
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = Split-Path $PSScriptRoot
if (!([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'This needs an elevated PowerShell.' }
if ($PSVersionTable.PSVersion.Major -lt 7) { throw 'This needs PowerShell 7 (pwsh).' }
if (!(Get-Command New-VM -ErrorAction SilentlyContinue)) { throw 'This needs Hyper-V.' }
if ((Get-Content (Join-Path $root 'Cargo.toml') -Raw) -notmatch '(?m)^version = "(\d+\.\d+\.\d+)"') { throw 'No version in Cargo.toml.' }
$version = $matches[1]
$setup, $programs = "$root\dist\Furl-Setup.exe", "$root\dist\Furl-$version"
if (!(Test-Path $setup) -or !(Test-Path "$programs\furl.exe")) { throw "There is no Furl $version in dist\. Run build.ps1 first." }
if ((Get-Item $setup).VersionInfo.ProductVersion.Trim() -ne $version) { throw "dist\Furl-Setup.exe is not that of $version." }
$Iso = (Resolve-Path $Iso).Path
if ($App -and $WithoutAvx) { $appLibrary = Join-Path (Split-Path (Split-Path (Resolve-Path $App))) 'no-avx2\quick\FurlNoAVX2.dll' }
foreach ($file in $Before, $App, $appLibrary) { if ($file -and !(Test-Path $file)) { throw "There is no $file." } }
if (Test-Path $Work) { throw "There is a folder $Work already." }
if (!$Log) { $Log = Join-Path $root 'target\windows-test' }
$Log = Join-Path $Log "$(Get-Date -Format 'yyyy-MM-dd HH-mm-ss') $PID"
if (Test-Path -LiteralPath $Log) { throw "There is a folder $Log already." }
$vmName, $size = "furl-windows-test-$PID", 40GB
$who = [pscredential]::new('FURLTEST\Furl', (ConvertTo-SecureString 'furl-test-1' -AsPlainText -Force)) # of a PC that nobody can reach and that is gone in the end

# ---- the disk with Windows on it

$attached = [Collections.Generic.List[string]]::new()
function Attach([string]$File, [long]$Wanted) {
    $n = (Mount-DiskImage -ImagePath $File -NoDriveLetter -PassThru | Get-DiskImage).Number
    $attached.Add($File)
    $disk = Get-Disk -Number $n
    if ($disk.BusType -ne 'File Backed Virtual' -or $disk.Location -ne $File -or $disk.Size -ne $Wanted -or $disk.PartitionStyle -ne 'RAW') {
        throw "Disk $n is not certainly ${File}: $($disk.BusType), $($disk.Location), $($disk.Size) bytes, $($disk.PartitionStyle)."
    }
    $n
}
function Detach([string]$File) { Dismount-DiskImage -ImagePath $File | Out-Null; [void]$attached.Remove($File) }
function Run([string]$Program) {
    $said = & $Program @args 2>&1 | ForEach-Object { "$_" }
    if ($LASTEXITCODE) { throw "$Program $args failed ($LASTEXITCODE): $($said -join ' ')" }
}
# What Windows would ask whoever has just bought the PC. Somebody is signed in from the start.
$answers = @'
<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State">
  <settings pass="specialize">
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <ComputerName>FURLTEST</ComputerName><TimeZone>UTC</TimeZone>
    </component>
  </settings>
  <settings pass="oobeSystem">
    <component name="Microsoft-Windows-International-Core" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <InputLocale>en-US</InputLocale><SystemLocale>en-US</SystemLocale><UILanguage>en-US</UILanguage><UserLocale>en-US</UserLocale>
    </component>
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <OOBE>
        <HideEULAPage>true</HideEULAPage><HideLocalAccountScreen>true</HideLocalAccountScreen><HideOEMRegistrationScreen>true</HideOEMRegistrationScreen>
        <HideOnlineAccountScreens>true</HideOnlineAccountScreens><HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE><ProtectYourPC>3</ProtectYourPC>
      </OOBE>
      <UserAccounts><LocalAccounts><LocalAccount wcm:action="add">
        <Name>Furl</Name><Group>Administrators</Group><Password><Value>furl-test-1</Value><PlainText>true</PlainText></Password>
      </LocalAccount></LocalAccounts></UserAccounts>
      <AutoLogon><Enabled>true</Enabled><Username>Furl</Username><LogonCount>999</LogonCount><Password><Value>furl-test-1</Value><PlainText>true</PlainText></Password></AutoLogon>
    </component>
  </settings>
</unattend>
'@
function New-System([string]$File) {
    $image = Mount-DiskImage -ImagePath $Iso -NoDriveLetter -Access ReadOnly -PassThru
    $attached.Add($Iso)
    $sources = "$(($image | Get-Volume).UniqueId)sources"
    $wim = 'install.wim', 'install.esd' | ForEach-Object { "$sources\$_" } | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    if (!$wim) { throw "There is no install.wim in $Iso." }
    New-VHD -Path $File -SizeBytes $size -Dynamic | Out-Null
    $n = Attach $File $size
    Initialize-Disk -Number $n -PartitionStyle GPT
    $start, $windows = "$Work\start", "$Work\windows"
    New-Item -ItemType Directory $start, $windows | Out-Null
    $first = New-Partition -DiskNumber $n -Size 200MB -GptType '{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}'
    $first | Format-Volume -FileSystem FAT32 -Confirm:$false | Out-Null
    $second = New-Partition -DiskNumber $n -UseMaximumSize
    $second | Format-Volume -FileSystem NTFS -Confirm:$false | Out-Null
    $first | Add-PartitionAccessPath -AccessPath $start
    $second | Add-PartitionAccessPath -AccessPath $windows
    try {
        Run dism.exe /English /Quiet /Apply-Image "/ImageFile:$wim" "/Index:$Index" "/ApplyDir:$windows"
        Run bcdboot.exe "$windows\Windows" /s $start /f UEFI
        New-Item -ItemType Directory "$windows\Windows\Panther" -Force | Out-Null
        Set-Content "$windows\Windows\Panther\unattend.xml" $answers -Encoding utf8
    } finally {
        $first | Remove-PartitionAccessPath -AccessPath $start -ErrorAction SilentlyContinue
        $second | Remove-PartitionAccessPath -AccessPath $windows -ErrorAction SilentlyContinue
    }
    Detach $File
    Detach $Iso
    icacls.exe $windows /reset /q | Out-Null # it has taken over the rights of the drive that was in there, and nobody could delete it
}

# ---- the virtual PC

$there = $null
$script:pc = $null # the one that this run has made, and no other that is called like it
function Remove-Pc {
    if (!$script:pc) { return }
    $vm = Get-VM -Id $script:pc.Id
    if ($vm.State -ne 'Off') { Stop-VM -VM $vm -TurnOff -Force -WarningAction SilentlyContinue }
    Remove-VM -VM $vm -Force
}
# Until somebody is signed in and has a desktop.
function Wait-There {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($clock.Elapsed.TotalMinutes -lt 15) {
        $ready = try { Invoke-Command -VMName $vmName -Credential $who { [bool](Get-Process explorer -IncludeUserName -ErrorAction SilentlyContinue | Where-Object UserName -like '*\Furl') } -ErrorAction Stop } catch { $false }
        if ($ready) { $script:there = New-PSSession -VMName $vmName -Credential $who; return "    signed in after $([int]$clock.Elapsed.TotalSeconds) s" }
        Start-Sleep 3
    }
    throw 'Nobody is signed in after 15 minutes.'
}
function Restart-There { Remove-PSSession $script:there; Restart-VM -Name $vmName -Force -Type Reboot; Start-Sleep 5; Wait-There }
function Set-Avx([bool]$On) {
    Invoke-Command -Session $there -ArgumentList $On { param($on) $(if ($on) { bcdedit.exe /deletevalue '{current}' xsavedisable } else { bcdedit.exe /set '{current}' xsavedisable 1 }) | Out-Null }
    Restart-There
}
$script:bad = 0
# Runs a part of the script for the other side on the desktop there, with the rights of an administrator or without, and shows what it says.
function Do-There([string]$Part, [switch]$AsAdministrator, [int]$Minutes = 5) {
    Write-Host $Part
    $said = Invoke-Command -Session $there -ArgumentList $Part, $(if ($AsAdministrator) { 'Highest' } else { 'Limited' }), $Minutes {
        param($part, $level, $minutes)
        Remove-Item C:\furl\said.txt -ErrorAction SilentlyContinue
        $command = "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -Command `"& C:\furl\there.ps1 '$part' *>&1 | Out-File C:\furl\said.txt -Encoding UTF8 -Width 500`""
        $as = New-ScheduledTaskPrincipal -UserId Furl -LogonType Interactive -RunLevel $level
        Register-ScheduledTask furl-test -Force -Action (New-ScheduledTaskAction -Execute powershell.exe -Argument $command) -Principal $as | Out-Null
        Start-ScheduledTask furl-test
        Start-Sleep 1
        $clock = [Diagnostics.Stopwatch]::StartNew()
        while ((Get-ScheduledTask furl-test).State -eq 'Running' -and $clock.Elapsed.TotalMinutes -lt $minutes) { Start-Sleep -Milliseconds 300 }
        $late = (Get-ScheduledTask furl-test).State -eq 'Running'
        Get-Content C:\furl\said.txt -Encoding UTF8 -ErrorAction SilentlyContinue
        if ($late) { "  WRONG   it does not come to an end within $minutes minutes"; Stop-ScheduledTask furl-test }
        Unregister-ScheduledTask furl-test -Confirm:$false
    }
    if (!($said -match '^  (ok|WRONG) ')) { $said = @($said) + '  WRONG   it says nothing' }
    foreach ($line in $said) { if ("$line".Trim()) { Write-Host $line } }
    $script:bad += @($said -match '^  WRONG ').Count
}

# ---- what happens on the other side, in the PowerShell that every Windows has

$other = @'
param([string]$Part)
$ErrorActionPreference = 'Stop'
$program, $withoutAvx = Get-Content C:\furl\what.txt
$withoutAvx = $withoutAvx -eq 'True'
$app, $furl, $data = "$env:ProgramFiles\Furl", "$env:ProgramFiles\Furl\furl.exe", 'C:\furl\data'
$entry = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{E6A8C772-4A80-4EC4-AA5F-BCE8049E0667}_is1'
Add-Type -AssemblyName System.Drawing, UIAutomationClient, UIAutomationTypes
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class Native {
    [DllImport("kernel32")] public static extern bool IsProcessorFeaturePresent(uint what);
    [DllImport("user32")] public static extern bool PostMessageW(IntPtr window, uint what, IntPtr a, IntPtr b);
}
"@
function Check([string]$What, [bool]$Good, $Seen) { "  $(if ($Good) { 'ok   ' } else { 'WRONG' })   $What$(if (!$Good -and $null -ne $Seen) { ": $Seen" })" }
# names and contents, in an order that does not depend on the language
function Look([string]$Folder) {
    $all = @(Get-ChildItem -LiteralPath $Folder -Recurse -Force -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName.Substring($Folder.Length) + ' ' + $(if ($_.PSIsContainer) { 'folder' } else { (Get-FileHash -LiteralPath $_.FullName -ErrorAction SilentlyContinue).Hash }) })
    [Array]::Sort($all, [StringComparer]::Ordinal)
    $all -join "`n"
}
function Picture([string]$Name) {
    $all = [Drawing.Bitmap]::new(1280, 800); $g = [Drawing.Graphics]::FromImage($all)
    try { $g.CopyFromScreen(0, 0, 0, 0, $all.Size); $all.Save("C:\furl\pictures\$Name.png") } catch { "    no picture: $_" } finally { $g.Dispose(); $all.Dispose() }
}
function Windows-Of($Process) { [Windows.Automation.AutomationElement]::RootElement.FindAll('Children', [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ProcessIdProperty, $Process.Id)) }
# all that a screen reader would find in its windows
function Names-In($Process) { foreach ($w in Windows-Of $Process) { foreach ($x in $w.FindAll('Subtree', [Windows.Automation.Condition]::TrueCondition)) { if ($x.Current.Name) { $x.Current.Name } } } }
# Until it has a window. PowerShell takes a handle of 0 for true, so it has to be compared.
function Start-App([string]$Words) {
    $p = Start-Process "$app\FurlApp.exe" $Words -PassThru
    for ($i = 0; $i -lt 300 -and !$p.HasExited -and $p.MainWindowHandle -eq 0; $i++) { Start-Sleep -Milliseconds 100; $p.Refresh() }
    $p
}
function Stop-App { Get-Process FurlApp -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep -Milliseconds 500 }
# Which build does the work: on a processor without AVX2 it has to be the library, on any other nobody may load it. A process keeps its first answer until Refresh().
function Uses-Library($Process) { $Process.Refresh(); [bool]($Process.Modules | Where-Object ModuleName -eq 'FurlNoAVX2.dll') }
function Is-RightBuild($Process) { (Uses-Library $Process) -eq $withoutAvx }
# What a program says, complaints as well: with 'Stop' the old PowerShell takes the first one for a mistake of the script.
function Ask([string]$Program) { $ErrorActionPreference = 'Continue'; (& $Program @args 2>&1 | ForEach-Object { "$_" }) -join ' ' }
# Messages that are on the screen are written down and closed.
function Close-Messages {
    $class = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ClassNameProperty, '#32770')
    foreach ($w in [Windows.Automation.AutomationElement]::RootElement.FindAll('Children', $class)) {
        $script:messages += (@($w.FindAll('Subtree', [Windows.Automation.Condition]::TrueCondition)) | ForEach-Object { $_.Current.Name } | Where-Object { $_ }) -join ' / '
        [void][Native]::PostMessageW([IntPtr]$w.Current.NativeWindowHandle, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) # WM_CLOSE
        Start-Sleep -Milliseconds 300
    }
}
# An installer without questions, and in $messages what anybody has shown meanwhile.
function Install([string]$File, [string]$Words) {
    $script:messages = @()
    $p = Start-Process $File $Words -PassThru
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while (!$p.HasExited -and $clock.Elapsed.TotalMinutes -lt 4) { Close-Messages; Start-Sleep -Milliseconds 200 }
    Close-Messages
    if (!$p.HasExited) { $p | Stop-Process -Force; return -1 }
    $p.ExitCode
}
$quietly = '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART'

trap { "  WRONG   it has ended early: $_ $($_.InvocationInfo.PositionMessage)"; exit 1 }
switch ($Part) {
    'this PC' {
        $v = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
        "    $($v.ProductName), $($v.CurrentBuild).$($v.UBR), $((Get-CimInstance Win32_Processor | Select-Object -First 1).Name.Trim())"
        "    Windows says: SSE4.2 $([Native]::IsProcessorFeaturePresent(38)), AVX $([Native]::IsProcessorFeaturePresent(39)), AVX2 $([Native]::IsProcessorFeaturePresent(40))"
        Check "the wide registers are $(if ($withoutAvx) { 'off' } else { 'on' })" ([Native]::IsProcessorFeaturePresent(17) -ne $withoutAvx)
    }
    'the earlier version' {
        $code = Install 'C:\furl\before.exe' $quietly
        $said = Ask $furl --version
        "    exit code of furl.exe there: $LASTEXITCODE, it says: $said"
        $messages | ForEach-Object { "    message: $_" }
        Check 'it is installed' ($code -eq 0 -and (Test-Path "$app\FurlApp.exe")) $code
    }
    'installing' {
        $code = Install 'C:\furl\Furl-Setup.exe' $quietly
        Check 'the installer is content' ($code -eq 0) $code
        Check 'and nobody shows a message meanwhile' (!$messages) ($messages -join '; ')
        $missing = Get-Content C:\furl\files.txt -Encoding UTF8 | Where-Object { $_ -notmatch '^(Read me\.txt|Furl\.msix|FurlMenu\.dll)$' -and !(Test-Path "$app\$_") }
        Check 'everything is there' (!$missing) ($missing -join ', ')
        Check 'Windows lists it' ((Get-ItemProperty $entry).DisplayVersion -eq $program) (Get-ItemProperty $entry).DisplayVersion
        Check 'the start menu has it' (Test-Path "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\Furl.lnk")
        $path = [Environment]::GetEnvironmentVariable('Path', 'Machine')
        Check 'and PATH' (($path -split ';') -contains $app) $path
        $state = (Start-Process "$app\FurlApp.exe" '--state' -PassThru -Wait).ExitCode
        Check 'Explorer has the menu, its own files and other archives' ($state -eq 14) $state
    }
    'the command line' {
        Set-Location C:\furl
        $said = Ask $furl --version
        Check 'furl.exe says its version' ($LASTEXITCODE -eq 0 -and $said -eq "furl $program") "$LASTEXITCODE, $said"
        $want = Look "$data\in"
        $p = Start-Process $furl 'a', 'big.furl', 'data\in', '-4', '-q' -WindowStyle Hidden -PassThru
        $libraries = @() # at the very beginning and end a process has none of them, or does not say
        while (!$p.HasExited) { $p.Refresh(); try { foreach ($m in $p.Modules) { $libraries += $m.ModuleName } } catch { }; Start-Sleep -Milliseconds 20 }
        Check "$(if ($withoutAvx) { 'FurlNoAVX2.dll' } else { 'furl.exe' }) does the work" ($libraries -contains 'kernel32.dll' -and ($libraries -contains 'FurlNoAVX2.dll') -eq $withoutAvx) (($libraries | Sort-Object -Unique) -join ', ')
        foreach ($level in 1, 2, 3, 4) {
            & $furl a "there-$level.furl" data\in "-$level" -q; $made = $LASTEXITCODE
            foreach ($which in 'there', 'here') {
                $from = if ($which -eq 'there') { "there-$level.furl" } else { "data\here-$level.furl" }
                & $furl x $from -o "out-$which-$level" -q
                Check "-${level}: $(if ($which -eq 'there') { 'what it has packed itself' } else { 'what the other PC has packed' }) comes out the same" ($LASTEXITCODE -eq 0 -and $made -eq 0 -and (Look "C:\furl\out-$which-$level\in") -ceq $want) "$made, $LASTEXITCODE"
                Remove-Item "C:\furl\out-$which-$level" -Recurse -Force -ErrorAction SilentlyContinue
            }
        }
        foreach ($kind in 'with a password', 'zip', '7z', 'tar', 'tar.gz', 'tar.bz2', 'tar.xz') {
            $secret = $kind -eq 'with a password'
            $file, $words = $(if ($secret) { 'secret.furl' } else { "a.$kind" }), @(if ($secret) { '-p', 'secret' })
            & $furl a $file data\in -q @words; $made = $LASTEXITCODE
            & $furl x $file -o out -q @words
            # not every kind can have all these names and an empty folder
            $good = if ($secret) { (Look C:\furl\out\in) -ceq $want } else { !(Compare-Object (($want -split "`n") -notmatch ' folder$') ((Look C:\furl\out\in) -split "`n" -notmatch ' folder$')) }
            Check "$kind comes out the same" ($made -eq 0 -and $LASTEXITCODE -eq 0 -and $good) "$made, $LASTEXITCODE"
            Remove-Item out -Recurse -Force -ErrorAction SilentlyContinue
        }
        & $furl a self.furl.exe data\in -q; $made = $LASTEXITCODE
        $p = Start-Process C:\furl\self.furl.exe '-s', '-o', 'C:\furl\out' -PassThru
        if (!$p.WaitForExit(120000)) { $p | Stop-Process -Force }
        Check 'an archive unpacks itself' ($made -eq 0 -and $p.ExitCode -eq 0 -and (Look C:\furl\out\in) -ceq $want) "$made, $($p.ExitCode)"
        Remove-Item out -Recurse -Force -ErrorAction SilentlyContinue
    }
    'the app' {
        Stop-App
        $first = Start-App '"C:\furl\data\here-2.furl"'
        Start-Sleep 2; $first.Refresh()
        Check 'it opens an archive' ($first.MainWindowTitle -like '*here-2*') $first.MainWindowTitle
        Check "$(if ($withoutAvx) { 'FurlNoAVX2.dll' } else { 'FurlApp.exe' }) does the work" (Is-RightBuild $first)
        $names = @(Names-In $first)
        Check 'and shows what is in it' ($names -match '^in\b' -or $names -match 'numbers\.txt') ($names -join ' / ')
        Picture 'an archive'
        $second = Start-App '--create "C:\furl\data\in"'
        Start-Sleep 2; $first.Refresh()
        Check 'a second window opens beside the first' ($second.MainWindowHandle -ne 0 -and !$first.HasExited) $second.MainWindowTitle
        Picture 'a new archive'
        Stop-App
        New-Item -ItemType Directory -Force C:\furl\work | Out-Null
        Copy-Item C:\furl\data\in C:\furl\work\in -Recurse
        $p = Start-Process "$app\FurlApp.exe" '--create-here "C:\furl\work\in"' -PassThru
        for ($i = 0; $i -lt 300 -and !(Test-Path C:\furl\work\in.furl); $i++) { Start-Sleep -Milliseconds 100 }
        Start-Sleep 2; Stop-App
        & $furl t C:\furl\work\in.furl -q; Check '"Furl here" makes an archive' ($LASTEXITCODE -eq 0) $LASTEXITCODE
        Rename-Item C:\furl\work\in was
        $p = Start-Process "$app\FurlApp.exe" '--extract-here "C:\furl\work\in.furl"' -PassThru
        for ($i = 0; $i -lt 300 -and (Look C:\furl\work\in) -cne (Look C:\furl\work\was); $i++) { Start-Sleep -Milliseconds 100 }
        Check '"Unfurl here" brings everything back' ((Look C:\furl\work\in) -ceq (Look C:\furl\work\was))
        Stop-App
        $p = Start-Process C:\furl\self.furl.exe -PassThru
        for ($i = 0; $i -lt 200 -and !$p.HasExited -and $p.MainWindowHandle -eq 0; $i++) { Start-Sleep -Milliseconds 100; $p.Refresh() }
        Start-Sleep 1; Picture 'an archive that unpacks itself'
        Check 'an archive that unpacks itself has a window' (!(Uses-Library $p) -and $p.MainWindowHandle -ne 0) $p.MainWindowTitle
        $p | Stop-Process -Force -ErrorAction SilentlyContinue
        $crash = "$env:LOCALAPPDATA\Furl\crash.log"
        Check 'nothing has gone wrong inside' (!(Test-Path $crash)) (Get-Content $crash -Tail 3 -ErrorAction SilentlyContinue)
    }
    'the right-click menu' {
        $create, $extract = @('Furl here', 'Furl into an archive...'), @('Unfurl here', 'Unfurl to...')
        New-Item -ItemType Directory -Force C:\furl\menu\folder | Out-Null
        # on Windows 11 also what we have for the menu that opens first
        $new = [Environment]::OSVersion.Version.Build -ge 22000
        $library = if ($new) { "$app\FurlMenu.dll" }
        'a.txt', 'a.zip', 'a.furl' | ForEach-Object { Set-Content "C:\furl\menu\$_" 'x' }
        foreach ($case in @('a.txt', $create), @('folder', $create), @('a.zip', ($extract + $create)), @('a.furl', ($extract + 'Test archive' + $create))) {
            $lines = @(powershell.exe -NoProfile -STA -ExecutionPolicy Bypass -Command "& C:\furl\menu.ps1 'HKLM:\Software\Classes' 'C:\furl\menu\$($case[0])' '$library'")
            # Our entry and what is set in below it. Windows itself may offer Furl once more, below "Open with".
            $ours, $within = @(), $false
            foreach ($line in $lines) { if ($line -notlike '    *') { $within = $line -cin 'Furl', 'Windows 11' }; if ($within) { $ours += $line } }
            $entry = @('Furl') + ($case[1] | ForEach-Object { "    $_" })
            Check "one entry on $($case[0])$(if ($new) { ', in both menus' })" (($ours -join '|') -ceq (($entry + $(if ($new) { @('Windows 11') + $entry })) -join '|')) ($lines -join '|')
        }
    }
    'an update while the app is open' {
        # as the app does it itself, without the rights of an administrator
        $before = Start-App '"C:\furl\data\here-2.furl"'
        if ($withoutAvx) { Check 'the app runs from FurlNoAVX2.dll meanwhile' (Uses-Library $before) }
        $p = Start-Process C:\furl\Furl-Setup.exe '/SILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS' -PassThru
        if (!$p.WaitForExit(180000)) { $p | Stop-Process -Force }
        Check 'the installer is content' ($p.ExitCode -eq 0) $p.ExitCode
        Check 'the app has closed' $before.HasExited
        $after = $null
        for ($i = 0; $i -lt 200 -and !$after; $i++) { Start-Sleep -Milliseconds 100; $after = Get-Process FurlApp -ErrorAction SilentlyContinue | Where-Object MainWindowHandle -ne 0 | Select-Object -First 1 }
        Check 'and is open again' ($null -ne $after)
        if ($after) { Check 'in the right build' (!(Uses-Library $after)) }
        Stop-App
        $state = (Start-Process "$app\FurlApp.exe" '--state' -PassThru -Wait).ExitCode
        Check 'Explorer still has everything' ($state -eq 14) $state
    }
    'the self-test of the app' {
        Set-Location C:\furl\mock
        $start = [Diagnostics.ProcessStartInfo]::new('C:\furl\mock\FurlApp.exe'); $start.UseShellExecute = $false; $start.RedirectStandardOutput = $true; $start.WorkingDirectory = 'C:\furl\mock'
        $run = { param($words, $seconds) $start.Arguments = $words; $p = [Diagnostics.Process]::Start($start); $text = $p.StandardOutput.ReadToEndAsync(); if (!$p.WaitForExit($seconds * 1000)) { $p.Kill(); return 'does not come to an end' }; $text.Result }
        foreach ($name in (& $run '--selftest --names' 60) -split '\s+' | Where-Object { $_ }) {
            $said = & $run "--selftest --only $name" 240
            if ($said -notmatch ', 0 failed') { $said = & $run "--selftest --only $name" 240 } # a slow PC can make one fail that only waited for too long
            $sum = [regex]::Match($said, '(\d+) passed, (\d+) failed')
            Check "$name, $($sum.Groups[1].Value) checks" ($sum.Success -and [int]$sum.Groups[1].Value -gt 0 -and $sum.Groups[2].Value -eq '0') ((($said -split "`n") -notmatch '^  ok') -join "`n      ")
        }
    }
    'uninstalling' {
        $code = Install "$app\unins000.exe" $quietly
        for ($i = 0; $i -lt 300 -and ((Test-Path $app) -or (Get-Process _unins*, _iu* -ErrorAction SilentlyContinue)); $i++) { Start-Sleep -Milliseconds 100 }
        Check 'the uninstaller is content' ($code -eq 0 -and !$messages) "$code $messages"
        $left = @(Get-Item -ErrorAction SilentlyContinue $app, $entry, "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\Furl.lnk", 'HKLM:\Software\Classes\Furl.Archive', 'HKLM:\Software\Classes\Furl.OtherArchive', 'HKLM:\Software\Furl',
            'HKLM:\Software\Microsoft\Windows\CurrentVersion\App Paths\FurlApp.exe', 'Registry::HKEY_LOCAL_MACHINE\Software\Classes\Directory\shell\Furl' | ForEach-Object { "$_" })
        $path = [Environment]::GetEnvironmentVariable('Path', 'Machine')
        if (($path -split ';') -contains $app) { $left += 'PATH' }
        Check 'nothing stays behind' (!$left) ($left -join ', ')
    }
}
'@

# ----

# all that an archive is but its index, which has the time in it
function Read-Payload([string]$Archive) {
    $bytes = [IO.File]::ReadAllBytes($Archive)
    [Convert]::ToHexString([Security.Cryptography.SHA256]::Create().ComputeHash($bytes, 64, [BitConverter]::ToUInt64($bytes, 16) - 64))
}
New-Item -ItemType Directory $Log | Out-Null
Start-Transcript "$Log\said.txt" | Out-Null
New-Item -ItemType Directory $Work | Out-Null
$clock = [Diagnostics.Stopwatch]::StartNew()
try {
    "Furl $version on $(Split-Path $Iso -Leaf)$(if ($WithoutAvx) { ', without AVX' })"
    # what goes there: programs, and something of every kind, with names that not every program can write
    $box = "$Work\there"
    New-Item -ItemType Directory "$box\data\in\deep\empty", "$box\pictures" | Out-Null
    Copy-Item $setup $box; Copy-Item "$root\installer\menu.ps1" $box
    Set-Content "$box\there.ps1" $other -Encoding utf8BOM
    Set-Content "$box\what.txt" $version, ([bool]$WithoutAvx)
    Set-Content "$box\files.txt" (Get-ChildItem $programs).Name -Encoding utf8BOM
    if ($Before) { Copy-Item $Before "$box\before.exe" }
    if ($App) {
        New-Item -ItemType Directory "$box\mock" | Out-Null; Copy-Item $App "$box\mock\FurlApp.exe"
        if ($appLibrary) { Copy-Item $appLibrary "$box\mock" }
    }
    Copy-Item "$programs\furl.exe", "$programs\7z.dll" "$box\data\in\deep"
    Copy-Item "$root\crates\furl-engine\src" "$box\data\in\source" -Recurse
    Set-Content "$box\data\in\numbers.txt" (1..60000 | ForEach-Object { "$_ is a number, and $($_ * 7919 % 1000) another one" })
    Set-Content -LiteralPath "$box\data\in\K$([char]0xE4)fer und $([char]0x65E5)$([char]0x672C).txt" 'with letters of others'
    New-Item -ItemType File "$box\data\in\nothing.txt" | Out-Null
    $noise = [byte[]]::new(400000); [Random]::new(5).NextBytes($noise); [IO.File]::WriteAllBytes("$box\data\in\noise.bin", $noise)
    foreach ($level in 1, 2, 3, 4) { Run "$programs\furl.exe" a "$box\data\here-$level.furl" "$box\data\in" "-$level" -q }

    New-System "$Work\pc.vhdx"
    if (Get-VM -Name $vmName -ErrorAction SilentlyContinue) { throw "There is a virtual PC called $vmName already." }
    $script:pc = $vm = New-VM -Name $vmName -Generation 2 -MemoryStartupBytes 4GB -VHDPath "$Work\pc.vhdx" -Path $Work
    Set-VM -VM $vm -ProcessorCount 4 -StaticMemory -AutomaticCheckpointsEnabled $false -CheckpointType Disabled -AutomaticStartAction Nothing
    Get-VMNetworkAdapter -VM $vm | Remove-VMNetworkAdapter
    Set-VMVideo -VM $vm -ResolutionType Single -HorizontalResolution 1280 -VerticalResolution 800
    Start-VM -VM $vm
    "    Windows is on its disk after $([int]$clock.Elapsed.TotalSeconds) s"
    Wait-There
    Copy-Item $box C:\furl -ToSession $there -Recurse
    # nobody is there to say yes when a program wants the rights of an administrator
    Invoke-Command -Session $there { Set-ItemProperty HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System ConsentPromptBehaviorAdmin 0; icacls.exe C:\furl /grant '*S-1-1-0:(OI)(CI)F' /T /q | Out-Null }
    Restart-There

    if ($Before) { Do-There 'the earlier version' -AsAdministrator }
    Do-There 'installing' -AsAdministrator
    if ($WithoutAvx) { Set-Avx $false }
    Do-There 'this PC'
    Do-There 'the command line' -Minutes 15
    New-Item -ItemType Directory "$Work\back" | Out-Null
    foreach ($level in 1, 2, 3, 4) {
        Copy-Item "C:\furl\there-$level.furl" "$Work\back" -FromSession $there
        $same = (Read-Payload "$Work\back\there-$level.furl") -eq (Read-Payload "$box\data\here-$level.furl")
        if (!$same) { $script:bad++ }
        Write-Host "  $($same ? 'ok   ' : 'WRONG')   -${level}: both PCs make the same archive, byte for byte"
    }
    Do-There 'the app'
    Do-There 'the right-click menu'
    if ($App) { Do-There 'the self-test of the app' -Minutes 30 }
    if ($WithoutAvx) {
        Set-Avx $true
        # These copies act as if there was no AVX2, because they also ask for something that no CPU has (see tools\no_avx2.py). So the app still runs from the library when the update comes.
        Invoke-Command -Session $there {
            $asks = [Text.Encoding]::GetEncoding(28591).GetString([byte[]](0xF7, 0xC3, 0x28, 1, 0, 0)) # test ebx, BMI1 | AVX2 | BMI2
            foreach ($file in "$env:ProgramFiles\Furl\FurlApp.exe", "$env:ProgramFiles\Furl\furl.exe") {
                $bytes = [IO.File]::ReadAllBytes($file)
                $bytes[[Text.Encoding]::GetEncoding(28591).GetString($bytes).IndexOf($asks, [StringComparison]::Ordinal) + 4] = 0x40
                [IO.File]::WriteAllBytes($file, $bytes)
            }
        }
    }
    Do-There 'an update while the app is open'
    Do-There 'uninstalling' -AsAdministrator
} catch {
    $script:bad++
    "WRONG: $_"
    $_.ScriptStackTrace
} finally {
    if ($there) { try { Copy-Item 'C:\furl\pictures\*' $Log -FromSession $there -ErrorAction SilentlyContinue } catch { }; Remove-PSSession $there }
    Remove-Pc
    foreach ($file in @($attached)) { Detach $file }
    Remove-Item $Work -Recurse -Force -ErrorAction SilentlyContinue
    "$(if ($script:bad) { "$($script:bad) WRONG" } else { 'Good' }), after $([Math]::Round($clock.Elapsed.TotalMinutes, 1)) minutes. What it said and the pictures: $Log"
    Stop-Transcript | Out-Null
}
exit [int][bool]$script:bad

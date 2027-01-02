# Furl on another Windows, for real. Starts a virtual PC with a Windows from Microsoft (see virtual-pc.ps1), installs Furl there over an earlier one, and Furl Backup, works with them as people do, updates them while
# they run, and removes them. Nothing else shows what an old Windows does not know: up to 1.6.1 no Furl started on Windows 10 1809, and nobody had noticed. Nobody has to sit in front of it.
# Needs an elevated PowerShell 7, Hyper-V, what build.ps1 has made, 4 GB of memory and ten minutes. The first time with an ISO takes five more and keeps 8 to 17 GB on the disk.
#
#   .\tools\windows-test.ps1 -Iso FILE [-WithoutAvx] [-Before FILE] [-App target\quick\FurlApp.exe] [-Index 1] [-Base FOLDER] [-Work FOLDER] [-Log FOLDER]
#
# -Iso: an English one for x64. Microsoft offers trial versions in its Evaluation Center. The oldest Windows that Furl is for is 10 1809, and that is LTSC 2019. Its trial period may be over: then it goes off an
#       hour after it has started, which is long enough.
# -WithoutAvx: turns AVX off in that Windows, so FurlNoAVX2.dll has to do all the work, and any AVX instruction in it crashes. AVX stays on while the installer runs: Inno Setup only asks the CPU whether it has
#       AVX, not whether Windows uses it, so its installers crash there. On CPUs that really have no AVX, they work.
# -Before: the installer of an earlier version, usually the last release. The new one comes over it.
# -App: the app with its fake engine, as tools/app-test.py builds it. Its self-test runs there as well. For -WithoutAvx, `app-test.py --no-avx2` also makes its FurlNoAVX2.dll, in ..\no-avx2\quick beside it.
# -Base: where the disks with a finished Windows are kept. Whoever wants one made anew deletes it.
#
# Nothing is attached to this PC, and the virtual one has no network. In the end it is gone, with its disk, whatever has happened; what it said and the pictures stay in a new folder in -Log. Nothing is ever
# removed that was there before.
param(
    [Parameter(Mandatory)][string]$Iso, [switch]$WithoutAvx, [string]$Before, [string]$App, [int]$Index = 1, [string]$Base, [string]$Work = (Join-Path ([IO.Path]::GetTempPath()) "furl-windows-test-$PID"), [string]$Log
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = Split-Path $PSScriptRoot
. "$PSScriptRoot\virtual-pc.ps1"
Assert-HyperV
if ((Get-Content (Join-Path $root 'Cargo.toml') -Raw) -notmatch '(?m)^version = "(\d+\.\d+\.\d+)"') { throw 'No version in Cargo.toml.' }
$version = $matches[1]
$setup, $programs = "$root\dist\Furl-Setup.exe", "$root\dist\Furl-$version"
if (!(Test-Path $setup) -or !(Test-Path "$programs\furl.exe")) { throw "There is no Furl $version in dist\. Run build.ps1 first." }
if ((Get-Item $setup).VersionInfo.ProductVersion.Trim() -ne $version) { throw "dist\Furl-Setup.exe is not that of $version." }
$Iso = (Resolve-Path $Iso).Path
if ($App -and $WithoutAvx) { $appLibrary = Join-Path (Split-Path (Split-Path (Resolve-Path $App))) 'no-avx2\quick\FurlNoAVX2.dll' }
foreach ($file in $Before, $App, $appLibrary) { if ($file -and !(Test-Path $file)) { throw "There is no $file." } }
if (Test-Path $Work) { throw "There is a folder $Work already." }
if (!$Base) { $Base = Join-Path $root 'target\windows-test\disks' }
if (!$Log) { $Log = Join-Path $root 'target\windows-test' }
$Log = Join-Path $Log "$(Get-Date -Format 'yyyy-MM-dd HH-mm-ss') $PID"
if (Test-Path -LiteralPath $Log) { throw "There is a folder $Log already." }
function Run([string]$Program) {
    $said = & $Program @args 2>&1 | ForEach-Object { "$_" }
    if ($LASTEXITCODE) { throw "$Program $args failed ($LASTEXITCODE): $($said -join ' ')" }
}

# ---- the virtual PC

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
$programsMenu = "$env:ProgramData\Microsoft\Windows\Start Menu\Programs"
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
# What there is of Furl Backup, which only those get who tick its box.
function Parts-OfBackup {
    @(Get-Item "$app\FurlBackup.exe", "$programsMenu\Furl Backup.lnk", "$env:PUBLIC\Desktop\Furl Backup.lnk" -ErrorAction SilentlyContinue | ForEach-Object FullName) + @(Get-Service 'FurlBackup*' | ForEach-Object { "service $($_.Name)" })
}
function Backup-Runs { (Get-Service FurlBackup -ErrorAction SilentlyContinue).Status -eq 'Running' }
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
        $missing = Get-Content C:\furl\files.txt -Encoding UTF8 | Where-Object { $_ -notmatch '^(Read me\.txt|Furl\.msix|FurlMenu\.dll|FurlBackup\.exe)$' -and !(Test-Path "$app\$_") }
        Check 'everything is there' (!$missing) ($missing -join ', ')
        $unasked = Parts-OfBackup
        Check 'but not Furl Backup, as nobody has asked for it' (!$unasked) ($unasked -join ', ')
        Check 'Windows lists it' ((Get-ItemProperty $entry).DisplayVersion -eq $program) (Get-ItemProperty $entry).DisplayVersion
        Check 'the start menu has it' (Test-Path "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\Furl.lnk")
        $path = [Environment]::GetEnvironmentVariable('Path', 'Machine')
        Check 'and PATH' (($path -split ';') -contains $app) $path
        $state = (Start-Process "$app\FurlApp.exe" '--state' -PassThru -Wait).ExitCode
        Check 'Explorer has the menu, its own files and other archives' ($state -eq 14) $state
    }
    'the boxes of the installer' { # as somebody sees them who has Furl already, but not Furl Backup. Nothing is installed.
        Add-Type -ReferencedAssemblies Accessibility @"
using System; using System.Collections.Generic; using System.Runtime.InteropServices; using System.Text; using Accessibility;
public static class Boxes {
    delegate bool Each(IntPtr window, IntPtr more);
    [DllImport("user32")] static extern bool EnumWindows(Each each, IntPtr more);
    [DllImport("user32")] static extern bool EnumChildWindows(IntPtr window, Each each, IntPtr more);
    [DllImport("user32")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32")] static extern IntPtr SendMessageW(IntPtr window, uint what, IntPtr a, IntPtr b);
    [DllImport("user32")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32")] static extern void mouse_event(uint what, uint x, uint y, uint data, IntPtr more);
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr window, StringBuilder name, int size);
    [DllImport("oleacc")] static extern int AccessibleObjectFromWindow(IntPtr window, uint part, ref Guid kind, [MarshalAs(UnmanagedType.Interface)] out IAccessible found);
    static string Class(IntPtr window) { var name = new StringBuilder(200); GetClassNameW(window, name, 200); return name.ToString(); }
    static IntPtr list;
    static IAccessible all;
    // The list with the boxes, as soon as it can be seen.
    public static bool Find() {
        list = IntPtr.Zero;
        EnumWindows((top, _) => { if (IsWindowVisible(top) && Class(top) == "TWizardForm") EnumChildWindows(top, (w, __) => { if (IsWindowVisible(w) && Class(w) == "TNewCheckListBox") list = w; return true; }, IntPtr.Zero); return true; }, IntPtr.Zero);
        var kind = new Guid("618736e0-3c3d-11cf-810c-00aa00389b71"); // IAccessible
        return list != IntPtr.Zero && AccessibleObjectFromWindow(list, 0xFFFFFFFC, ref kind, out all) == 0 && all.accChildCount > 0;
    }
    // what a screen reader says about each line: its words, and whether it has a tick
    public static string[] Look() {
        var said = new List<string>();
        for (int i = 1; i <= all.accChildCount; i++) {
            int state = (int)all.get_accState(i); // ticked, or ticked without something that belongs to it
            said.Add(((state & 0x10) != 0 ? "[x] " : (state & 0x20) != 0 ? "[-] " : "[ ] ") + all.get_accName(i));
        }
        return said.ToArray();
    }
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern IntPtr SendMessageW(IntPtr window, uint what, IntPtr size, StringBuilder text);
    static string Text(IntPtr window) { var text = new StringBuilder(5000); SendMessageW(window, 0xD, (IntPtr)5000, text); return text.ToString(); }
    // Goes on to the page that says what is going to be installed, and returns that.
    public static string Next() {
        IntPtr next = IntPtr.Zero; string found = "";
        Each each = (w, _) => { if (IsWindowVisible(w) && Class(w) == "TNewButton" && Text(w).Contains("Next")) next = w; if (IsWindowVisible(w) && Class(w) == "TNewMemo") found = Text(w); return true; };
        Each tops = (top, _) => { if (IsWindowVisible(top) && Class(top) == "TWizardForm") EnumChildWindows(top, each, IntPtr.Zero); return true; };
        EnumWindows(tops, IntPtr.Zero); found = "";
        if (next != IntPtr.Zero) SendMessageW(next, 0xF5, IntPtr.Zero, IntPtr.Zero); // BM_CLICK
        System.Threading.Thread.Sleep(1000); EnumWindows(tops, IntPtr.Zero);
        return found;
    }
    public static void Click(string words) {
        for (int i = 1; i <= all.accChildCount; i++) if ((all.get_accName(i) ?? "").StartsWith(words)) {
            SendMessageW(list, 0x197, (IntPtr)(i - 2), IntPtr.Zero); // LB_SETTOPINDEX, in case it is further down
            int left, top, wide, high; all.accLocation(out left, out top, out wide, out high, i);
            SetCursorPos(left + 60, top + high / 2); mouse_event(2, 0, 0, 0, IntPtr.Zero); mouse_event(4, 0, 0, 0, IntPtr.Zero);
            return;
        }
        throw new Exception("There is no box " + words);
    }
}
"@
        $p = Start-Process C:\furl\Furl-Setup.exe -PassThru
        for ($i = 0; $i -lt 300 -and !([Boxes]::Find()); $i++) { Start-Sleep -Milliseconds 100 }
        $backup, $icon = 'Install Furl Backup', 'Create a desktop shortcut for Furl Backup'
        $ticked = { param($words) [bool]([Boxes]::Look() | Where-Object { $_.StartsWith("[x] $words") }) }
        $first = [Boxes]::Look()
        Check 'both boxes of Furl Backup are there, without a tick' (@($first | Where-Object { $_.StartsWith("[ ] $backup") -or $_.StartsWith("[ ] $icon") }).Count -eq 2) ($first -join ' / ')
        Check 'the others show what this PC has' ((& $ticked 'Add Furl to the right-click menu') -and (& $ticked 'Open .furl files') -and (& $ticked 'Offer Furl for') -and (& $ticked 'Add the furl command') -and !(& $ticked "Create a desktop shortcut")) ($first -join ' / ')
        Picture 'the boxes of the installer'
        [Boxes]::Click($backup); Start-Sleep -Milliseconds 500
        Check 'a click on Furl Backup ticks its shortcut as well' ((& $ticked $backup) -and (& $ticked $icon)) ([Boxes]::Look() -join ' / ')
        Picture 'the boxes after a click'
        [Boxes]::Click($icon); Start-Sleep -Milliseconds 500
        $now = [Boxes]::Look(); $page = [Boxes]::Next() -replace '\s+', ' '
        Check 'and it can do without the shortcut' (!(& { $now | Where-Object { $_.StartsWith("[ ] $backup") } }) -and $page -like "*$backup*" -and $page -notlike "*$icon*") "$($now -join ' / '). Then it says: $page"
        Get-Process Furl-Setup* -ErrorAction SilentlyContinue | Stop-Process -Force # nothing has begun yet
        Start-Sleep 1
        $parts = Parts-OfBackup
        Check 'nothing was installed' (!$parts) ($parts -join ', ')
    }
    'installing Furl Backup' {
        $code = Install 'C:\furl\Furl-Setup.exe' "$quietly /TASKS=`"menu,open,others,path,*backup`""
        Check 'the installer is content' ($code -eq 0 -and !$messages) "$code $messages"
        $parts = Parts-OfBackup
        Check 'its program, both shortcuts and both services are there' ($parts.Count -eq 5) ($parts -join ', ')
        Check 'and it runs' (Backup-Runs)
    }
    'Furl Backup' { # needs the rights of an administrator to look into a service
        for ($i = 0; $i -lt 300 -and !(Backup-Runs); $i++) { Start-Sleep 1 } # after a start, Windows leaves it for two minutes
        Check 'its service runs' (Backup-Runs)
        $service = Get-Process -Id (Get-CimInstance Win32_Service -Filter "Name='FurlBackup'").ProcessId
        Check "$(if ($withoutAvx) { 'FurlNoAVX2.dll' } else { 'FurlBackup.exe' }) does the work" ($service.Modules.ModuleName -contains 'kernel32.dll' -and (Is-RightBuild $service)) ($service.Modules.ModuleName -join ', ')
    }
    'the window of Furl Backup' {
        $p = Start-Process "$app\FurlBackup.exe" -PassThru
        for ($i = 0; $i -lt 300 -and !$p.HasExited -and $p.MainWindowHandle -eq 0; $i++) { Start-Sleep -Milliseconds 100; $p.Refresh() }
        Start-Sleep 3; $p.Refresh()
        Check 'it opens' (!$p.HasExited -and $p.MainWindowHandle -ne 0) $p.ExitCode
        Check 'in the right build' (Is-RightBuild $p)
        $names = @(Names-In $p)
        "    it shows: $($names -join ' / ')"
        Check 'and says something' ($names.Count -gt 2)
        Picture 'Furl Backup'
        $p | Stop-Process -Force -ErrorAction SilentlyContinue
        $crash = "$env:LOCALAPPDATA\Furl\crash.log"
        Check 'nothing has gone wrong inside' (!(Test-Path $crash)) (Get-Content $crash -Tail 3 -ErrorAction SilentlyContinue)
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
        $asked = { Get-Process dllhost -ErrorAction SilentlyContinue | Where-Object { try { $_.Modules.ModuleName -contains 'FurlMenu.dll' } catch { } } } # it stays for five seconds
        'a.txt', 'a.zip', 'a.furl' | ForEach-Object { Set-Content "C:\furl\menu\$_" 'x' }
        foreach ($case in @('a.txt', $create), @('folder', $create), @('a.zip', ($extract + $create)), @('a.furl', ($extract + 'Test archive' + $create))) {
            foreach ($more in "'$library'", '-OtherProgram') {
                & $asked | Stop-Process -Force
                $lines = @(powershell.exe -NoProfile -STA -ExecutionPolicy Bypass -Command "& C:\furl\menu.ps1 'HKLM:\Software\Classes' 'C:\furl\menu\$($case[0])' $more")
                # Our entry and what is set in below it. Windows itself may offer Furl once more, below "Open with".
                $ours, $within = @(), $false
                foreach ($line in $lines) { if ($line -notlike '    *') { $within = $line -cin 'Furl', 'Windows 11' }; if ($within) { $ours += $line } }
                $entry = @('Furl') + ($case[1] | ForEach-Object { "    $_" })
                if ($more -ne '-OtherProgram') { Check "one entry on $($case[0])$(if ($new) { ', in both menus' })" (($ours -join '|') -ceq (($entry + $(if ($new) { @('Windows 11') + $entry })) -join '|')) ($lines -join '|') }
                else {
                    Check "one entry on $($case[0]) in other programs" (($ours -join '|') -ceq ($entry -join '|')) ($lines -join '|')
                    if ($new) { Check '    where Windows has asked our library as well' ([bool](& $asked)) }
                }
            }
        }
    }
    'the menus of the real Explorer' { . C:\furl\explorer-menus.ps1 }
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
        $parts = Parts-OfBackup
        Check 'and Furl Backup is there and runs again' ($parts.Count -eq 5 -and (Backup-Runs)) ($parts -join ', ')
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
        $left += @(Parts-OfBackup)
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
    Copy-Item $setup $box; Copy-Item "$root\installer\menu.ps1", "$PSScriptRoot\explorer-menus.ps1" $box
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

    New-Disk "$Work\pc.vhdx" (Get-Base $Iso $Index $Base $Log)
    New-Pc "furl-windows-test-$PID" "$Work\pc.vhdx" $Work
    Start-VM -VM $script:pc
    Wait-There
    Copy-Item $box C:\furl -ToSession $there -Recurse
    # nobody is there to say yes when a program wants the rights of an administrator
    Invoke-Command -Session $there { Set-ItemProperty HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System ConsentPromptBehaviorAdmin 0; icacls.exe C:\furl /grant '*S-1-1-0:(OI)(CI)F' /T /q | Out-Null }
    Restart-There

    if ($Before) { Do-There 'the earlier version' -AsAdministrator }
    Do-There 'installing' -AsAdministrator
    Do-There 'the boxes of the installer' -AsAdministrator
    Do-There 'installing Furl Backup' -AsAdministrator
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
    Do-There 'Furl Backup' -AsAdministrator
    Do-There 'the window of Furl Backup'
    Do-There 'the right-click menu'
    Do-There 'the menus of the real Explorer' -Minutes 10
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
    if ($there) { try { Copy-Item 'C:\furl\pictures\*' $Log -FromSession $there -ErrorAction SilentlyContinue } catch { } }
    Remove-Pc
    Remove-Item $Work -Recurse -Force -ErrorAction SilentlyContinue
    "$(if ($script:bad) { "$($script:bad) WRONG" } else { 'Good' }), after $([Math]::Round($clock.Elapsed.TotalMinutes, 1)) minutes. What it said and the pictures: $Log"
    Stop-Transcript | Out-Null
}
exit [int][bool]$script:bad

# A whole PC comes back on a smaller drive, for real: a virtual PC makes an image of its own disk while it is in use, restores it to a second, smaller drive, and goes off. Then another virtual PC starts from that drive. It looks at all files and at the file system, somebody works
# there, the power fails, and it starts once more.
# Needs an elevated PowerShell 7, Hyper-V, furl.exe, 4 GB of memory, 60 GB on a disk and 25 minutes. The first time with an ISO takes five more and keeps 8 to 17 GB. Nobody has to sit in front of it.
#
#   .\tools\restore-test.ps1 -Iso FILE [-Bios] [-Size 24GB] [-Furl target\quick\furl.exe] [-Index 1] [-Base FOLDER] [-Work FOLDER] [-Log FOLDER]
#
# -Iso: see windows-test.ps1. -Bios: a PC of the older kind, with a BIOS and the older table of partitions. -Size: of the smaller drive. The disk of the PC has 64 GB.
# -Base: where the disks with a finished Windows are kept.
#
# Nothing is attached to this PC, and no real drive is ever touched: the drives that are erased in there are files that this script has made. In the end they are gone, whatever has happened. What was said stays in a new folder in -Log, with a picture of the recovery system, which nobody can ask anything.
param([Parameter(Mandatory)][string]$Iso, [switch]$Bios, [long]$Size = 24GB, [string]$Furl, [int]$Index = 1, [string]$Base, [string]$Work = (Join-Path ([IO.Path]::GetTempPath()) "furl-restore-test-$PID"), [string]$Log)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = Split-Path $PSScriptRoot
. "$PSScriptRoot\virtual-pc.ps1"
$script:olderPc = [bool]$Bios
Assert-HyperV
if (!$Furl) { $Furl = Join-Path $root 'target\quick\furl.exe' }
$Furl, $Iso = (Resolve-Path $Furl).Path, (Resolve-Path $Iso).Path
if (Test-Path $Work) { throw "There is a folder $Work already." }
if (!$Base) { $Base = Join-Path $root 'target\windows-test\disks' }
if (!$Log) { $Log = Join-Path $root 'target\restore-test' }
$Log = Join-Path $Log "$(Get-Date -Format 'yyyy-MM-dd HH-mm-ss') $PID"

# ---- what happens in there, in the PowerShell that every Windows has

$other = @'
param([string]$Part)
$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'
$furl, $archive, $test = 'E:\furl.exe', 'E:\pc.furl', 'C:\furl-test'
Add-Type @"
using System; using System.Collections.Generic; using System.IO; using System.Linq; using System.Runtime.InteropServices; using System.Security.Cryptography; using System.Text; using System.Threading; using System.Threading.Tasks;
public static class Files {
    delegate bool Found(IntPtr window, IntPtr nothing);
    [DllImport("user32.dll")] static extern bool EnumWindows(Found found, IntPtr nothing);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr window, StringBuilder text, int size);
    static List<string> Titles() {
        var all = new List<string>(); var text = new StringBuilder(300);
        EnumWindows((w, x) => { if (IsWindowVisible(w) && GetWindowText(w, text, 300) > 0) all.Add(text.ToString()); return true; }, IntPtr.Zero);
        return all;
    }
    // Writes down the titles of all windows that open, until there is a file.
    public static void Watch(string to, string until) {
        var known = new HashSet<string>(Titles()); File.WriteAllText(to, "");
        while (!File.Exists(until)) { foreach (var t in Titles()) if (known.Add(t)) File.AppendAllText(to, t + "\r\n"); Thread.Sleep(100); }
    }
    // Everything that can be read, without following links: name, date, size, checksum.
    public static void List(string[] roots, string to) {
        var names = new List<string>(); var open = new Stack<string>(roots);
        while (open.Count != 0) {
            try {
                foreach (var x in new DirectoryInfo(open.Pop()).EnumerateFileSystemInfos()) {
                    if ((x.Attributes & FileAttributes.ReparsePoint) != 0 && x is DirectoryInfo) continue;
                    if (x is DirectoryInfo) open.Push(x.FullName); else names.Add(x.FullName);
                }
            } catch (UnauthorizedAccessException) { } catch (IOException) { }
        }
        var lines = new string[names.Count];
        Parallel.For(0, names.Count, new ParallelOptions { MaxDegreeOfParallelism = 8 }, i => {
            try {
                var f = new FileInfo(names[i]);
                using (var s = new FileStream(names[i], FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete, 1 << 20, FileOptions.SequentialScan))
                using (var h = SHA256.Create())
                    lines[i] = names[i] + "|" + f.LastWriteTimeUtc.Ticks + "|" + f.Length + "|" + BitConverter.ToString(h.ComputeHash(s), 0, 16);
            } catch (Exception) { }
        });
        File.WriteAllLines(to, lines.Where(x => x != null).OrderBy(x => x, StringComparer.Ordinal));
    }
    // Somebody who makes, changes, moves and deletes files until the PC goes off. Every line in them says to which one it belongs.
    public static void Work(string folder, int seed) {
        var r = new Random(seed); var all = new List<string>(); Directory.CreateDirectory(folder);
        for (int n = 0; ; n++) {
            try {
                string path = Path.Combine(folder, seed + " " + n + ".txt");
                if (all.Count < 400 || r.Next(3) == 0) { File.WriteAllLines(path, Enumerable.Range(0, r.Next(r.Next(2) == 0 ? 20 : 3000)).Select(i => path + ":" + i)); all.Add(path); }
                int k = r.Next(all.Count);
                switch (r.Next(4)) {
                    case 0: File.Delete(all[k]); all.RemoveAt(k); break;
                    case 1: File.Move(all[k], path + ".moved"); all[k] = path + ".moved"; break;
                    default: File.AppendAllText(all[k], path + "\r\n"); break;
                }
            } catch (IOException) { }
        }
    }
}
"@
function Check([string]$What, [bool]$Good, $Seen) { "  $(if ($Good) { 'ok   ' } else { 'WRONG' })   $What$(if (!$Good -and $null -ne $Seen) { ": $Seen" })" }
# What a program says, complaints as well: with 'Stop' the old PowerShell takes the first one for a mistake of the script.
# Checking, writing and comparing, told apart by the first and the last moment at which it has written much.
function Show-Parts($Lines) {
    $all = @($Lines | ForEach-Object { $t, $r, $w = "$_".Split(' ') | ForEach-Object { [double]$_ }; [pscustomobject]@{ T = $t / 1e7; R = $r; W = $w } })
    if ($all.Count -lt 3) { '    nobody has seen where the time goes'; return }
    $first = ($all | Where-Object { $_.W -gt 50MB } | Select-Object -First 1), $all[-1] | Where-Object { $_ } | Select-Object -First 1
    $last = $all | Where-Object { $_.W -ge $all[-1].W - 50MB } | Select-Object -First 1
    $from = $all[0]
    foreach ($part in ('checking', $first), ('writing', $last), ('comparing', $all[-1])) {
        $to = $part[1]; $s = [math]::Max($to.T - $from.T, 1)
        "    $($part[0]): $([int]($to.T - $from.T)) s, read $([math]::Round(($to.R - $from.R) / 1GB, 1)) GB, written $([math]::Round(($to.W - $from.W) / 1GB, 1)) GB, $([int](($to.R - $from.R + $to.W - $from.W) / 1MB / $s)) MB/s"
        $from = $to
    }
}
function Ask([string]$Program) { $ErrorActionPreference = 'Continue'; (& $Program @args 2>&1 | ForEach-Object { "$_" }) -join "`n" }
function Order([string]$Text) { $Text | Out-File "$env:TEMP\orders.txt" -Encoding ascii; $said = Ask diskpart.exe /s "$env:TEMP\orders.txt"; if ($LASTEXITCODE) { throw "diskpart: $said" } }
# What is there of everything that nobody has changed since
function Compare-Lists([string]$Was, [string]$Is) {
    $now = @{}; foreach ($line in [IO.File]::ReadAllLines($Is)) { $p = $line.Split('|'); $now[$p[0]] = $line }
    $same = $changed = 0; $gone = $odd = @()
    foreach ($line in [IO.File]::ReadAllLines($Was)) {
        $p = $line.Split('|'); $there = $now[$p[0]]
        if ($there -eq $line) { $same++ }
        elseif (!$there) { if ($p[0] -match '^C:\\(furl-test|Program Files|Windows\\(System32|SysWOW64|WinSxS|Fonts|Boot)\\.*\.(dll|exe|sys|ttf|mui)$)') { $gone += $p[0] } else { $changed++ } }
        elseif ($there.Split('|')[1] -eq $p[1]) { $odd += $p[0] } # the same date, and something else in it
        else { $changed++ }
    }
    Check "$same files are what they were, $changed have been changed or deleted since" ($same -gt 5000)
    # Windows deletes some files itself when it starts, such as what it has made of the texts of an app for somebody, and writes into some of its databases without giving them a new date. Whether it was that, Test-Untouched finds out.
    Check "$($gone.Count) files of programs are gone" ($gone.Count -le 60) "$($gone | Select-Object -First 5)"
    Check "$($odd.Count) files have the same date and other contents" ($odd.Count -le 30) "$($odd | Select-Object -First 5)"
    $gone + $odd | ForEach-Object { "  look at $_" }
}
function Check-Volume { $said = "$(Repair-Volume -DriveLetter C -Scan)"; Check 'Windows finds no errors in the file system' ($said -eq 'NoErrorsFound') $said }
# Asks for the recovery system at the next start, and with -TakeBack not after all. If that does not work, Windows has written down why.
function Order-Recovery([string]$What, [switch]$TakeBack) {
    $said = Ask reagentc.exe /boottore
    $good = $LASTEXITCODE -eq 0
    Check $What $good $said
    if (!$good) {
        Ask reagentc.exe /info; Ask bcdedit.exe /enum all
        Get-Content C:\Windows\Logs\ReAgent\ReAgent.log -Tail 60 -ErrorAction SilentlyContinue
    }
    if ($TakeBack) {
        [void](Ask bcdedit.exe /deletevalue '{bootmgr}' bootsequence)
        $said = Ask bcdedit.exe /enum '{bootmgr}'
        Check 'the next start is an ordinary one' ($said -notmatch 'bootsequence') $said
    }
}
function Start-Work { 1..3 | ForEach-Object { Start-Process powershell.exe "-NoProfile -ExecutionPolicy Bypass -File E:\there.ps1 `"work $_`"" -WindowStyle Hidden } }

trap { "  WRONG   it has ended early: $_ $($_.InvocationInfo.PositionMessage)"; exit 1 }
switch -Regex ($Part) {
    '^work (\d)' { [Files]::Work("C:\furl-work $($Matches[1])", [int]$Matches[1]) }
    '^watch' { [Files]::Watch('E:\windows.txt', 'E:\enough') }
    'a PC that people use' {
        $v = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
        $d = Get-Disk -Number 0
        "  $($v.ProductName) $($v.CurrentBuild).$($v.UBR), $($d.PartitionStyle), $([math]::Round($d.Size / 1GB)) GB"
        # as the setup of Windows leaves it: the recovery system has a partition of its own, behind C:
        [void](Ask reagentc.exe /disable)
        $c = Get-Partition -DriveLetter C
        Resize-Partition -DriveLetter C -Size ($c.Size - 1GB)
        $r = New-Partition -DiskNumber 0 -UseMaximumSize -DriveLetter R
        $r | Format-Volume -FileSystem NTFS -NewFileSystemLabel Recovery -Confirm:$false | Out-Null
        New-Item -ItemType Directory R:\Recovery\WindowsRE | Out-Null
        Copy-Item C:\Windows\System32\Recovery\Winre.wim R:\Recovery\WindowsRE -Force
        [void](Ask reagentc.exe /setreimage /path R:\Recovery\WindowsRE); [void](Ask reagentc.exe /enable)
        Order "select disk 0`nselect partition $($r.PartitionNumber)`nremove letter=R`nset id=$(if ($d.PartitionStyle -eq 'GPT') { 'de94bba4-06d1-4d40-a16a-bfd50179d6ac' } else { '27' }) override"
        $said = Ask reagentc.exe /info
        Check 'the recovery system lies in a partition behind C:' ($said -match "Enabled" -and $said -match "partition$($r.PartitionNumber)\\") $said
        Order-Recovery 'Windows would start it, before Furl has done anything' -TakeBack
        # files of all kinds
        New-Item -ItemType Directory $test, "$test\packed", "$test\many" | Out-Null
        $lines = 1..40000 | ForEach-Object { "a line that is the same in many files, number $_" }
        [IO.File]::WriteAllLines("$test\packed\lines.txt", [string[]]$lines); [void](Ask compact.exe /c "$test\packed\lines.txt")
        [IO.File]::WriteAllLines("$test\holes.txt", [string[]]$lines); [void](Ask fsutil.exe sparse setflag "$test\holes.txt"); [void](Ask fsutil.exe sparse setrange "$test\holes.txt" 131072 1048576)
        1..3000 | ForEach-Object { [IO.File]::WriteAllText("$test\many\$_.txt", "file number $_" * ($_ % 300)) }
        1..40 | ForEach-Object { Set-Content "$test\holes.txt" -Stream "stream $_" "content $_"; [void](Ask fsutil.exe hardlink create "$test\another name $_.txt" "$test\many\7.txt") }
        [void](Ask cmd.exe /c mklink /j "$test\junction" "$test\many"); [void](Ask cmd.exe /c mklink "$test\link.txt" "$test\holes.txt")
        # restore points, which cannot come along
        Enable-ComputerRestore -Drive 'C:\'; [void](Ask vssadmin.exe resize shadowstorage /For=C: /On=C: /MaxSize=4GB)
        foreach ($n in 1, 2) { $made = ([wmiclass]'Win32_ShadowCopy').Create('C:\', 'ClientAccessible').ReturnValue; Copy-Item C:\Windows\System32\drivers "C:\furl-more $n" -Recurse -ErrorAction SilentlyContinue }
        Check 'there are restore points' ($made -eq 0 -and @(Get-CimInstance Win32_ShadowCopy).Count -ge 2)
        # what is on the drive that will go
        $f = Get-Disk -Number 2
        if ($f.PartitionStyle -eq 'RAW') { Initialize-Disk -Number 2 -PartitionStyle MBR }
        New-Partition -DiskNumber 2 -UseMaximumSize -DriveLetter F | Format-Volume -FileSystem NTFS -NewFileSystemLabel 'Old things' -Confirm:$false | Out-Null
        [IO.File]::WriteAllText('F:\letter.txt', 'an old letter')
    }
    'an image while it is in use' {
        [Files]::List(@('C:\Windows', 'C:\Program Files', 'C:\Program Files (x86)', 'C:\ProgramData', $test), 'E:\before.txt')
        "  $([IO.File]::ReadAllLines('E:\before.txt').Count) files listed"
        Start-Work; Start-Sleep 15
        # Windows has what is new in the registry only in memory for up to a minute
        foreach ($k in 'HKLM:\SOFTWARE\FurlTest', 'HKCU:\Software\FurlTest') { New-Item $k -Force | Out-Null; Set-ItemProperty $k Last 'right before the image' }
        $said = Ask $furl m $archive C: --disk
        Check 'an image of the whole disk' ($LASTEXITCODE -eq 0) $said
        "  $([math]::Round((Get-Item $archive).Length / 1GB, 1)) GB"
    }
    'drives that nobody may erase' {
        $said = Ask $furl restore $archive --experimental
        $all = $said -split "`n"
        Check 'the drive with Windows is named as such' ([bool]($all -match 'PhysicalDrive0 .*C:.*Windows is running from this drive')) $said
        Check 'and the one with the image' ([bool]($all -match 'PhysicalDrive1 .*E:.*The image is on this drive')) $said
        Check 'and what people know on the third one' ([bool]($all -match 'PhysicalDrive2 .*F: \(Old things\)$')) $said
        Check 'partitions without a drive letter are named as well' ([bool]($all -match 'PhysicalDrive0 .*"Recovery" without a drive letter')) $said
        foreach ($n in 0, 1) {
            $said = Ask $furl restore $archive "\\.\PhysicalDrive$n" --experimental -y
            Check "nothing is restored to drive $n" ($LASTEXITCODE -eq 1 -and $said -match "Furl can't restore to this drive") $said
        }
        $said = Ask $furl restore $archive '\\.\PhysicalDrive2' --experimental
        Check 'nobody who cannot be asked loses anything' ($LASTEXITCODE -ne 0 -and $said -match 'Everything on this drive will be deleted' -and $said -match 'Old things' -and $said -match 'add -y') $said
        # the same without administrator rights, as Windows starts programs for everybody
        $orders = "/c E:\furl.exe restore $archive \\.\PhysicalDrive2 --experimental -y > E:\limited.txt 2>&1 & echo done > E:\limited.done"
        Register-ScheduledTask limited -Action (New-ScheduledTaskAction -Execute cmd.exe -Argument $orders) -Principal (New-ScheduledTaskPrincipal -UserId "$env:COMPUTERNAME\$env:USERNAME" -LogonType Interactive -RunLevel Limited) | Out-Null
        Start-ScheduledTask limited
        for ($i = 0; $i -lt 180 -and !(Test-Path E:\limited.done); $i++) { Start-Sleep 1 }
        "  an answer after $i s"
        $said = "$(Get-Content E:\limited.txt -ErrorAction SilentlyContinue) $(if (!(Test-Path E:\limited.done)) { Get-ScheduledTask limited | Get-ScheduledTaskInfo | Out-String })"
        Check 'nobody is asked who has no administrator rights' ($said -match 'Run Furl as administrator' -and $said -notmatch 'will be deleted') $said
        $open = [IO.File]::OpenRead('F:\letter.txt')
        $said = Ask $furl restore $archive '\\.\PhysicalDrive2' --experimental -y
        Check 'a drive that somebody uses' ($LASTEXITCODE -eq 1 -and $said -match 'Another program is using F:') $said
        $open.Close()
        Check 'all that is on it is still there' ([IO.File]::ReadAllText('F:\letter.txt') -eq 'an old letter')
    }
    'where the image really lies' {
        # Whatever way leads to the image, nobody erases the drive that it is on. Either Furl knows that, or it says that it can't tell.
        function Check-Refused([string]$What, [string]$Image, [int]$Drive, [string]$Why) {
            $said = Ask $furl restore $Image "\\.\PhysicalDrive$Drive" --experimental -y
            Check $What ($LASTEXITCODE -eq 1 -and $said -match $Why -and $said -notmatch 'will be deleted') $said
        }
        $known, $unsure = 'The image is on this drive', "can't tell whether the image is on this drive"
        $sum = (Get-FileHash $archive).Hash
        Copy-Item $archive F:\pc.furl
        Check-Refused 'the image is on the drive' F:\pc.furl 2 $known
        # a folder in which the volume is mounted, a link, and a letter for a folder
        New-Item -ItemType Directory C:\mounted | Out-Null
        $f = Get-Partition -DriveLetter F
        $f | Add-PartitionAccessPath -AccessPath C:\mounted
        Check-Refused 'in a folder where the drive is mounted' C:\mounted\pc.furl 2 $known
        [void](Ask cmd.exe /c mklink /j C:\leads-there F:\)
        Check-Refused 'behind a link' C:\leads-there\pc.furl 2 $known
        [void](Ask subst.exe S: F:\)
        Check-Refused 'behind a letter for a folder' S:\pc.furl 2 $known
        # through the network, back to this PC
        New-SmbShare -Name furl-test -Path F:\ -FullAccess "$env:COMPUTERNAME\$env:USERNAME" | Out-Null
        foreach ($name in 'localhost', '127.0.0.1', $env:COMPUTERNAME) { Check-Refused "shared by this PC as $name" "\\$name\furl-test\pc.furl" 2 $unsure }
        [void](Ask net.exe use N: \\localhost\furl-test)
        Check-Refused 'shared by this PC, with a letter' N:\pc.furl 2 $unsure
        # on a virtual disk whose file is there
        Order "create vdisk file=`"F:\inside.vhdx`" maximum=20000 type=expandable`nattach vdisk`nconvert gpt`ncreate partition primary`nformat fs=ntfs quick`nassign letter=V"
        Copy-Item $archive V:\pc.furl
        Check-Refused 'on a virtual disk in a file on the drive' V:\pc.furl 2 $unsure
        $said = Ask $furl restore V:\pc.furl --experimental
        $empty = ($said -split "`n") -match 'PhysicalDrive3 '
        Check 'a drive with nothing on it can be chosen all the same' ($empty -and $empty -notmatch 'Not possible') $said
        Order "select vdisk file=`"F:\inside.vhdx`"`ndetach vdisk"
        [void](Ask net.exe use N: /delete /y); Remove-SmbShare furl-test -Force; [void](Ask subst.exe S: /d); [void](Ask cmd.exe /c rmdir C:\leads-there)
        $f | Remove-PartitionAccessPath -AccessPath C:\mounted
        Check 'the image is what it was' ((Get-FileHash F:\pc.furl).Hash -eq $sum -and [IO.File]::ReadAllText('F:\letter.txt') -eq 'an old letter')
        Remove-Item F:\inside.vhdx, F:\pc.furl, C:\mounted
        # one volume on two drives
        foreach ($n in 3, 4) { Initialize-Disk -Number $n -PartitionStyle GPT }
        Order "select disk 3`nconvert dynamic`nselect disk 4`nconvert dynamic`ncreate volume stripe disk=3,4`nformat fs=ntfs quick`nassign letter=G"
        Copy-Item $archive G:\pc.furl
        foreach ($n in 3, 4) {
            Check-Refused "drive $n has a part of the volume with the image" G:\pc.furl $n $known
            Check-Refused "drive $n is a dynamic disk" $archive $n 'This is a dynamic disk'
        }
        Check 'the image on both of them is what it was' ((Get-FileHash G:\pc.furl).Hash -eq $sum)
        Order "select volume G`ndelete volume`nselect disk 3`nclean`nselect disk 4`nclean"
        Update-HostStorageCache
        # a storage pool: Windows does not show its drives any more, but they can still be opened by their numbers
        $two = Get-PhysicalDisk -CanPool $true | Where-Object DeviceId -in 3, 4
        Check 'there are two drives for a pool' (@($two).Count -eq 2) (Get-PhysicalDisk | Out-String)
        New-StoragePool -FriendlyName Pool -StorageSubSystemUniqueId (Get-StorageSubSystem | Select-Object -First 1).UniqueId -PhysicalDisks $two | Out-Null
        $d = New-VirtualDisk -StoragePoolFriendlyName Pool -FriendlyName Space -ResiliencySettingName Simple -ProvisioningType Fixed -UseMaximumSize | Get-Disk
        $d | Initialize-Disk -PartitionStyle GPT
        $d | New-Partition -UseMaximumSize -DriveLetter P | Format-Volume -FileSystem NTFS -NewFileSystemLabel Pool -Confirm:$false | Out-Null
        Copy-Item $archive P:\pc.furl
        $said = Ask $furl restore P:\pc.furl --experimental
        ($said -split "`n") | ForEach-Object { "    $_" }
        foreach ($n in 3, 4) {
            # "There is no such drive" would be as good: then Windows doesn't let anybody open it
            foreach ($image in 'P:\pc.furl', $archive) { Check-Refused "drive $n is in the pool, image $image" $image $n 'This drive is part of a storage pool' }
        }
        Check-Refused 'an image in the pool, and a drive with something on it' P:\pc.furl 2 $unsure
        Check 'the image in the pool is what it was, and the pool is healthy' ((Get-FileHash P:\pc.furl).Hash -eq $sum -and (Get-StoragePool Pool).HealthStatus -eq 'Healthy')
        Remove-VirtualDisk Space -Confirm:$false; Remove-StoragePool Pool -Confirm:$false
    }
    'onto the smaller drive' {
        # Whatever asks people something opens on their screen, and this here has none. So somebody over there watches it.
        Register-ScheduledTask watch -Action (New-ScheduledTaskAction -Execute powershell.exe -Argument '-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File E:\there.ps1 watch') -Principal (New-ScheduledTaskPrincipal -UserId "$env:COMPUTERNAME\$env:USERNAME" -LogonType Interactive) -Settings (New-ScheduledTaskSettingsSet -Priority 4 -AllowStartIfOnBatteries) | Out-Null # a task normally waits with its files until nobody else needs the disk
        Start-ScheduledTask watch
        # a Windows 11 that has just been started for the first time needs more than a minute for that on a slow disk
        for ($i = 0; $i -lt 300 -and !(Test-Path E:\windows.txt); $i++) { Start-Sleep 1 }
        Check 'somebody watches the screen' (Test-Path E:\windows.txt) "$(Get-ScheduledTask watch | Get-ScheduledTaskInfo | Out-String)$(Get-Process powershell, csc, explorer -ErrorAction SilentlyContinue | Select-Object Id, Name, SessionId, CPU, StartTime | Out-String)"
        # where the time goes: what it has read and written so far, every two seconds
        $watch = Start-Job {
            while ($true) {
                $p = Get-CimInstance Win32_Process -Filter "Name = 'furl.exe'" | Select-Object -First 1
                if ($p) { "$([DateTime]::UtcNow.Ticks) $($p.ReadTransferCount) $($p.WriteTransferCount)" }
                Start-Sleep 2
            }
        }
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $said = Ask $furl restore $archive '\\.\PhysicalDrive2' --experimental -y
        Check 'it is restored' ($LASTEXITCODE -eq 0) $said
        Show-Parts (Receive-Job $watch); Remove-Job $watch -Force
        ($said -split "`n") | ForEach-Object { "    $_" }
        "  $([int]$clock.Elapsed.TotalSeconds) s"
        [IO.File]::WriteAllText('E:\restored.txt', $said)
        Check 'the old drive is gone' (!(Test-Path F:\letter.txt))
        # Windows itself keeps the two apart, as they have the same numbers, and switches the new one off. Somebody may restore to it once more all the same.
        Start-Sleep 5
        $d = Get-Disk -Number 2
        Check 'Windows has switched the new drive off' $d.IsOffline "$($d.OperationalStatus) $($d.OfflineReason)"
        $said = Ask $furl restore $archive '\\.\PhysicalDrive2' --experimental -y
        Check 'it is restored a second time' ($LASTEXITCODE -eq 0) $said
        Start-Sleep 5
        [IO.File]::WriteAllText('E:\enough', '')
        $opened = @(Get-Content E:\windows.txt -ErrorAction SilentlyContinue | Where-Object { $_ })
        "  windows that have opened: $(if ($opened) { $opened -join ', ' } else { 'none' })"
        Check 'Windows asks nobody to format the drive' (!($opened -eq 'Microsoft Windows'))
        Get-CimInstance Win32_Process -Filter "Name = 'powershell.exe'" | Where-Object CommandLine -match 'there\.ps1 "work \d' | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
    }
    'the smaller PC' {
        $d = Get-Disk -Number 0
        $parts = Get-Partition -DiskNumber 0 | Sort-Object Offset
        "  $([math]::Round($d.Size / 1GB, 1)) GB: $(($parts | ForEach-Object { "$($_.Type) $([math]::Round($_.Size / 1GB, 2)) GB" }) -join ', ')"
        Check 'this is the small drive, and C: fills it' ($d.Size -lt 64GB -and $parts[-1].Offset + $parts[-1].Size -gt $d.Size - 3MB)
        Check 'no restore points' (!(Get-CimInstance Win32_ShadowCopy))
        [Files]::List(@('C:\Windows', 'C:\Program Files', 'C:\Program Files (x86)', 'C:\ProgramData', $test), 'E:\after.txt')
        Compare-Lists E:\before.txt E:\after.txt
        Check 'streams, holes, packed files, links' ((Get-Content "$test\holes.txt" -Stream 'stream 17') -eq 'content 17' -and (Ask fsutil.exe sparse queryflag "$test\holes.txt") -match 'is set as sparse' -and
            (Get-Item "$test\packed\lines.txt").Attributes -match 'Compressed' -and @(Ask fsutil.exe hardlink list "$test\many\7.txt").Split("`n").Count -eq 41 -and (Test-Path "$test\junction\9.txt") -and (Get-Item "$test\link.txt").Target -eq "$test\holes.txt")
        $last = 'HKLM:\SOFTWARE\FurlTest', 'HKCU:\Software\FurlTest' | ForEach-Object { (Get-ItemProperty $_ -ErrorAction SilentlyContinue).Last }
        Check 'the registry has what was written right before the image' (@($last | Where-Object { $_ -eq 'right before the image' }).Count -eq 2) "$last"
        Check-Volume
        # With the older kind of table, Windows looks for its recovery system by the place of that partition, and switches it off if it has moved. Furl has said so, and what to do about it.
        $orders = @([IO.File]::ReadAllLines('E:\restored.txt') | Where-Object { $_ -match '^ +reagentc ' })
        if ($d.PartitionStyle -eq 'GPT') { Check 'nobody has to do anything about the recovery system' (!$orders) "$orders" }
        else {
            $said = Ask reagentc.exe /info
            Check 'Windows has switched its recovery system off, and Furl has said what to do about that' ($said -match 'Disabled' -and $orders.Count -eq 2) "$orders $said"
            foreach ($order in $orders) { "   $order"; $said = Ask cmd.exe /c $order.Trim(); Check 'that works' ($LASTEXITCODE -eq 0) $said }
        }
        $said = Ask reagentc.exe /info
        Check 'the recovery system is known' ($said -match 'Enabled' -and $said -match "partition$($parts[-1].PartitionNumber)\\") $said
        Order-Recovery 'Windows would start it' -TakeBack
        $made = ([wmiclass]'Win32_ShadowCopy').Create('C:\', 'ClientAccessible').ReturnValue
        Check 'a new restore point' ($made -eq 0 -and @(Get-CimInstance Win32_ShadowCopy).Count -eq 1) $made
    }
    'somebody works' {
        $said = Ask reagentc.exe /info
        Check 'the recovery system is known after a restart' ($said -match 'Enabled') $said
        Start-Work
    }
    'after a power failure' {
        Check-Volume
        [Files]::List(@('C:\Windows', 'C:\Program Files', 'C:\Program Files (x86)', 'C:\ProgramData', $test), 'E:\after.txt')
        Compare-Lists E:\before.txt E:\after.txt
        $bad = Get-WinEvent -FilterHashtable @{ LogName = 'System'; ProviderName = 'Ntfs', 'Microsoft-Windows-Ntfs', 'volsnap', 'disk' } -ErrorAction SilentlyContinue | Where-Object Level -in 1, 2
        Check 'no complaints about the drive' (!$bad) "$($bad | Select-Object -First 3 | ForEach-Object { "$($_.Id) $($_.Message)" })"
        $said = Ask reagentc.exe /info
        Check 'the recovery system is still known' ($said -match 'Enabled') $said
        Order-Recovery 'the next start is that of the recovery system'
    }
    default { "  WRONG   nobody knows what '$Part' is" }
}
'  and that was all of it'
'@

# ---- the virtual PCs

$script:bad = 0
$script:odd = @() # files that somebody has to look at
# Runs a part of that and shows what it says.
function Do-There([string]$Part) {
    Write-Host $Part
    # line by line, so that it is known how far it has come if the connection breaks off
    $said = [Collections.Generic.List[string]]::new()
    Invoke-Command -Session $there -ArgumentList $Part { param($part) powershell.exe -NoProfile -ExecutionPolicy Bypass -File E:\there.ps1 $part 2>&1 | ForEach-Object { "$_" } } |
        Where-Object { $_.Trim() } | ForEach-Object { $said.Add($_); Write-Host $_ }
    # If that Windows goes off in the middle of it, there is no error, and everything up to then was good.
    if (!($said -match '^  (ok|WRONG) ') -or $said[-1] -ne '  and that was all of it') { $said.Add('  WRONG   it has not come to its end'); Write-Host $said[-1] }
    $script:bad += @($said -match '^  WRONG ').Count
    $script:odd += $said -match '^  look at ' -replace '^  look at '
}
function Start-Pc([string]$Name, [string[]]$Disks) {
    New-Pc "$Name-$PID" $Disks[0] $Work
    foreach ($disk in $Disks | Select-Object -Skip 1) { Add-VMHardDiskDrive -VM $script:pc -ControllerType SCSI -Path $disk }
    # Without any network card, Windows doesn't even reach the folders that it shares itself. Nobody else is in this network, not even the PC out here.
    if (!$script:net) { $script:net = New-VMSwitch -Name "furl-restore-$PID" -SwitchType Private }
    Add-VMNetworkAdapter -VM $script:pc -SwitchName $script:net.Name
    Start-VM -VM $script:pc
    Write-Host (Wait-There)
}

# Compares these files of C: as they are in the image with those on the new drive, as it was before anybody started from it. Furl opens both without attaching them.
function Test-Untouched([string[]]$Files) {
    if (!$Files) { return }
    $ErrorActionPreference = 'Continue'
    & $Furl x "$Work\backup.vhdx" pc.furl -y -q -o "$Work\seen"
    $archive = (Get-ChildItem "$Work\seen" -Recurse -Filter pc.furl).FullName
    $image = & $Furl l $archive | Where-Object { $_ -match '^\S+ \S+ +\d+ +\d+ +(.+\.vhdx)$' } | ForEach-Object { "$archive/$($Matches[1])" } | Select-Object -First 1
    $c = & $Furl l $image | Where-Object { $_ -match ' (\d+ [^/]*)/Windows/$' } | ForEach-Object { $Matches[1] } | Select-Object -First 1
    $works = $false
    # the first one is certainly there: if even that doesn't come out, nothing can be said about the others
    foreach ($file in @('C:\Windows\explorer.exe') + $Files) {
        $path = "$c/$($file.Substring(3).Replace('\', '/'))"
        & $Furl x $image $path -y -q -o "$Work\seen\image"
        & $Furl x "$Work\small.vhdx" $path -y -q -o "$Work\seen\drive"
        $one, $two = 'image', 'drive' | ForEach-Object { (Get-FileHash -LiteralPath "$Work\seen\$_\$path" -ErrorAction SilentlyContinue).Hash }
        if ($file -eq 'C:\Windows\explorer.exe') { $works = $one -and $one -eq $two; if ($works) { continue } }
        # one that the image doesn't have either was deleted after it had been listed. Nobody deletes those that this test has made.
        $good = $one -eq $two -and ($one -or ($works -and $file -notmatch '^C:\\(furl-test|Work)\\'))
        Write-Host "  $(if ($good) { if ($one) { 'ok      Windows has changed or deleted it later, it came back as it is in the image' } else { 'ok      it was gone before the image was made' } } else { $script:bad++; 'WRONG   it is not as in the image' }): $file"
    }
}

New-Item -ItemType Directory $Log, $Work | Out-Null
Start-Transcript (Join-Path $Log 'said.txt') | Out-Null
$clock = [Diagnostics.Stopwatch]::StartNew()
$finished = $false
try {
    New-Disk "$Work\pc.vhdx" (Get-Base $Iso $Index $Base $Log)
    New-VHD -Path "$Work\backup.vhdx" -SizeBytes 100GB -Dynamic | Out-Null
    New-VHD -Path "$Work\small.vhdx" -SizeBytes $Size -Dynamic | Out-Null
    # two more, for volumes and pools that lie on several drives
    foreach ($n in 1, 2) { New-VHD -Path "$Work\more $n.vhdx" -SizeBytes 20GB -Dynamic | Out-Null }
    Start-Pc 'furl-restore' "$Work\pc.vhdx", "$Work\backup.vhdx", "$Work\small.vhdx", "$Work\more 1.vhdx", "$Work\more 2.vhdx"
    $style = (Invoke-Command -Session $there { (Get-Disk -Number 0).PartitionStyle }).ToString()
    if ($style -ne $(if ($Bios) { 'MBR' } else { 'GPT' })) { throw "This is a PC of the wrong kind, with $style." }
    Invoke-Command -Session $there {
        Get-Disk | Where-Object IsOffline | Set-Disk -IsOffline $false; Get-Disk | Where-Object { $_.Number -ne 0 -and $_.IsReadOnly } | Set-Disk -IsReadOnly $false
        Initialize-Disk -Number 1 -PartitionStyle GPT
        New-Partition -DiskNumber 1 -UseMaximumSize -DriveLetter E | Format-Volume -FileSystem NTFS -NewFileSystemLabel Backups -Confirm:$false | Out-Null
        icacls.exe E:\ /grant '*S-1-1-0:(OI)(CI)F' | Out-Null # also whoever has no administrator rights there
    }
    Copy-Item $Furl E:\furl.exe -ToSession $there
    Invoke-Command -Session $there -ArgumentList $other { param($text) [IO.File]::WriteAllText('E:\there.ps1', $text, [Text.UTF8Encoding]::new($true)) }
    foreach ($part in 'a PC that people use', 'an image while it is in use', 'drives that nobody may erase', 'where the image really lies') { Do-There $part }
    # A trial version of Windows whose time is over goes off an hour after it has started, and restoring twice takes half of that.
    Write-Host (Restart-There)
    Do-There 'onto the smaller drive'
    Save-Screen "$Log\the old PC after that.png"
    if ($script:bad) { throw 'There is nothing to start from.' }
    # Only the backup and the new drive are left. What the new PC writes goes somewhere else, so that the drive stays as Furl has left it.
    Stop-There
    Remove-Pc
    New-Disk "$Work\started.vhdx" "$Work\small.vhdx"
    Start-Pc 'furl-restored' "$Work\started.vhdx", "$Work\backup.vhdx"
    Do-There 'the smaller PC'
    # For minutes, Windows only has in memory what reagentc has changed, and a power failure would throw that away. That is so on every PC.
    Write-Host (Restart-There)
    Do-There 'somebody works'
    Start-Sleep 20
    Write-Host 'the power fails while somebody works'
    Remove-PSSession $there; $script:there = $null
    Stop-VM -VM $script:pc -TurnOff -Force -WarningAction SilentlyContinue
    Start-VM -VM $script:pc
    Write-Host (Wait-There)
    Do-There 'after a power failure'
    # Nobody can ask it anything, so there is a picture. Hyper-V would wait forever for a sign of life from it, so the PC restarts itself.
    Invoke-Command -Session $there { shutdown.exe /r /f /t 3 }
    Remove-PSSession $there; $script:there = $null
    Start-Sleep 90
    Save-Screen "$Log\the recovery system.png"
    Write-Host "  a picture of the recovery system: $Log\the recovery system.png"
    Remove-Pc
    Write-Host 'files that Windows may have changed without a new date'
    Test-Untouched ($script:odd | Select-Object -Unique)
    $finished = $true
} catch {
    $script:bad++
    if ($script:pc) { try { Save-Screen "$Log\the screen when it failed.png" } catch { } }
    "  WRONG   the test has ended early: $_"; $_.ScriptStackTrace
} finally {
    Remove-Pc
    if ($script:net) { Remove-VMSwitch -VMSwitch $script:net -Force }
    Remove-Item -LiteralPath $Work -Recurse -Force -ErrorAction SilentlyContinue
    "$(if ($finished -and !$script:bad) { 'Good' } else { "WRONG, $script:bad" }), after $([math]::Round($clock.Elapsed.TotalMinutes, 1)) minutes. $Log"
    Stop-Transcript | Out-Null
}
exit [int]($script:bad -ne 0)

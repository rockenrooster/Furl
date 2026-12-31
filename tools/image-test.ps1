# Images of a drive that is in use, and files that others have open, from outside and for real: makes a virtual disk with some files, has Furl make two images of it while somebody
# writes to it and holds a file locked, lets Windows mount what comes out, and compares every file. Then the same with a folder on that disk and furl s --shadow-copy.
#
#   powershell -ExecutionPolicy Bypass -File image-test.ps1 -Furl FURL.EXE -Files FOLDER [-Work FOLDER] [-Letter X]
#
# Run it as administrator inside a virtual PC. A plain Windows 10 (1809 or newer) or 11 has all that it needs, without Hyper-V and without PowerShell 7. Besides this file only furl.exe has to be
# there, and a folder with a few dozen ordinary files, some of them in folders of their own. In the repository, target\quick\furl.exe and crates are taken if nothing else is said. It takes a minute or two and says "all good" in the end.
#
# On a real PC it refuses to run: when virtual disks come and go, a mistake in any driver for disks can crash the whole PC. Whoever wants it all the same says -EvenOnARealPC.
#
# Nothing is done to a disk that is not certainly the file that has just been made in the folder: Attach looks at that, and stops everything otherwise. Never change it to
# work with a disk by its number alone.
param([string]$Furl, [string]$Files, [string]$Work = (Join-Path ([IO.Path]::GetTempPath()) "furl-image-test-$PID"), [char]$Letter = 'X', [switch]$EvenOnARealPC)
$ErrorActionPreference = 'Stop'
$pc = Get-CimInstance Win32_ComputerSystem
if (!$EvenOnARealPC -and "$($pc.Manufacturer) $($pc.Model)" -notmatch 'Virtual|VMware|QEMU|KVM|Xen') {
    throw 'This attaches virtual disks, which can crash a real PC. Run it inside a virtual one, or say -EvenOnARealPC.'
}
if (!([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'This has to run as administrator.' }
$root = Split-Path $PSScriptRoot
if (!$Furl) { $Furl = Join-Path $root 'target\quick\furl.exe' }
if (!$Files) { $Files = Join-Path $root 'crates' }
$Furl, $Files = foreach ($path in $Furl, $Files) { (Resolve-Path -LiteralPath $path).ProviderPath }
$size = 2GB
if ((Get-Volume).DriveLetter -contains $Letter -or (Test-Path "${Letter}:\")) { throw "There is a drive ${Letter}: already." }

$attached = [Collections.Generic.List[string]]::new()
# New-VHD comes with Hyper-V, and diskpart with every Windows. This only makes the file.
function New-Disk([string]$File, [long]$Bytes) {
    $orders = "$File.txt"
    "create vdisk file=`"$File`" maximum=$($Bytes / 1MB) type=expandable" | Out-File $orders -Encoding default
    $said = (diskpart /s $orders) -join "`n"
    if ($LASTEXITCODE -or !(Test-Path -LiteralPath $File)) { throw "diskpart did not make ${File}: $said" }
    Remove-Item -LiteralPath $orders
}
function Attach([string]$File, [long]$Wanted, [bool]$Fresh) {
    $n = (Mount-DiskImage -ImagePath $File -NoDriveLetter -PassThru | Get-DiskImage).Number
    $attached.Add($File)
    $disk = Get-Disk -Number $n
    $mine = $disk.BusType -eq 'File Backed Virtual' -and $disk.Location -eq $File -and (!$Wanted -or $disk.Size -eq $Wanted) -and (!$Fresh -or $disk.PartitionStyle -eq 'RAW')
    if (!$mine) { throw "Disk $n is not certainly ${File}: $($disk.BusType), $($disk.Location), $($disk.Size) bytes, $($disk.PartitionStyle)." }
    $n
}
function Detach([string]$File) { Dismount-DiskImage -ImagePath $File | Out-Null; [void]$attached.Remove($File) }
# All that Furl says. Windows PowerShell takes whatever a program writes to its second output for an error of its own.
function Say { $ErrorActionPreference = 'Continue'; (& $Furl @args 2>&1 | ForEach-Object { "$_" }) -join "`n" }
function Run { $said = Say @args; if ($LASTEXITCODE) { throw "furl $args failed: $LASTEXITCODE, $said" }; $said }
# Work that goes on beside all this until somebody stops it
function Begin([scriptblock]$Work, [string]$At) { $p = [PowerShell]::Create(); [void]$p.AddScript($Work.ToString()).AddArgument($At); [void]$p.BeginInvoke(); $p }
function Finish($p) { $p.Stop(); $p.Dispose() }
# name -> checksum and date of everything that nobody writes to. Links are not followed.
function Look([string]$Folder) {
    $top = $Folder.TrimEnd('\'); $all = @{}; $open = [Collections.Stack]::new(); $open.Push($top)
    while ($open.Count) {
        foreach ($x in Get-ChildItem -LiteralPath "$($open.Pop())\" -Force) {
            if ($x.PSIsContainer) {
                if (!($x.Attributes -band [IO.FileAttributes]::ReparsePoint) -and $x.Name -ne 'System Volume Information') { $open.Push($x.FullName) }
            } elseif ($x.Name -notin 'locked.dat', 'busy.log', 'hiberfil.sys') {
                $all[$x.FullName.Substring($top.Length)] = "$((Get-FileHash -LiteralPath $x.FullName).Hash) $($x.LastWriteTimeUtc.Ticks)"
            }
        }
    }
    $all
}
function Compare-Files($Want, $There, [string]$What) {
    $wrong = @($Want.Keys | Where-Object { $There[$_] -ne $Want[$_] }) + @($There.Keys | Where-Object { !$Want.ContainsKey($_) })
    if ($wrong) { throw "${What}: $($wrong.Count) files are not what they were, $($wrong[0]) among them." }
    if (!$Want.Count) { throw "${What}: there is nothing to compare." }
}
# Opens a file so that nobody else can even read it.
function Lock([string]$File) { $x = [IO.File]::Open($File, 'Create', 'ReadWrite', 'None'); $x.Write($secret, 0, $secret.Length); $x.Flush($true); $x }
function Compare-Locked([string]$File) {
    if ((Get-FileHash -LiteralPath $File).Hash -ne (Get-FileHash -InputStream ([IO.MemoryStream]::new($secret))).Hash) { throw "The locked file is not what it was: $File" }
}
# Every seventh file has something new in it.
function Change([string]$Folder) {
    $all = @(Get-ChildItem -LiteralPath $Folder -Recurse -File | Sort-Object FullName)
    for ($i = 0; $i -lt $all.Count; $i += 7) { [IO.File]::AppendAllText($all[$i].FullName, "changed`r`n") }
}
function Test-NoCopies { if (Get-CimInstance Win32_ShadowCopy | Where-Object VolumeName -eq (Get-Volume -DriveLetter $Letter).Path) { throw 'A shadow copy stays behind.' } }

New-Item -ItemType Directory -Force $Work | Out-Null
$Work = (Resolve-Path -LiteralPath $Work).ProviderPath
$locked = $busy = $held = $counting = $null
try {
    $source = Join-Path $Work 'source.vhdx'
    New-Disk $source $size
    $n = Attach $source $size $true
    Initialize-Disk -Number $n -PartitionStyle GPT
    $part = New-Partition -DiskNumber $n -UseMaximumSize
    $part | Format-Volume -FileSystem NTFS -NewFileSystemLabel FURLTEST -Confirm:$false | Out-Null
    $part | Set-Partition -NewDriveLetter $Letter
    $drive = "${Letter}:\"
    Copy-Item -LiteralPath $Files "${drive}files" -Recurse
    $bytes = (Get-ChildItem -LiteralPath "${drive}files" -Recurse -File | Measure-Object Length -Sum).Sum
    $noise = [byte[]]::new(64MB); [Random]::new(1).NextBytes($noise)
    [IO.File]::WriteAllBytes("${drive}hiberfil.sys", $noise)
    1..3 | ForEach-Object { [IO.File]::WriteAllBytes("${drive}gone$_.bin", $noise) }
    Remove-Item "${drive}gone*.bin" # its clusters are free, but not empty
    $secret = [byte[]]::new(1MB); [Array]::Copy($noise, $secret, 1MB)
    $locked = Lock "${drive}locked.dat"
    $busy = Begin { while ($true) { [IO.File]::AppendAllText("$($args[0])busy.log", "somebody is working`r`n"); Start-Sleep -Milliseconds 5 } } $drive

    $archive = Join-Path $Work 'drive.furl'; $trees = @{}
    foreach ($version in 1, 2) {
        if ($version -eq 2) { Change "${drive}files" }
        $trees[$version] = Look $drive
        Run m $archive "${Letter}:"
    }
    if ((Get-Item $archive).Length -gt $bytes + 40MB) { throw "The archive has $((Get-Item $archive).Length) bytes: free space or the hibernation file must be in there." }
    Test-NoCopies

    # The whole drive: its copy is a device, and only a backslash makes the folder of it. Nobody may look into "System Volume Information", and nothing else may be missing.
    $want = Look $drive
    $said = Say s "$Work\whole.furl" $drive --shadow-copy
    $missing = @($said -split "`n" | Where-Object { $_ -match '^skipped:' -and $_ -notmatch 'System Volume Information' })
    if ($LASTEXITCODE -notin 0, 1 -or $missing) { throw "furl s ${drive} --shadow-copy: $LASTEXITCODE, $said" }
    Test-NoCopies
    [void](Run x "$Work\whole.furl" -y -q -o "$Work\whole")
    Compare-Files $want (Look "$Work\whole") 'The whole drive'
    Compare-Locked "$Work\whole\locked.dat"
    "the whole drive: all $($want.Count) files and the locked one are what they were"

    # A folder on the same drive, with the archive itself in it, a link to another folder, and one to a disk of which Windows makes no copies
    $folder = "${drive}folder"; $far = "${drive}far"; $small = Join-Path $Work 'small.vhdx'
    Copy-Item -LiteralPath $Files "$folder\deep" -Recurse
    New-Disk $small 128MB
    $n = Attach $small 128MB $true
    Initialize-Disk -Number $n -PartitionStyle MBR
    $part = New-Partition -DiskNumber $n -UseMaximumSize
    $part | Format-Volume -FileSystem exFAT -NewFileSystemLabel FURLSMALL -Confirm:$false | Out-Null
    New-Item -ItemType Directory $far, "$folder\a", "$folder\z" | Out-Null
    $part | Add-PartitionAccessPath -AccessPath $far
    New-Item -ItemType Directory "$far\there" | Out-Null; 'on another disk' | Out-File "$far\there\note.txt"
    $links = @{ 'link' = (Get-ChildItem -LiteralPath "${drive}files" -Directory | Select-Object -First 1).FullName; 'link to far' = "$far\there" }
    foreach ($name in $links.Keys) { New-Item -ItemType Junction "$folder\$name" -Target $links[$name] | Out-Null }
    $held = Lock "$folder\locked.dat"
    # Of these two the first is always as far as the second or one ahead, but only at any one moment.
    $counting = Begin { for ($i = 1; $true; $i++) { foreach ($x in 'a', 'z') { [IO.File]::WriteAllText("$($args[0])\$x\busy.log", "$i") } } } $folder
    $archive = "$folder\itself.furl"
    foreach ($version in 1..4) {
        if ($version -eq 2) { Change "$folder\deep"; Get-ChildItem "$folder\deep" -Recurse -File | Select-Object -Last 1 | Remove-Item -Force }
        if ($version -eq 4) {
            # Somebody has changed where a link leads. That was before the backup and not during it, so nothing is skipped, and there is what it leads to now: a file that is called like one before, and a new one.
            $before = $links['link']; $links['link'] = "${drive}other"
            $file = (Get-ChildItem -LiteralPath $before -Recurse -File | Select-Object -First 1).FullName.Substring($before.Length)
            New-Item -ItemType Directory -Force (Split-Path "${drive}other$file") | Out-Null
            'where the link leads now' | Out-File -LiteralPath "${drive}other$file"; 'new' | Out-File "${drive}other\new.txt"
            [IO.Directory]::Delete("$folder\link") # only the link
            New-Item -ItemType Junction "$folder\link" -Target $links['link'] | Out-Null
        }
        $want = Look $folder
        foreach ($name in $links.Keys) { $more = Look $links[$name]; foreach ($x in $more.Keys) { $want["\$name$x"] = $more[$x] } }
        $want.Remove('\itself.furl')
        Start-Sleep -Seconds 3 # what is younger than that is read again the next time, as it could still be changing
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $said = Say s $archive $folder --shadow-copy
        $seconds = $clock.Elapsed.TotalSeconds
        if ($LASTEXITCODE -or $said -match 'skipped:') { throw "furl s --shadow-copy: $LASTEXITCODE, $said" }
        if ($said -notmatch [regex]::Escape("shadow copy of $far")) { throw "Nobody hears that a drive has no shadow copy: $said" }
        Test-NoCopies
        # the counters go on, but nothing else has to be read
        if ($version -ge 3 -and $said -notmatch 'New or changed: \d+ bytes') { throw "Files are read again that have not changed: $said" }
        [void](Run x $archive -y -q -o "$Work\folder $version")
        $out = "$Work\folder $version\folder"
        Compare-Files $want (Look $out) "Version $version of the folder"
        Compare-Locked "$out\locked.dat"
        $counts = 'a', 'z' | ForEach-Object { [IO.File]::ReadAllText("$out\$_\busy.log") }
        # one of them may just have been emptied to be written
        if ('' -notin $counts -and ([int]$counts[0] - [int]$counts[1]) -notin 0, 1) { throw "The files are not from the same moment: $counts" }
        "version ${version} of the folder$(if ($version -eq 4) { ', where a link leads somewhere else now' }): all $($want.Count) files and the locked one are what they were at one moment ($counts), {0:0.0} s" -f $seconds
    }
    # from the drive itself nobody can read the locked file, and the version before still has it. It has not changed, so Furl only tries if it has to
    $said = Say s $archive $folder --read-all
    if ($LASTEXITCODE -ne 1 -or $said -notmatch 'locked\.dat" is open in another program\. The new version has the copy from last time\.') { throw "Without a shadow copy: $LASTEXITCODE, $said" }
    'without a shadow copy the locked file is named, and its last copy stays'
    Finish $counting; $counting = $null; $held.Close(); $held = $null
    $part | Remove-PartitionAccessPath -AccessPath $far
    Detach $small

    Finish $busy; $busy = $null; $locked.Close(); $locked = $null
    Detach $source
    $seen = Join-Path $Work 'seen'; New-Item -ItemType Directory $seen | Out-Null
    foreach ($version in 1, 2) {
        [void](Run x (Join-Path $Work 'drive.furl') -v $version -y -q -o "$Work\$version")
        $disk = (Get-ChildItem "$Work\$version" -Recurse -Filter *.vhdx).FullName
        $part = Get-Partition -DiskNumber (Attach $disk 0 $false) | Where-Object Type -eq 'Basic'
        $part | Add-PartitionAccessPath -AccessPath $seen
        Compare-Files $trees[$version] (Look $seen) "Version $version of the drive"
        Compare-Locked "$seen\locked.dat"
        $health = Repair-Volume -Path ($part | Get-Volume).Path -Scan
        if ("$health" -ne 'NoErrorsFound') { throw "Windows finds errors in the file system: $health" }
        "version ${version} of the drive: all $($trees[$version].Count) files and the locked one are what they were, and the file system has no errors"
        $part | Remove-PartitionAccessPath -AccessPath $seen
        Detach $disk
    }
    'all good'
} finally {
    foreach ($job in $busy, $counting) { if ($job) { Finish $job } }
    foreach ($file in $locked, $held) { if ($file) { $file.Close() } }
    foreach ($file in @($attached)) { Detach $file }
    Remove-Item $Work -Recurse -Force -ErrorAction SilentlyContinue
}

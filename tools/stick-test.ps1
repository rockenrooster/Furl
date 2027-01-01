# The USB stick of Furl Backup, for real: a virtual PC backs itself up, and its service makes a stick and an ISO file. Then another one without anything on its drive starts from that, its keys are pressed as somebody would, and it restores the backup.
# In the end that drive has to start Windows, with all files. Needs an elevated PowerShell 7, Hyper-V, 4 GB of memory, 40 GB on a disk and 20 minutes. Nobody has to sit in front of it.
#
#   .\tools\stick-test.ps1 -Iso WINDOWS.iso -Programs target\quick [-Bios] [-FromIso] [-From Drive|Folder|Server] [-Locked] [-Used] [-Cut] [-More] [-Size 40GB] [-Index 1] [-Base FOLDER] [-Work FOLDER] [-Log FOLDER]
#
# -Programs: a folder with furl.exe and a FurlBackup.exe that was built with `--features furl-backup-app/dev`: Hyper-V has no USB drives, and only that one takes another drive for the stick, if it is told to.
# -Bios: PCs of the older kind. -FromIso: starts from the ISO file instead of the stick. -From: where the backup lies: on a second drive, in a folder that another PC shares, or on a backup server. That other PC is a third virtual one, which needs 4 GB of memory more. -Locked: the second drive is locked with BitLocker.
# -Used: the new drive has something on it already. -Cut: the network is gone for a minute in the middle of the restore, or with -From Drive the drive with the backup. -More: also drives that must not become a stick, or only after people have read why, and a PC whose recovery
# environment is switched off.
# -Size: of the new drive; the old one has 64 GB. -Iso and -Base: see windows-test.ps1.
#
# Nothing is attached to this PC, and no real drive is touched: all drives in there are files that this script has made. Pictures of the screen stay in -Log.
param([Parameter(Mandatory)][string]$Iso, [Parameter(Mandatory)][string]$Programs, [switch]$Bios, [switch]$FromIso, [ValidateSet('Drive', 'Folder', 'Server')][string]$From = 'Drive', [switch]$Locked, [switch]$Used, [switch]$Cut, [switch]$More, [long]$Size = 40GB, [int]$Index = 1, [string]$Base = "$env:TEMP\furl-vm", [string]$Work = "$env:TEMP\furl-stick-test", [string]$Log = $Work)
$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'
. "$PSScriptRoot\virtual-pc.ps1"
$script:olderPc = [bool]$Bios
Assert-HyperV

# ---- what runs in there

. "$PSScriptRoot\backup-tools.ps1"
$disksOn = { Get-Disk | Where-Object Number -ne 0 | ForEach-Object { if ($_.IsOffline) { Set-Disk -Number $_.Number -IsOffline $false }; if ($_.IsReadOnly) { Set-Disk -Number $_.Number -IsReadOnly $false } } }
$disks = { Get-Disk | Where-Object Number -ne 0 | ForEach-Object { if ($_.IsOffline) { Set-Disk -Number $_.Number -IsOffline $false }; if ($_.IsReadOnly) { Set-Disk -Number $_.Number -IsReadOnly $false } }
    $large = Get-Disk | Where-Object { $_.Number -ne 0 -and $_.Size -gt 40GB }
    if ($large) { Initialize-Disk -Number $large.Number -PartitionStyle GPT -PassThru | New-Partition -UseMaximumSize -DriveLetter E | Format-Volume -FileSystem NTFS -NewFileSystemLabel Backups | Out-Null }
}
$service = {
    New-Item -ItemType Directory 'C:\Program Files\Furl Backup' | Out-Null
    Copy-Item C:\furl\* 'C:\Program Files\Furl Backup'
    $p = Start-Process $app '--install' -Wait -PassThru
    # a virtual PC has no USB drives
    Set-ItemProperty HKLM:\SYSTEM\CurrentControlSet\Services\FurlBackup Environment ([string[]]'FURL_STICK_ON_ANY_DRIVE=1') -Type MultiString
    Restart-Service FurlBackup -Force
    Say ($p.ExitCode -eq 0 -and (Wait-For 30 { (Look).pc })) "the service is there on $env:COMPUTERNAME"
}
# the other PC: first its name and its addresses. The second one is for a PC that has just started from the stick: nobody gives out addresses in this network, so that one takes some beginning with 169.254.
$named = {
    Get-NetAdapter | New-NetIPAddress -IPAddress 10.99.0.2 -PrefixLength 24 | Out-Null
    Get-NetAdapter | New-NetIPAddress -IPAddress 169.254.7.7 -PrefixLength 16 | Out-Null
    Rename-Computer FURLNAS -WarningAction SilentlyContinue
    "$script:wrong"
}
$shares = {
    New-LocalUser Otto -Password (ConvertTo-SecureString 'Otto-test-1' -AsPlainText -Force) | Out-Null
    New-Item -ItemType Directory E:\Shared | Out-Null; icacls.exe E:\Shared /grant 'Otto:(OI)(CI)M' | Out-Null
    New-SmbShare Shared E:\Shared -ChangeAccess Otto | Out-Null
    Get-NetFirewallRule -Group '@FirewallAPI.dll,-28502' | Set-NetFirewallRule -Enabled True -Profile Any
    "$script:wrong"
}
$keeps = {
    # as somebody at home answers when Windows asks about the network
    Get-NetConnectionProfile | Set-NetConnectionProfile -NetworkCategory Private
    Say ((Act @{ do = 'keep for others'; folder = 'E:\' }) -eq 'done' -and (Wait-For 30 { $x = (Look).keeps; $x -and !$x.problem })) "the backup server runs $((Look).keeps.problem)"
    Act @{ do = 'invite' } | Out-Null
    "code $(@((Look).keeps.code)[0])"
    "$script:wrong"
}
$prepare = {
    New-Item -ItemType Directory C:\furl-test | Out-Null
    1..200 | ForEach-Object { $b = [byte[]]::new(100KB); [Random]::new($_).NextBytes($b); [IO.File]::WriteAllBytes("C:\furl-test\$_.bin", $b) }
    Get-ChildItem C:\furl-test -File -Filter *.bin | Get-FileHash | ForEach-Object { "$($_.Hash) $(Split-Path -Leaf $_.Path)" } | Set-Content C:\furl-test\all.txt
    if ('FROM' -ne 'Drive') {
        Get-NetAdapter | New-NetIPAddress -IPAddress 10.99.0.1 -PrefixLength 24 | Out-Null
        Add-Content C:\Windows\System32\drivers\etc\hosts "`r`n10.99.0.2 FURLNAS"
        # not with a ping, which the firewall of the other PC may not answer
        $port = if ('FROM' -eq 'Server') { 47820 } else { 445 }
        Say (Wait-For 60 { $t = [Net.Sockets.TcpClient]::new(); try { $t.Connect('10.99.0.2', $port); $true } catch { $false } finally { $t.Dispose() } }) 'the other PC can be reached'
    }
    $to = @{ folder = 'E:\Backups' }
    if ('FROM' -eq 'Folder') {
        $to = @{ folder = '\\FURLNAS\Shared' }
        Say ((Act @{ do = 'sign in'; folder = $to.folder; user = 'Otto'; password = 'Otto-test-1' }) -eq 'done') 'the service gets into the shared folder'
    }
    if ('FROM' -eq 'Server') {
        $x = Act @{ do = 'connect'; address = '10.99.0.2'; code = 'CODE' }
        Say ($x -eq 'done') "this PC is connected to the backup server $($x.no)"
        $to = @{ server = (Look).servers[0].fingerprint; name = 'FURLNAS' }
    }
    if ('LOCKED' -eq 'True') {
        Enable-BitLocker E: -PasswordProtector -Password (ConvertTo-SecureString 'Locked-test-1' -AsPlainText -Force) -UsedSpaceOnly -SkipHardwareTest -WarningAction SilentlyContinue | Out-Null
        Say (Wait-For 300 { (Get-BitLockerVolume E:).VolumeStatus -eq 'FullyEncrypted' }) 'drive E: is locked with BitLocker from the next start on'
    }
    $x = Act (New-Profile 'Whole PC' $to -Drives 'C:\')
    Say ($x -eq 'done') "a backup of the whole PC goes to $('FROM'): $($x.no)"
    $w = [Diagnostics.Stopwatch]::StartNew(); $x = Save-Now (Get-Number 'Whole PC') 2400; $b = Get-Backup (Get-Number 'Whole PC')
    Say ($x -eq 'good') "it is made after $([int]$w.Elapsed.TotalSeconds) s, $([math]::Round($b.size / 1GB, 1)) GB: $x"
    "$script:wrong"
}
# Three more drives: one with a backup of this PC, as if its letter had changed, one that is locked, and one that Windows can't read.
$others = {
    Say ((Act (New-Profile 'Small' @{ folder = 'E:\Backups' } 'C:\furl-test')) -eq 'done') 'a small backup as well'
    $x = Save-Now (Get-Number 'Small'); $from = (Get-Backup (Get-Number 'Small')).archive
    Say ($x -eq 'good') "it is in $from"
    $new = { param($gb) $d = Get-Disk | Where-Object { $_.Size -eq $gb * 1GB }; Initialize-Disk -Number $d.Number -PartitionStyle GPT; New-Partition -DiskNumber $d.Number -UseMaximumSize -AssignDriveLetter }
    $a = & $new 3; Format-Volume -Partition $a -FileSystem NTFS -NewFileSystemLabel Old | Out-Null
    New-Item -ItemType Directory "$($a.DriveLetter):\Old things" | Out-Null; Copy-Item $from "$($a.DriveLetter):\Old things\renamed.furl"
    $b = & $new 4; Format-Volume -Partition $b -FileSystem NTFS -NewFileSystemLabel Secret | Out-Null; $m = "$($b.DriveLetter):"
    Enable-BitLocker $m -PasswordProtector -Password (ConvertTo-SecureString 'Locked-test-1' -AsPlainText -Force) -UsedSpaceOnly -SkipHardwareTest -WarningAction SilentlyContinue | Out-Null
    [void](Wait-For 300 { (Get-BitLockerVolume $m).VolumeStatus -eq 'FullyEncrypted' }); Lock-BitLocker $m -ForceDismount | Out-Null
    [void](& $new 5)
    $all = @((Act @{ do = 'find usb' }).usb)
    $of = { param($gb) $all | Where-Object { $_.drive.size -eq $gb * 1GB } }
    $x = & $of 3; Say ($x.drive.refused -eq 'There are backups of this PC on this drive.') "a drive with a backup of this PC: $($x | ConvertTo-Json -Depth 5 -Compress)"
    $x = & $of 4; Say (!$x.drive.refused -and $x.unsure -like '*locked with BitLocker*') "one that is locked: $($x.unsure)"
    $x = & $of 5; Say (!$x.drive.refused -and $x.unsure -like "*can't read everything on it*") "one that Windows can't read: $($x.unsure)"
    $x.unsure = $null; Act @{ do = 'make stick'; usb = $x } | Out-Null
    [void](Wait-For 900 { $y = (Look).sticks; $y -and !$y.making }); $y = (Look).sticks.last.failed
    Say ($y -like '*Nothing was deleted*') "whoever hasn't read that doesn't get it erased: $y"
    "$script:wrong"
}
# What the stick has written about all that. It is for anybody to read, so there is no name in it.
$log = {
    Start-Sleep 5; $file = Get-Volume | Where-Object DriveLetter | ForEach-Object { "$($_.DriveLetter):\Furl Backup stick.log" } | Where-Object { Test-Path $_ } | Select-Object -First 1
    $said = if ($file) { [IO.File]::ReadAllText($file) } else { '' }
    $said -split "`r?`n" | Where-Object { $_ } | ForEach-Object { "    $_" }
    $wants = 'the stick has started', 'drive 0:', 'a restore begins, from', 'checking begins', 'writing begins', 'comparing ends', 'restored'
    if ('CUT' -eq 'True') { $wants += 'is gone', 'there again after' }
    $missing = @($wants | Where-Object { !$said.Contains($_) }); Say (!$missing) "the stick has written down how it went $(if ($missing) { "but not: $($missing -join ', ')" })"
    $names = @('FURLTEST', 'FURLNAS', 'Otto', 'Whole PC', '169.254.', 'Shared' | Where-Object { $said -cmatch [regex]::Escape($_) }); Say (!$names) "and no names $names"
    "$script:wrong"
}
$withWindows = {
    $w = [Diagnostics.Stopwatch]::StartNew(); $all = @((Act @{ do = 'find usb' }).usb); $took = [int]$w.Elapsed.TotalSeconds
    $x = $all | Where-Object { $_.drive.size -eq 64GB -and $_.drive.refused -notlike '*running*' -and $_.drive.refused -notlike 'Your backups*' }
    $volume = Get-Disk | Where-Object { $_.Size -eq 64GB -and $_.Number -ne 0 } | Get-Partition | Where-Object { $_.DriveLetter -and (Test-Path "$($_.DriveLetter):\Windows") } | Select-Object -First 1
    $count = if ($volume) { @(cmd.exe /c "dir /s /b /a $($volume.DriveLetter):\ 2>nul").Count } else { 0 }
    Say ($x -and !$x.drive.refused -and !$x.backups) "a drive with another Windows, $count files and folders, all drives looked at after $took s: $($x | ConvertTo-Json -Depth 5 -Compress)"
    "$script:wrong"
}
$make = {
    function Wait-Stick { [void](Wait-For 900 { $x = (Look).sticks; if ($x.making) { $steps["$($x.making[0])"] = 1 }; $x -and !$x.making }); (Look).sticks }
    $steps = @{}; $where = if (Test-Path E:\) { 'E:' } else { 'C:' }
    $drives = @((Act @{ do = 'find usb' }).usb)
    $others = @($drives.drive | Where-Object refused); $drives = @($drives | Where-Object { !$_.drive.refused -and !$_.unsure -and !$_.backups })
    Say ($drives.Count -eq 1 -and $drives[0].drive.size -lt 20GB) "only the empty drive is offered: $($drives | ConvertTo-Json -Compress)"
    $why = @($others.refused)
    Say ($why -contains 'Windows is running from this drive.' -and ($where -ne 'E:' -or $why -contains 'Your backups go to this drive.')) "and the others say why they aren't: $($why -join ' ')"
    $wrongOne = $drives[0] | ConvertTo-Json -Depth 9 | ConvertFrom-Json; $wrongOne.drive.serial = 'another one'
    Say ((Act @{ do = 'make stick'; usb = $wrongOne }) -eq 'done') 'a drive that has changed meanwhile'
    $x = Wait-Stick
    Say ($x.last.failed -like "*isn't there any more*Nothing was deleted*" -and !$x.made) "... is left alone: $($x.last.failed)"
    $clock = [Diagnostics.Stopwatch]::StartNew()
    Say ((Act @{ do = 'make stick'; usb = $drives[0] }) -eq 'done') 'the service begins with the stick'
    $x = Wait-Stick
    Say ($x.last -and !$x.last.failed -and @($x.made).Count -eq 1) "the stick is made after $([int]$clock.Elapsed.TotalSeconds) s: $($x.last.failed)"
    Say ($steps.Contains('preparing') -and $steps.Contains('writing')) "and it said how far it was: $($steps.Keys)"
    if ('MORE' -eq 'True') { cmd.exe /c 'reagentc.exe /disable 2>&1' | Out-Null; Say ([bool]((cmd.exe /c 'reagentc.exe /info 2>&1' | Out-String) -notmatch 'harddisk\d')) 'the recovery environment is switched off' }
    $clock.Restart()
    Say ((Act @{ do = 'make stick'; iso = "$where\stick.iso" }) -eq 'done') 'the service begins with the ISO file'
    $x = Wait-Stick
    Say ($x.last -and !$x.last.failed -and (Test-Path "$where\stick.iso")) "the ISO file is made after $([int]$clock.Elapsed.TotalSeconds) s, $([int]((Get-Item "$where\stick.iso").Length / 1MB)) MB: $($x.last.failed)"
    if ('MORE' -eq 'True') { cmd.exe /c 'reagentc.exe /enable 2>&1' | Out-Null }
    Act @{ do = 'make stick'; iso = "$where\stopped.iso" } | Out-Null
    Start-Sleep 8; Act @{ do = 'stop stick' } | Out-Null
    $x = Wait-Stick
    Say (!$x.last -and !(Test-Path "$where\stopped.iso")) 'one that somebody has stopped leaves nothing'
    Say (!(Test-Path 'C:\ProgramData\Furl Backup\Stick')) 'and the folder for that is gone each time'
    $x = dism.exe /English /Get-MountedImageInfo | Out-String
    # with none, an older Windows only writes the heading
    Say ($x -notmatch 'Mount Dir') "nor is any image open$(if ($x -match 'Mount Dir') { ": $x" })"
    Say ([bool]((cmd.exe /c 'reagentc.exe /info 2>&1' | Out-String) -match 'harddisk\d')) "the PC's own recovery environment is still on"
    "$script:wrong"
}
$after = {
    $app = 'C:\Program Files\Furl Backup\FurlBackup.exe'
    Say ("$((Get-Disk | Where-Object IsBoot).Size)" -eq 'SIZE') 'Windows runs from the new drive'
    $now = Get-ChildItem C:\furl-test -File -Filter *.bin | Get-FileHash | ForEach-Object { "$($_.Hash) $(Split-Path -Leaf $_.Path)" }
    Say ($now.Count -eq 200 -and !(Compare-Object $now (Get-Content C:\furl-test\all.txt))) 'and all files are as they were'
    Say ((Repair-Volume -DriveLetter C -Scan) -eq 'NoErrorsFound') 'the file system is fine'
    "$script:wrong"
}

# ---- what runs here

$clock = [Diagnostics.Stopwatch]::StartNew()
$wrong = 0
function Invoke-There([scriptblock]$What) {
    $last = $null
    Invoke-Command -Session $script:there ([scriptblock]::Create("$tools`n$What")) | ForEach-Object { if ($last) { Write-Host $last }; $last = "$_" }
    if ($last -notmatch '^\d+$') { throw "It broke off: $last" }
    $script:wrong += [int]$last
}
# As Windows counts keys: 0x0D Enter, 0x09 Tab.
function Send-Key([int[]]$Keys) {
    foreach ($key in $Keys) {
        Get-Inside Msvm_Keyboard | ForEach-Object { Invoke-CimMethod $_ -MethodName TypeKey -Arguments @{ keyCode = [uint32]$key } | Out-Null }
        Start-Sleep -Milliseconds 700
    }
}
# What changes on the screen, as pictures, until this is true.
function Watch([string]$What, [int]$Seconds, [scriptblock]$Until) {
    $w = [Diagnostics.Stopwatch]::StartNew(); $before = ''
    while ($w.Elapsed.TotalSeconds -lt $Seconds) {
        $file = '{0}\{1:0000} {2}.png' -f $Log, [int]$clock.Elapsed.TotalSeconds, $What
        try { Save-Screen $file } catch { }
        if (Test-Path -LiteralPath $file) { $hash = (Get-FileHash -LiteralPath $file).Hash; if ($hash -eq $before) { Remove-Item -LiteralPath $file } else { $before = $hash } }
        if (& $Until) { return $true }
        Start-Sleep 4
    }
    $false
}
function Send-Text([string]$Text) {
    Get-Inside Msvm_Keyboard | ForEach-Object { Invoke-CimMethod $_ -MethodName TypeText -Arguments @{ asciiText = $Text } | Out-Null }
    Start-Sleep 1
}
# Whether the PC with the backup server may go to sleep.
function Get-Awake([string]$When, [bool]$Should) {
    if ($From -ne 'Server') { return }
    $said = Invoke-Command -Session $ofNas { powercfg.exe /requests | Out-String }; $is = $said -match 'FurlBackup\.exe'
    if ($is -eq $Should) { Write-Host "  ok      the PC with the backup server $(if ($is) { 'stays awake' } else { 'may sleep again' }) $When" } else { $script:wrong++; Write-Host "  WRONG   $When, the PC with the backup server $(if ($is) { 'may not sleep' } else { 'may go to sleep' }): $($said -replace '\s+', ' ')" }
}
function Copy-Programs {
    Invoke-Command -Session $script:there { New-Item -ItemType Directory C:\furl | Out-Null }
    foreach ($name in 'FurlBackup.exe', 'furl.exe') { Copy-Item "$Programs\$name" C:\furl -ToSession $script:there }
}
if (Test-Path $Work) { throw "There is a folder $Work already." }
New-Item -ItemType Directory -Force $Work, $Log | Out-Null
$disk, $backups, $stick, $new, $third = 'pc', 'backups', 'stick', 'new', 'nas' | ForEach-Object { "$Work\$_-$PID.vhdx" }
$enter, $tab = 0x0D, 0x09; $wasCut = $false
$nas = $net = $ofNas = $null; $code = ''
try {
    $base = Get-Base $Iso $Index $Base $Log
    New-VHD -Path $backups -SizeBytes 64GB -Dynamic | Out-Null # empty files
    New-VHD -Path $stick -SizeBytes 8GB -Dynamic | Out-Null
    New-VHD -Path $new -SizeBytes $Size -Dynamic | Out-Null
    if ($From -ne 'Drive') {
        # nobody else is in this network, not even the PC out here
        $net = New-VMSwitch -Name "furl-stick-$PID" -SwitchType Private
        New-Disk $third $base
        New-Pc "furl-stick-nas-$PID" $third $Work
        Add-VMHardDiskDrive -VM $script:pc -ControllerType SCSI -Path $backups
        Add-VMNetworkAdapter -VM $script:pc -SwitchName $net.Name
        Start-VM -VM $script:pc
        Wait-There
        Invoke-There $named
        $asBefore, $who = $who, [pscredential]::new('FURLNAS\Furl', $who.Password)
        Restart-There
        if ($From -eq 'Folder') { Invoke-There ([scriptblock]::Create("$disks`n$shares")) } else {
            Copy-Programs
            $said = Invoke-Command -Session $script:there ([scriptblock]::Create("$tools`n$disks`n$service`n$keeps"))
            $said | Select-Object -SkipLast 1 | Where-Object { $_ -notlike 'code *' } | ForEach-Object { Write-Host $_ }
            $wrong += [int]$said[-1]; $code = "$($said | Where-Object { $_ -like 'code *' })".Substring(5)
        }
        $who = $asBefore
        $nas, $ofNas = $script:pc, $script:there; $script:there = $script:pc = $null # the functions of virtual-pc.ps1 only know one
    }
    New-Disk $disk $base
    New-Pc "furl-stick-$PID" $disk $Work
    $(if (!$nas) { $backups }), $stick | Where-Object { $_ } | ForEach-Object { Add-VMHardDiskDrive -VM $script:pc -ControllerType SCSI -Path $_ }
    if ($net) { Add-VMNetworkAdapter -VM $script:pc -SwitchName $net.Name }
    Start-VM -VM $script:pc
    Wait-There
    Copy-Programs
    Invoke-There ([scriptblock]::Create("$(if (!$nas) { $disks })`n$service`n$prepare".Replace('FROM', $From).Replace('CODE', $code).Replace('LOCKED', "$Locked")))
    if ($More) {
        foreach ($gb in 3, 4, 5) { New-VHD -Path "$Work\more-$gb-$PID.vhdx" -SizeBytes ($gb * 1GB) -Dynamic | Out-Null; Add-VMHardDiskDrive -VM $script:pc -ControllerType SCSI -Path "$Work\more-$gb-$PID.vhdx" }
        Start-Sleep 10; Invoke-There ([scriptblock]::Create("$disksOn`n$others"))
        # the old drive of a PC with another Windows, if there is one from an earlier test: how long does it take to look at all of it?
        $other = Get-ChildItem (Split-Path $base) -Filter *.vhdx | Where-Object { $_.FullName -ne $base -and $_.Name -notlike 'furl-base-*' } | Select-Object -First 1
        if ($other) {
            New-Disk "$Work\more-other-$PID.vhdx" $other.FullName; Add-VMHardDiskDrive -VM $script:pc -ControllerType SCSI -Path "$Work\more-other-$PID.vhdx"
            Start-Sleep 10; Invoke-There ([scriptblock]::Create("$disksOn`n$withWindows"))
            Get-VMHardDiskDrive -VM $script:pc | Where-Object Path -eq "$Work\more-other-$PID.vhdx" | Remove-VMHardDiskDrive
        }
    }
    Invoke-There ([scriptblock]::Create("$make".Replace('MORE', "$More")))
    if ($Used) {
        # somebody takes the old drive of another PC
        Add-VMHardDiskDrive -VM $script:pc -ControllerType SCSI -Path $new; Start-Sleep 10
        Invoke-There ([scriptblock]::Create("$disksOn`n" + 'Get-Disk | Where-Object { $_.Size -eq SIZE -and $_.PartitionStyle -eq ''RAW'' } | Initialize-Disk -PartitionStyle GPT -PassThru | New-Partition -UseMaximumSize -AssignDriveLetter | Format-Volume -FileSystem NTFS -NewFileSystemLabel ''Old things'' | ForEach-Object { [IO.File]::WriteAllText("$($_.DriveLetter):\letter.txt", ''an old letter''); $l = New-Item -ItemType Directory "$($_.DriveLetter):\Backups\Laptop"; C:\furl\furl.exe s "$l\Documents.furl" C:\furl-test\1.bin -c "Furl Backup $(''0'' * 31)7" | Out-Null; Say (Test-Path "$l\Documents.furl") ''and a backup of files''; Say $true "the new drive has something on it: $($_.FileSystemLabel)" }; "$script:wrong"'.Replace('SIZE', "$Size")))
        Get-VMHardDiskDrive -VM $script:pc | Where-Object Path -eq $new | Remove-VMHardDiskDrive
    }
    if ($FromIso) { $x = if ($nas) { 'C:' } else { 'E:' }; Copy-Item "$x\stick.iso" "$Work\stick-$PID.iso" -FromSession $script:there }
    Remove-PSSession $script:there; $script:there = $null
    Stop-VM -VM $script:pc -Force
    Wait-Off 10 'Shutting down'
    Remove-Pc

    # the PC has a new drive
    $first = if ($Bios -and !$FromIso) { $stick } else { $new }
    New-Pc "furl-restored-$PID" $first $Work
    $(if (!$nas) { $backups }), $stick, $new | Where-Object { $_ -and $_ -ne $first -and !($FromIso -and $_ -eq $stick) } | ForEach-Object { Add-VMHardDiskDrive -VM $script:pc -ControllerType SCSI -Path $_ }
    if ($net) { Add-VMNetworkAdapter -VM $script:pc -SwitchName $net.Name }
    if ($FromIso) { if ($Bios) { Get-VMDvdDrive -VM $script:pc | Set-VMDvdDrive -Path "$Work\stick-$PID.iso" } else { Add-VMDvdDrive -VM $script:pc -Path "$Work\stick-$PID.iso" } }
    if (!$Bios) {
        # the new drive first: as long as it is empty the PC starts from the stick, and after that from the drive
        $start = if ($FromIso) { Get-VMDvdDrive -VM $script:pc } else { Get-VMHardDiskDrive -VM $script:pc | Where-Object Path -eq $stick }
        Set-VMFirmware -VM $script:pc -BootOrder (Get-VMHardDiskDrive -VM $script:pc | Where-Object Path -eq $new), $start
        Write-Host "    Secure Boot is $((Get-VMFirmware -VM $script:pc).SecureBoot)"
    }
    Start-VM -VM $script:pc
    # without anybody who gives out addresses, Windows takes a minute and a half for one of its own
    [void](Watch 'starts' $(if ($nas) { 170 } else { 75 }) { $false })
    if ($Locked) { Send-Key $tab, $enter; Send-Text 'Locked-test-1'; [void](Watch 'locked' 3 { $false }); Send-Key $enter; [void](Watch 'unlocked' 25 { $false }) }
    if ($From -eq 'Folder') {
        Send-Key $tab, $enter; Send-Text '\\169.254.7.7\Shared'; Send-Key $tab; Send-Text 'Otto'; Send-Key $tab; Send-Text 'Otto-test-1'
        [void](Watch 'folder' 3 { $false }); Send-Key $enter; [void](Watch 'found' 30 { $false })
    }
    if ($From -eq 'Server') {
        $code = Invoke-Command -Session $ofNas ([scriptblock]::Create("$tools`n" + '$x = Act @{ do = ''restore''; fingerprint = (Look).keeps.pcs[0].fingerprint }; "$(@((Look).keeps.code)[0])"')) | Select-Object -Last 1
        # the address is filled in as soon as the server has been found
        Send-Key $tab, $tab, $enter; [void](Watch 'looks for servers' 12 { $false }); Send-Key $tab; Send-Text $code
        [void](Watch 'code' 3 { $false }); Send-Key $enter; [void](Watch 'found' 40 { $false })
    }
    Send-Key $enter; [void](Watch 'drives' 12 { $false })
    # one with something on it is never chosen by itself
    if ($Used) { Send-Key $tab, $enter; [void](Watch 'chosen' 3 { $false }) }
    Send-Key $enter; [void](Watch 'asks' 20 { $false })
    Send-Key $tab, $tab, $enter
    $written, $since = 0, [Diagnostics.Stopwatch]::StartNew()
    $began = [Diagnostics.Stopwatch]::StartNew()
    $done = Watch 'restores' 2400 {
        if ($began.Elapsed.TotalMinutes -gt 12 -and (Get-VHD $new).FileSize -lt 500MB) { throw 'Nothing has come onto the new drive.' }
        if ($Cut -and !$wasCut -and (Get-VHD $new).FileSize -gt 2GB) {
            $script:wasCut = $true; Get-Awake 'during the restore' $true
            # or the cable of the drive has come loose
            $cable = if ($net) { 'the network' } else { 'the drive with the backup' }
            if ($net) { Get-VMNetworkAdapter -VM $script:pc | Disconnect-VMNetworkAdapter } else { Get-VMHardDiskDrive -VM $script:pc | Where-Object Path -eq $backups | Remove-VMHardDiskDrive }
            Write-Host "    $cable is gone at $([math]::Round((Get-VHD $new).FileSize / 1GB, 1)) GB"
            [void](Watch 'without the backup' 60 { $false })
            if ($net) { Get-VMNetworkAdapter -VM $script:pc | Connect-VMNetworkAdapter -SwitchName $net.Name } else { Add-VMHardDiskDrive -VM $script:pc -ControllerType SCSI -ControllerLocation 20 -Path $backups }
            Write-Host '    and there again after a minute'
        }
        if ($Bios) {
            # one with a BIOS always starts from its first drive, which is the stick. So it is over when nothing has come onto the new drive for a while.
            $now = (Get-VHD $new).FileSize
            if ($now -ne $written) { $script:written = $now; $since.Restart() }
            $now -gt 5GB -and $since.Elapsed.TotalSeconds -gt 90
        } else {
            # in the end Enter restarts the PC, and before that it does nothing
            Send-Key $enter
            [bool](Invoke-Command -VMId $script:pc.Id -Credential $who { $true } -ErrorAction SilentlyContinue)
        }
    }
    if (!$done) { throw 'The PC has not been restored.' }
    if ($From -eq 'Server') { Start-Sleep 60; Get-Awake 'afterwards' $false }
    Write-Host "    restored $([int]$since.Elapsed.TotalSeconds) s after somebody has agreed"
    if ($Bios) {
        # somebody pulls out the stick
        Stop-VM -VM $script:pc -TurnOff -Force -WarningAction SilentlyContinue
        Get-VMHardDiskDrive -VM $script:pc | Remove-VMHardDiskDrive
        Get-VMDvdDrive -VM $script:pc | Remove-VMDvdDrive
        Add-VMHardDiskDrive -VM $script:pc -ControllerType IDE -ControllerNumber 0 -ControllerLocation 0 -Path $new
        Start-VM -VM $script:pc
    }
    Wait-There
    Invoke-There ([scriptblock]::Create("$after".Replace('SIZE', "$Size")))
    if (!$FromIso -and !$Bios) { Invoke-There ([scriptblock]::Create("$disksOn`n$log".Replace('CUT', "$Cut"))) }
} catch {
    try { Save-Screen "$Log\when it broke off.png" } catch { }
    Write-Host "  WRONG   $_ $($_.ScriptStackTrace)"; $wrong++
} finally {
    Remove-Pc
    if ($ofNas) { Remove-PSSession $ofNas }
    if ($nas) { $script:pc = $nas; Remove-Pc }
    if ($net) { Remove-VMSwitch -VMSwitch $net -Force }
    Remove-Item -LiteralPath $disk, $backups, $stick, $new, $third, "$Work\stick-$PID.iso", "$Work\more-3-$PID.vhdx", "$Work\more-4-$PID.vhdx", "$Work\more-5-$PID.vhdx", "$Work\more-other-$PID.vhdx" -Force -ErrorAction SilentlyContinue
}
"$(if ($wrong) { "WRONG, $wrong" } else { 'Good' }), after $([math]::Round($clock.Elapsed.TotalMinutes, 1)) minutes."
exit [int]($wrong -ne 0)

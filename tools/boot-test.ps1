# A PC that starts again from an image, from outside and for real. Makes a small Windows on a virtual disk and starts it in a virtual PC. Has Furl make two images of that disk
# while somebody writes to it and holds a file locked. Takes the disk away, extracts both versions, compares every file on every partition, and starts a virtual PC from each.
# Once as PCs start today (EFI), and once as older ones do (BIOS). Needs an elevated PowerShell 7, Hyper-V, 10 GB and ten minutes.
#
#   .\tools\boot-test.ps1 [-Furl target\quick\furl.exe] [-Work FOLDER] [-Letters XY] [-Kinds EFI,BIOS] [-Wim FILE] [-Log FILE]
#
# On a real PC it refuses to run: when virtual disks come and go, a mistake in any driver for disks can crash the whole PC. Whoever wants it all the same says -EvenOnARealPC.
# The virtual PC that it runs in has to be allowed to have virtual PCs of its own: Set-VMProcessor NAME -ExposeVirtualizationExtensions $true.
#
# The system is Windows PE, which every PC has for repairs (Winre.wim); only that file is read from a real disk. It writes down on a second virtual disk that it has started, and
# as which version, and shuts down. The virtual PCs have no network.
#
# Nothing is done to a disk that is not certainly the file that has just been made in the folder: Attach looks at that, and stops everything otherwise. Never change it to
# work with a disk by its number alone. In the end the virtual PCs and the folder are gone, whatever has happened; the log stays.
param(
    [string]$Furl, [string]$Work = (Join-Path ([IO.Path]::GetTempPath()) "furl-boot-test-$PID"), [string]$Letters = 'XY', [string[]]$Kinds = @('EFI', 'BIOS'), [string]$Wim,
    [string]$Log, [switch]$EvenOnARealPC
)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\virtual-pc.ps1"
if (!$EvenOnARealPC) { Assert-InVirtualPc }
$root = Split-Path $PSScriptRoot
if (!$Furl) { $Furl = Join-Path $root 'target\quick\furl.exe' }
$Furl = (Resolve-Path $Furl).Path
if (!$Log) { $Log = Join-Path $root 'target\boot-test.log' }
$Kinds = $Kinds -split ','
if (!([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'This needs an elevated PowerShell.' }
if ($PSVersionTable.PSVersion.Major -lt 7) { throw 'This needs PowerShell 7 (pwsh).' }
if (!(Get-Command New-VM -ErrorAction SilentlyContinue)) { throw 'This needs Hyper-V.' }
if (Test-Path $Work) { throw "There is a folder $Work already." }
$main, $start = $Letters.Substring(0, 1), $Letters.Substring(1, 1) # the drive with Windows, and the partition that the PC starts from
foreach ($letter in $main, $start) { if ((Get-Volume).DriveLetter -contains $letter -or (Test-Path "${letter}:\")) { throw "There is a drive ${letter}: already." } }
$vmName = "furl-boot-test-$PID"
$forEfi = '{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}'
$size = 9GB

# ---- disks

$attached = [Collections.Generic.List[string]]::new()
function Attach([string]$File, [long]$Wanted, [switch]$Fresh, [switch]$ToRead) {
    $access = if ($ToRead) { 'ReadOnly' } else { 'ReadWrite' }
    $n = (Mount-DiskImage -ImagePath $File -NoDriveLetter -Access $access -PassThru | Get-DiskImage).Number
    $attached.Add($File)
    $disk = Get-Disk -Number $n
    $mine = $disk.BusType -eq 'File Backed Virtual' -and $disk.Location -eq $File -and $disk.Size -eq $Wanted -and (!$Fresh -or $disk.PartitionStyle -eq 'RAW')
    if (!$mine) { throw "Disk $n is not certainly ${File}: $($disk.BusType), $($disk.Location), $($disk.Size) bytes, $($disk.PartitionStyle)." }
    $n
}
function Detach([string]$File) { Dismount-DiskImage -ImagePath $File | Out-Null; [void]$attached.Remove($File) }
# What it says goes to the log as well, which Out-Host does not see to.
function Run([string]$Program) {
    & $Program @args 2>&1 | ForEach-Object { if ("$_".Trim()) { Write-Host "    $_" } }
    if ($LASTEXITCODE) { throw "$Program $args failed: $LASTEXITCODE" }
}
# partition and name -> checksum and date of everything that nobody writes to, on all partitions that Windows can read. A few files are for Windows alone, and even administrators may
# not read them: these are known by size and date. What small ones have is kept, to show what is different.
function Look([int]$Disk) {
    $all = @{ }
    $script:small = @{ }
    foreach ($part in Get-Partition -DiskNumber $Disk) {
        $volume = $part | Get-Volume -ErrorAction SilentlyContinue
        if (!$volume -or !$volume.FileSystemType -or $volume.FileSystemType -eq 'Unknown') { continue }
        $files = Get-ChildItem -LiteralPath $volume.Path -Recurse -File -Force -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -notin 'locked.dat', 'busy.log', 'hiberfil.sys' -and $_.FullName -notmatch 'System Volume Information' }
        foreach ($file in $files) {
            $content = try { (Get-FileHash -LiteralPath $file.FullName).Hash } catch [UnauthorizedAccessException] { "closed, $($file.Length) bytes" }
            $name = "$($part.PartitionNumber) $($file.FullName.Substring($volume.Path.Length))"
            # The folder has a copy of the date, which may be late until somebody opens the file. The file itself knows better.
            $all[$name] = "$content $([IO.File]::GetLastWriteTimeUtc($file.FullName).Ticks)"
            if ($file.Length -le 64KB -and $content -notlike 'closed*') { $script:small[$name] = [IO.File]::ReadAllBytes($file.FullName) }
        }
    }
    $all
}
# all that a PC knows a disk and its partitions by
function Get-Layout([int]$Disk) {
    $d = Get-Disk -Number $Disk
    "$($d.PartitionStyle) $($d.Guid) $($d.Signature), $($d.Size) bytes"
    Get-Partition -DiskNumber $Disk | Sort-Object Offset | ForEach-Object { "$($_.Offset) $($_.Size) $($_.GptType) $($_.MbrType) $($_.Guid) active $($_.IsActive), hidden $($_.IsHidden)" }
}
function Compare-Look($Want, $There, [string]$What, $Small) {
    $wrong = @($Want.Keys | Where-Object { $There[$_] -ne $Want[$_] }) + @($There.Keys | Where-Object { !$Want.ContainsKey($_) })
    if (!$wrong) { return }
    foreach ($name in $wrong | Select-Object -First 5) {
        Write-Host "    $name`n        was $($Want[$name])`n        is  $($There[$name])"
        $was, $is = $Small[$name], $script:small[$name]
        if ($was -and $is) {
            $at = 0; while ($at -lt $was.Length -and $at -lt $is.Length -and $was[$at] -eq $is[$at]) { $at++ }
            $some = { param($b) if ($at -lt $b.Length) { [BitConverter]::ToString($b, $at, [Math]::Min(24, $b.Length - $at)) } else { 'nothing' } }
            Write-Host "        $($was.Length) and $($is.Length) bytes, the same up to $at, then $(& $some $was) and $(& $some $is)"
        }
    }
    throw "${What}: $($wrong.Count) files are not what they were, '$($wrong[0])' among them."
}
function Find-Wim {
    $places = @("$env:SystemRoot\System32\Recovery\Winre.wim") + @(reagentc.exe /info | ForEach-Object { if ($_ -match '(\\\\\?\\GLOBALROOT\S+)') { "$($Matches[1])\Winre.wim" } })
    foreach ($place in $places) { if ([IO.File]::Exists($place)) { return $place } }
    throw 'This PC has no Winre.wim. Name one with -Wim, or the boot.wim of an installation disk of Windows.'
}

# ---- the system

# What bcdboot does. That cannot work here: it wants to load the new store into the registry by the name that the store of the PC has which is running (seen with build 26300, error 183).
function Set-Start([string]$Kind) {
    $files = "${main}:\Windows\Boot"
    if ($Kind -eq 'EFI') { $from, $to, $loader = "$files\EFI", "${start}:\EFI\Microsoft\Boot", 'winload.efi' } else { $from, $to, $loader = "$files\PCAT", "${start}:\Boot", 'winload.exe' }
    New-Item -ItemType Directory $to | Out-Null
    Copy-Item "$from\*" $to -Recurse
    foreach ($more in 'Fonts', 'Resources') { Copy-Item "$files\$more" $to -Recurse }
    if ($Kind -eq 'EFI') {
        # where the firmware looks if nobody has told it about a system
        New-Item -ItemType Directory "${start}:\EFI\Boot" | Out-Null
        Copy-Item "$from\bootmgfw.efi" "${start}:\EFI\Boot\bootx64.efi"
    } else { Copy-Item "$from\bootmgr" "${start}:\bootmgr" }
    $store = "$to\BCD"
    Run bcdedit.exe /createstore $store
    Run bcdedit.exe /store $store /create '{bootmgr}' /d 'Windows Boot Manager'
    Run bcdedit.exe /store $store /set '{bootmgr}' device locate
    if ($Kind -eq 'EFI') { Run bcdedit.exe /store $store /set '{bootmgr}' path '\EFI\Microsoft\Boot\bootmgfw.efi' }
    $said = "$(bcdedit.exe /store $store /create /d 'Furl test' /application osloader)"
    if ($said -notmatch '\{[0-9a-f-]{36}\}') { throw "bcdedit has made no entry: $said" }
    $system = $Matches[0]
    # Partitions by name would be noted as lying within a file on this PC. PCs know theirs by the numbers of disk and partition: Get-Layout looks after these.
    $settings = @{ device = 'locate'; osdevice = 'locate'; path = "\Windows\System32\$loader"; systemroot = '\Windows'; winpe = 'yes'; detecthal = 'yes' }
    foreach ($what in $settings.Keys) { Run bcdedit.exe /store $store /set $system $what $settings[$what] }
    Run bcdedit.exe /store $store /default $system
    Run bcdedit.exe /store $store /displayorder $system
    Run bcdedit.exe /store $store /timeout 0
}
function New-System([string]$Kind, [string]$File, [string]$Image) {
    New-VHD -Path $File -SizeBytes $size -Dynamic | Out-Null
    $n = Attach $File $size -Fresh
    Initialize-Disk -Number $n -PartitionStyle $(if ($Kind -eq 'EFI') { 'GPT' } else { 'MBR' })
    if ($Kind -eq 'EFI') {
        # an ordinary one for now, because Windows formats no other
        $first = New-Partition -DiskNumber $n -Size 200MB
        $first | Format-Volume -FileSystem FAT32 -NewFileSystemLabel START -Confirm:$false | Out-Null
    } else {
        $first = New-Partition -DiskNumber $n -Size 200MB -IsActive
        $first | Format-Volume -FileSystem NTFS -NewFileSystemLabel START -Confirm:$false | Out-Null
    }
    $first | Set-Partition -NewDriveLetter $start
    $second = New-Partition -DiskNumber $n -Size 7GB
    $second | Format-Volume -FileSystem NTFS -NewFileSystemLabel FURLTEST -Confirm:$false | Out-Null
    $second | Set-Partition -NewDriveLetter $main
    # one like that for repairs: nobody sees it, and it is so full that there may be no room for a shadow copy. Behind it a gigabyte belongs to nobody.
    $third = New-Partition -DiskNumber $n -Size 120MB
    $repair = ($third | Format-Volume -FileSystem NTFS -NewFileSystemLabel REPAIR -Confirm:$false).Path
    $noise = [byte[]]::new(90MB); [Random]::new(2).NextBytes($noise); [IO.File]::WriteAllBytes("${repair}full.bin", $noise)

    Run dism.exe /English /Quiet /Apply-Image "/ImageFile:$Image" /Index:1 "/ApplyDir:${main}:\"
    Set-Start $Kind
    Set-Content "${main}:\Windows\System32\winpeshl.ini" "[LaunchApps]`r`n%SYSTEMROOT%\System32\cmd.exe, /c %SYSTEMROOT%\System32\furl-boot.cmd" -Encoding ascii
    Set-Content "${main}:\Windows\System32\furl-boot.cmd" -Encoding ascii @'
@echo off
set log=%SystemDrive%\furl-boot.log
echo started at %time%>%log%
wpeinit>>%log% 2>&1
rem Windows for repairs leaves other disks alone at first
(echo rescan&echo san policy=OnlineAll&echo select disk 1&echo online disk noerr&echo attributes disk clear readonly noerr&echo select partition 1&echo assign letter=P noerr&echo list disk&echo list volume)>%SystemDrive%\furl-boot.txt
diskpart /s %SystemDrive%\furl-boot.txt>>%log% 2>&1
set proof=
for %%d in (C D E F G H I J K L M N O P Q R S T U V W X Y Z) do if exist %%d:\furl-proof.tag set proof=%%d:
echo the disk for the proof is "%proof%">>%log%
if not defined proof goto end
set /p version=<%SystemDrive%\furl-version.txt
>>%proof%\proof.txt echo started as version %version%
%SystemRoot%\System32\furl.exe t %SystemDrive%\files.furl >>%proof%\proof.txt 2>&1
>>%proof%\proof.txt echo furl in there says %errorlevel%
:end
wpeutil shutdown
'@
    # what is on it besides
    Copy-Item $Furl "${main}:\Windows\System32\furl.exe"
    Copy-Item (Join-Path $root 'crates') "${main}:\crates" -Recurse
    Run $Furl a -q "${main}:\files.furl" "${main}:\crates"
    $noise = [byte[]]::new(64MB); [Random]::new(1).NextBytes($noise)
    [IO.File]::WriteAllBytes("${main}:\hiberfil.sys", $noise)
    1..3 | ForEach-Object { [IO.File]::WriteAllBytes("${main}:\gone$_.bin", $noise) }
    Remove-Item "${main}:\gone*.bin" # its clusters are free, but not empty
    Set-Content "${main}:\furl-version.txt" 0 -Encoding ascii
    if ($Kind -eq 'EFI') { $first | Set-Partition -GptType $forEfi } else { $first | Remove-PartitionAccessPath -AccessPath "${start}:\" }
    Detach $File
}
function New-ProofDisk([string]$File) {
    New-VHD -Path $File -SizeBytes 64MB -Dynamic | Out-Null
    $n = Attach $File 64MB -Fresh
    Initialize-Disk -Number $n -PartitionStyle MBR
    $path = (New-Partition -DiskNumber $n -UseMaximumSize | Format-Volume -FileSystem NTFS -NewFileSystemLabel PROOF -Confirm:$false).Path
    Set-Content -LiteralPath "${path}furl-proof.tag" 'here'
    Detach $File
}

# ---- the virtual PC

# what its screen shows, to see why something does not start
function Save-Screen([string]$To) {
    try {
        $all = @{ Namespace = 'root\virtualization\v2' }
        $pc = Get-CimInstance @all -ClassName Msvm_ComputerSystem -Filter "ElementName='$vmName'"
        $now = Get-CimAssociatedInstance -InputObject $pc -ResultClassName Msvm_VirtualSystemSettingData | Where-Object VirtualSystemType -eq 'Microsoft:Hyper-V:System:Realized'
        $what = @{ TargetSystem = $now; WidthPixels = [uint16]800; HeightPixels = [uint16]600 }
        $data = (Get-CimInstance @all -ClassName Msvm_VirtualSystemManagementService | Invoke-CimMethod -MethodName GetVirtualSystemThumbnailImage -Arguments $what).ImageData
        if (!$data) { return } # it has just gone off
        Add-Type -AssemblyName System.Drawing.Common -ErrorAction SilentlyContinue
        $picture = [Drawing.Bitmap]::new(800, 600, [Drawing.Imaging.PixelFormat]::Format16bppRgb565)
        $bits = $picture.LockBits([Drawing.Rectangle]::new(0, 0, 800, 600), 'WriteOnly', $picture.PixelFormat)
        [Runtime.InteropServices.Marshal]::Copy([byte[]]$data, 0, $bits.Scan0, [Math]::Min($data.Count, 800 * 600 * 2))
        $picture.UnlockBits($bits); $picture.Save($To, [Drawing.Imaging.ImageFormat]::Png)
    } catch { if (!$script:noScreen) { Write-Host "    There is no picture of the screen: $_" }; $script:noScreen = $true }
}
function Remove-Pc { Get-VM -Name $vmName -ErrorAction SilentlyContinue | ForEach-Object { if ($_.State -ne 'Off') { Stop-VM -VM $_ -TurnOff -Force -WarningAction SilentlyContinue }; Remove-VM -VM $_ -Force } }
# starts a PC from this disk, waits until it has shut itself down, and returns what it has written
function Start-From([string]$Disk, [string]$Kind, [string]$What) {
    $proof = Join-Path $Work 'proof.vhdx'
    New-ProofDisk $proof
    $vm = New-VM -Name $vmName -Generation $(if ($Kind -eq 'EFI') { 2 } else { 1 }) -MemoryStartupBytes 2GB -NoVHD -Path (Join-Path $Work 'pc')
    Set-VM -VM $vm -StaticMemory -ProcessorCount 2 -AutomaticCheckpointsEnabled $false -CheckpointType Disabled -AutomaticStartAction Nothing
    Get-VMNetworkAdapter -VM $vm | Remove-VMNetworkAdapter
    foreach ($file in $Disk, $proof) { Add-VMHardDiskDrive -VM $vm -Path $file }
    if ($Kind -eq 'EFI') { Set-VMFirmware -VM $vm -FirstBootDevice (Get-VMHardDiskDrive -VM $vm | Where-Object Path -eq $Disk) }
    Start-VM -VM $vm
    $clock = [Diagnostics.Stopwatch]::StartNew()
    # the last picture shows what went wrong, if something does
    while ((Get-VM -Name $vmName).State -ne 'Off') {
        Save-Screen "$Log.png"
        if ($clock.Elapsed.TotalMinutes -gt 5) { throw "${What}: the PC has not come to an end after five minutes, see $Log.png." }
        Start-Sleep 3
    }
    Write-Host "    ${What}: the PC was on for $([Math]::Round($clock.Elapsed.TotalSeconds)) seconds"
    Remove-Pc
    $n = Attach $proof 64MB -ToRead
    $file = "$((Get-Partition -DiskNumber $n | Get-Volume).Path)proof.txt"
    $text = if (Test-Path -LiteralPath $file) { Get-Content -LiteralPath $file -Raw } else { '' }
    Detach $proof; Remove-Item $proof
    if ($text -notmatch 'started as version (\d+)') {
        $n = Attach $Disk $size -ToRead
        $own = "$((Get-Partition -DiskNumber $n | Sort-Object Size | Select-Object -Last 1 | Get-Volume).Path)furl-boot.log"
        if (Test-Path -LiteralPath $own) { Get-Content -LiteralPath $own | Where-Object { $_.Trim() } | ForEach-Object { Write-Host "    $_" } } else { Write-Host '    Windows has not come as far as furl-boot.cmd.' }
        Detach $Disk
        throw "${What}: the PC went off without a proof that it has started, see $Log.png. '$text'"
    }
    [int]$Matches[1]
    Write-Host ($text.Trim() -replace '(?m)^', '    ')
}

Start-Transcript $Log | Out-Null
New-Item -ItemType Directory $Work | Out-Null
$locked = $busy = $null
$clock = [Diagnostics.Stopwatch]::StartNew()
try {
    if (!$Wim) { $Wim = Find-Wim }
    $image = Join-Path $Work 'system.wim'
    [IO.File]::Copy($Wim, $image); [IO.File]::SetAttributes($image, 'Normal')
    foreach ($kind in $Kinds) {
        $source, $archive = (Join-Path $Work "$kind.vhdx"), (Join-Path $Work "$kind.furl")
        New-System $kind $source $image
        if ((Start-From $source $kind "$kind, the original") -ne 0) { throw "$kind, the original: it has started something else." }
        "$kind, the original: a PC starts from it"

        # in use, as far as the PC is concerned that it is attached to
        $n = Attach $source $size
        $part = Get-Partition -DiskNumber $n | Sort-Object Size | Select-Object -Last 1
        $part | Set-Partition -NewDriveLetter $main
        $secret = [byte[]]::new(1MB); [Random]::new(3).NextBytes($secret)
        $locked = [IO.File]::Open("${main}:\locked.dat", 'Create', 'ReadWrite', 'None'); $locked.Write($secret, 0, $secret.Length); $locked.Flush($true)
        $busy = Start-ThreadJob { while ($true) { "$(Get-Date -Format o) somebody is working" | Out-File "$($using:main):\busy.log" -Append; Start-Sleep -Milliseconds 5 } }
        $trees, $contents = @{}, @{}
        foreach ($version in 1, 2) {
            if ($version -eq 2) { Get-ChildItem "${main}:\crates" -Recurse -File -Filter *.toml | ForEach-Object { Add-Content $_.FullName '# changed' } }
            Set-Content "${main}:\furl-version.txt" $version -Encoding ascii
            $trees[$version] = Look $n
            $contents[$version] = $script:small
            $layout = (Get-Layout $n) -join "`n"
            Run $Furl m $archive "${main}:" --disk
        }
        if (Get-CimInstance Win32_ShadowCopy | Where-Object VolumeName -eq (Get-Volume -DriveLetter $main).Path) { throw 'A shadow copy stays behind.' }
        $busy | Stop-Job -PassThru | Remove-Job; $busy = $null; $locked.Close(); $locked = $null
        Detach $source
        Remove-Item $source # from here on there is only the archive

        foreach ($version in 1, 2) {
            $what = "$kind, version $version"
            Run $Furl x $archive -v $version -y -q -o "$Work\$version"
            $disk = (Get-ChildItem "$Work\$version" -Recurse -Filter *.vhdx).FullName
            $n = Attach $disk $size -ToRead
            $kinds = (Get-Partition -DiskNumber $n | Sort-Object Offset | ForEach-Object { "$($_.Type) $([Math]::Round($_.Size / 1MB)) MB" }) -join ', '
            $now = (Get-Layout $n) -join "`n"
            if ($now -ne $layout) { throw "${what}: the disk is not the one that it was.`n$layout`n--- now`n$now" }
            Compare-Look $trees[$version] (Look $n) $what $contents[$version]
            $volume = Get-Partition -DiskNumber $n | Sort-Object Size | Select-Object -Last 1 | Get-Volume
            if ((Get-FileHash -LiteralPath "$($volume.Path)locked.dat").Hash -ne (Get-FileHash -InputStream ([IO.MemoryStream]::new($secret))).Hash) { throw "${what}: the locked file is not what it was." }
            Detach $disk
            if ((Start-From $disk $kind $what) -ne $version) { throw "${what}: it has started another version." }
            # what the PC has not written to is still the same after it has been running
            $n = Attach $disk $size -ToRead
            $of = { param($tree) $own = @{}; $tree.Keys | Where-Object { $_ -match '^\d+ (crates\\|files\.furl)' } | ForEach-Object { $own[$_] = $tree[$_] }; $own }
            Compare-Look (& $of $trees[$version]) (& $of (Look $n)) "$what, after it has been running" $contents[$version]
            Detach $disk
            $closed = @($trees[$version].Values | Where-Object { $_ -like 'closed*' }).Count
            "${what}: all $($trees[$version].Count) files ($closed of them by size and date alone) and the locked one are what they were ($kinds), and a PC starts from it, as version $version"
            Remove-Item "$Work\$version" -Recurse -Force
        }
        Remove-Item $archive
    }
    "Good, after $([Math]::Round($clock.Elapsed.TotalMinutes, 1)) minutes"
} catch {
    "WRONG: $_"
    $_.ScriptStackTrace
    throw
} finally {
    if ($busy) { $busy | Stop-Job -PassThru | Remove-Job }
    if ($locked) { $locked.Close() }
    Remove-Pc
    foreach ($file in @($attached)) { Detach $file }
    Remove-Item $Work -Recurse -Force -ErrorAction SilentlyContinue
    Stop-Transcript | Out-Null
}

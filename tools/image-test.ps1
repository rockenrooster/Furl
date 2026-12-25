# Images of a drive that is in use, from outside and for real: makes a virtual disk with some files, has Furl make two images of it while somebody writes to it and holds a
# file locked, lets Windows mount what comes out, and compares every file. Needs administrator rights, Hyper-V's New-VHD, and half a minute.
#
#   .\tools\image-test.ps1 [-Furl target\quick\furl.exe] [-Work FOLDER] [-Letter X]
#
# Nothing is done to a disk that is not certainly the file that has just been made in the folder: Attach looks at that, and stops everything otherwise. Never change it to
# work with a disk by its number alone.
param([string]$Furl, [string]$Work = (Join-Path ([IO.Path]::GetTempPath()) "furl-image-test-$PID"), [char]$Letter = 'X')
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
if (!$Furl) { $Furl = Join-Path $root 'target\quick\furl.exe' }
$size = 2GB
if (!([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'This needs an elevated PowerShell.' }
if ((Get-Volume).DriveLetter -contains $Letter -or (Test-Path "${Letter}:\")) { throw "There is a drive ${Letter}: already." }

$attached = [Collections.Generic.List[string]]::new()
function Attach([string]$File, [long]$Wanted, [bool]$Fresh) {
    $n = (Mount-DiskImage -ImagePath $File -NoDriveLetter -PassThru | Get-DiskImage).Number
    $attached.Add($File)
    $disk = Get-Disk -Number $n
    $mine = $disk.BusType -eq 'File Backed Virtual' -and $disk.Location -eq $File -and (!$Wanted -or $disk.Size -eq $Wanted) -and (!$Fresh -or $disk.PartitionStyle -eq 'RAW')
    if (!$mine) { throw "Disk $n is not certainly ${File}: $($disk.BusType), $($disk.Location), $($disk.Size) bytes, $($disk.PartitionStyle)." }
    $n
}
function Detach([string]$File) { Dismount-DiskImage -ImagePath $File | Out-Null; [void]$attached.Remove($File) }
function Run { & $Furl @args; if ($LASTEXITCODE) { throw "furl $args failed: $LASTEXITCODE" } }
# name -> checksum and date of everything that nobody writes to
function Look([string]$Drive) {
    $all = @{}
    Get-ChildItem -LiteralPath $Drive -Recurse -File -Force -ErrorAction SilentlyContinue | Where-Object { $_.Name -notin 'locked.dat', 'busy.log', 'hiberfil.sys' -and $_.FullName -notmatch 'System Volume Information' } |
        ForEach-Object { $all[$_.FullName.Substring($Drive.Length)] = "$((Get-FileHash -LiteralPath $_.FullName).Hash) $($_.LastWriteTimeUtc.Ticks)" }
    $all
}

New-Item -ItemType Directory -Force $Work | Out-Null
$locked = $busy = $null
try {
    $source = Join-Path $Work 'source.vhdx'
    New-VHD -Path $source -SizeBytes $size -Dynamic | Out-Null
    $n = Attach $source $size $true
    Initialize-Disk -Number $n -PartitionStyle GPT
    $part = New-Partition -DiskNumber $n -UseMaximumSize
    $part | Format-Volume -FileSystem NTFS -NewFileSystemLabel FURLTEST -Confirm:$false | Out-Null
    $part | Set-Partition -NewDriveLetter $Letter
    $drive = "${Letter}:\"
    Copy-Item (Join-Path $root 'crates') "${drive}crates" -Recurse
    $noise = [byte[]]::new(64MB); [Random]::new(1).NextBytes($noise)
    [IO.File]::WriteAllBytes("${drive}hiberfil.sys", $noise)
    1..3 | ForEach-Object { [IO.File]::WriteAllBytes("${drive}gone$_.bin", $noise) }
    Remove-Item "${drive}gone*.bin" # its clusters are free, but not empty
    $secret = $noise[0..(1MB - 1)]
    $locked = [IO.File]::Open("${drive}locked.dat", 'Create', 'ReadWrite', 'None'); $locked.Write($secret, 0, $secret.Length); $locked.Flush($true)
    $busy = Start-ThreadJob { while ($true) { "$(Get-Date -Format o) somebody is working" | Out-File "$($using:drive)busy.log" -Append; Start-Sleep -Milliseconds 5 } }

    $archive = Join-Path $Work 'drive.furl'; $trees = @{}
    foreach ($version in 1, 2) {
        if ($version -eq 2) { Get-ChildItem "${drive}crates" -Recurse -File -Filter *.toml | ForEach-Object { Add-Content $_.FullName '# changed' } }
        $trees[$version] = Look $drive
        Run m $archive "${Letter}:"
    }
    if ((Get-Item $archive).Length -gt 40MB) { throw "The archive has $((Get-Item $archive).Length) bytes: free space or the hibernation file must be in there." }
    if (Get-CimInstance Win32_ShadowCopy | Where-Object VolumeName -eq (Get-Volume -DriveLetter $Letter).Path) { throw 'A shadow copy stays behind.' }
    $busy | Stop-Job -PassThru | Remove-Job; $busy = $null; $locked.Close(); $locked = $null
    Detach $source
    foreach ($version in 1, 2) {
        Run x $archive -v $version -y -q -o "$Work\$version"
        $disk = (Get-ChildItem "$Work\$version" -Recurse -Filter *.vhdx).FullName
        $volume = Get-Partition -DiskNumber (Attach $disk 0 $false) | Where-Object Type -eq 'Basic' | Get-Volume
        $there = Look $volume.Path; $want = $trees[$version]
        $wrong = @($want.Keys | Where-Object { $there[$_] -ne $want[$_] }) + @($there.Keys | Where-Object { !$want.ContainsKey($_) })
        if ($wrong) { throw "Version ${version}: $($wrong.Count) files are not what they were, $($wrong[0]) among them." }
        if ((Get-FileHash -LiteralPath "$($volume.Path)locked.dat").Hash -ne (Get-FileHash -InputStream ([IO.MemoryStream]::new($secret))).Hash) { throw 'The locked file is not what it was.' }
        $health = Repair-Volume -Path $volume.Path -Scan
        if ("$health" -ne 'NoErrorsFound') { throw "Windows finds errors in the file system: $health" }
        "version ${version}: all $($want.Count) files and the locked one are what they were, and the file system has no errors"
        Detach $disk
    }
} finally {
    if ($busy) { $busy | Stop-Job -PassThru | Remove-Job }
    if ($locked) { $locked.Close() }
    foreach ($file in @($attached)) { Detach $file }
    Remove-Item $Work -Recurse -Force -ErrorAction SilentlyContinue
}

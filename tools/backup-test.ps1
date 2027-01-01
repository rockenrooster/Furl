# Tries Furl Backup with a real Windows: both services, who may do what, backups of files and of a whole drive, a server, a shared folder, crashes, a restart, and taking it all away again. In a virtual PC,
# see virtual-pc.ps1, because it changes Windows. Needs an elevated PowerShell 7, Hyper-V and 15 GB. Takes about 15 minutes.
#
#   tools\backup-test.ps1 -Iso WINDOWS.iso -Programs target\quick
#
# Programs: a folder with FurlBackup.exe and furl.exe. Base: where the disk with the finished Windows stays. Log: for pictures of the screen.
param([Parameter(Mandatory)][string]$Iso, [int]$Index = 1, [Parameter(Mandatory)][string]$Programs, [string]$Base = "$env:TEMP\furl-vm", [string]$Work = "$env:TEMP\furl-backup-test", [string]$Log = $Work)
. "$PSScriptRoot\virtual-pc.ps1"
Assert-HyperV

# ---- what runs in there

$tools = {
    $ErrorActionPreference = 'Stop'
    $script:wrong = 0
    function Say([bool]$Good, [string]$What) { if ($Good) { "  ok      $What" } else { $script:wrong++; "  WRONG   $What" } }
    $app = 'C:\Program Files\Furl Backup\FurlBackup.exe'
    # Sends one message to the service, in the name of whoever is here or of somebody else.
    function Ask($What, [pscredential]$As) {
        $id = [guid]::NewGuid().ToString('N'); $in, $out = "C:\Users\Public\$id.in", "C:\Users\Public\$id.out"
        [IO.File]::WriteAllText($in, ($What | ConvertTo-Json -Depth 9 -Compress))
        $how = @{ FilePath = $app; ArgumentList = '--ask'; RedirectStandardInput = $in; RedirectStandardOutput = $out; Wait = $true; PassThru = $true; WorkingDirectory = 'C:\Users\Public' }
        if ($As) { $how.Credential = $As }
        $p = Start-Process @how
        $text = [IO.File]::ReadAllText($out); Remove-Item $in, $out -ErrorAction SilentlyContinue
        if ($text) { $text | ConvertFrom-Json } else { "no answer, $($p.ExitCode)" }
    }
    function Act($What, [pscredential]$As) { Ask @{ act = $What } $As }
    function Look([pscredential]$As) { Ask @{ look = $true } $As }
    function Wait-For([int]$Seconds, [scriptblock]$What) {
        for ($w = [Diagnostics.Stopwatch]::StartNew(); $w.Elapsed.TotalSeconds -lt $Seconds; Start-Sleep -Milliseconds 500) { if (& $What) { return $true } }
        $false
    }
    function Get-Backup([int]$Id) { (Look).backups | Where-Object { $_.profile.id -eq $Id } }
    # Until it has gone well that many times; says what is wrong otherwise.
    function Save-Now([int]$Id, [int]$Seconds = 120) {
        $before = (Get-Backup $Id).lastGood
        Act @{ do = 'back up'; id = $Id } | Out-Null
        if (Wait-For $Seconds { $x = Get-Backup $Id; $x.state -eq 'good' -and $x.lastGood -ne $before }) { 'good' } else { Get-Backup $Id | ConvertTo-Json -Depth 9 -Compress }
    }
    function New-Profile([string]$Name, $To, [string[]]$Files, [string[]]$Drives) {
        $p = @{ id = 0; owner = '0' * 32; name = $Name; file = $Name; to = $To; often = @{ hours = 1000 }; keep = $null; exclude = @(); cpu = 'normal'; disk = 'normal'; mostMB = 0; paused = $false }
        if ($Drives) { $p.drives = $Drives } else { $p.files = $Files }
        @{ do = 'set'; profile = $p }
    }
    $anna = [pscredential]::new("$env:COMPUTERNAME\Anna", (ConvertTo-SecureString 'Anna-test-1' -AsPlainText -Force))
}
$install = {
    Initialize-Disk -Number 1 -PartitionStyle GPT -PassThru | New-Partition -UseMaximumSize -DriveLetter E | Format-Volume -FileSystem NTFS -NewFileSystemLabel Backups | Out-Null
    New-LocalUser Anna -Password $anna.Password | Out-Null; Add-LocalGroupMember Users Anna
    New-Item -ItemType Directory 'C:\Work\deep' | Out-Null
    1..50 | ForEach-Object { [IO.File]::WriteAllText("C:\Work\deep\$_.txt", "file $_ " * 500) }

    'both services'
    New-Item -ItemType Directory 'C:\Program Files\Furl Backup' | Out-Null; Move-Item C:\furl\* 'C:\Program Files\Furl Backup'
    # somebody was there first
    Start-Process cmd.exe '/c md "C:\ProgramData\Furl Backup"' -Credential $anna -Wait -WorkingDirectory C:\Users\Public
    $p = Start-Process $app '--install' -Wait -PassThru
    Say ($p.ExitCode -ne 0) 'a folder for the settings that Anna has made is not used'
    Remove-Item 'C:\ProgramData\Furl Backup'
    $p = Start-Process $app '--install' -Wait -PassThru
    Say ($p.ExitCode -eq 0 -and (Get-Service FurlBackup).Status -eq 'Running') "installed ($($p.ExitCode)), and the first one runs"
    $one, $two = 'FurlBackup', 'FurlBackupServer' | ForEach-Object { Get-CimInstance Win32_Service -Filter "Name='$_'" }
    Say ($one.StartName -eq 'LocalSystem' -and $one.StartMode -eq 'Auto' -and $one.PathName -eq "`"$app`" --service") "it is the system: $($one.StartName), $($one.PathName)"
    Say ($two.StartName -eq 'NT SERVICE\FurlBackupServer' -and $two.State -eq 'Stopped' -and $two.StartMode -eq 'Manual') "the other one has an account of its own, and waits: $($two.StartName), $($two.State)"
    $who = (Get-Acl 'C:\ProgramData\Furl Backup').Access.IdentityReference.Value | Sort-Object -Unique
    Say (($who -join ',') -eq 'BUILTIN\Administrators,NT AUTHORITY\SYSTEM') "who gets at the settings: $($who -join ', ')"

    'who may do what'
    $view = Look
    Say ($view.mayChange -and $view.pc -eq $env:COMPUTERNAME -and !$view.problem) "an administrator may change something $($view.problem)"
    $c, $e = $view.drives | Where-Object root -in 'C:\', 'E:\'
    Say ($c.isSystem -and $c.asImage -and $e.label -eq 'Backups' -and !$e.isSystem) 'the drives are right'
    $view = Look $anna
    Say ($view.pc -eq $env:COMPUTERNAME -and !$view.mayChange) "Anna may look, and no more: $($view.mayChange)"
    $files = New-Profile 'Work' @{ folder = 'E:\Backups' } 'C:\Work'
    Say ("$((Act $files $anna).no)" -like '*administrators*') 'she cannot make a backup of whatever she wants'
    foreach ($x in @{ do = 'invite' }, @{ do = 'remove'; id = 1 }, @{ do = 'keep for others'; folder = 'E:\x' }, @{ do = 'find servers' }) { Say ("$((Act $x $anna).no)" -like '*administrators*') "nor: $($x.do)" }
    Say ((Act $files) -eq 'done') 'an administrator can'
    Say (@(Look $anna).backups.Count -eq 1) 'and she sees it'

    'files, one of them in use'
    $open = [IO.File]::Open('C:\Work\open.txt', 'Create', 'ReadWrite', 'None'); $open.Write([byte[]](1..200), 0, 200); $open.Flush($true)
    Say (($x = Save-Now 1) -eq 'good') "a backup: $x"
    $open.Close()
    $x = Get-Backup 1
    Say ($x.unread -eq 0 -and $x.versions -eq 1 -and $x.archive -eq "E:\Backups\$env:COMPUTERNAME\Work.furl") "nothing was left out: $($x.unread), $($x.archive)"
    & 'C:\Program Files\Furl Backup\furl.exe' x $x.archive -o C:\out -q
    $same = @(Get-ChildItem C:\Work -Recurse -File | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash ($_.FullName -replace '^C:\\', 'C:\out\')).Hash }).Count
    Say ($LASTEXITCODE -eq 0 -and $same -eq 0) "all of it comes out again, $same files are different"
    Say ((Act @{ do = 'back up'; id = 1 } $anna) -eq 'done') 'Anna can start a backup that is there'

    'the other service keeps backups'
    Say ((Act @{ do = 'keep for others'; folder = 'E:\' }) -eq 'done') 'it starts'
    $keeps = (Look).keeps
    Say ($keeps.folder -eq 'E:\Furl Backups' -and !$keeps.problem -and $keeps.free -gt 0) "in $($keeps.folder) $($keeps.problem)"
    $two = Get-CimInstance Win32_Service -Filter "Name='FurlBackupServer'"
    $owner = Invoke-CimMethod (Get-CimInstance Win32_Process -Filter "ProcessId=$($two.ProcessId)") -MethodName GetOwner
    Say ($owner.User -eq 'FurlBackupServer') "as $($owner.Domain)\$($owner.User)"
    $rules = @(Get-NetFirewallRule -DisplayName 'Furl Backup Server')
    Say ($rules.Count -eq 2 -and !($rules | Where-Object { "$($_.Profile)" -match 'Public|Any' })) "the firewall lets it in: $($rules.Count) rules, $($rules.Profile -join '; ')"
    Say (@(Get-NetTCPConnection -State Listen -LocalPort 47820 -ErrorAction SilentlyContinue).OwningProcess -eq $two.ProcessId) 'it listens'
    Act @{ do = 'invite' } | Out-Null
    $code = (Look).keeps.code[0]
    Say ($code.Length -eq 9 -and !(Look $anna).keeps.code) 'there is a code, and Anna does not see it'
    Say ((Act @{ do = 'connect'; address = '127.0.0.1'; code = $code }) -eq 'done') 'this PC is connected to itself'
    $print = (Look).servers[0].fingerprint
    Say ((Act (New-Profile 'There' @{ server = $print; name = 'Attic' } 'C:\Work')) -eq 'done') 'a backup to the server'
    Say (($x = Save-Now 2) -eq 'good') "goes well: $x"
    $there = "E:\Furl Backups\$env:COMPUTERNAME\There.furl"
    & 'C:\Program Files\Furl Backup\furl.exe' t $there -q
    Say ($LASTEXITCODE -eq 0) 'and what is there is good'
    Say (Wait-For 90 { (Look).keeps.tested }) "the server has tested it: $((Look).keeps.tested -join ', ')"
    Say (Wait-For 30 { (Look).servers[0].free }) "this PC knows how much room there is: $((Look).servers[0].free)"

    'a folder that another PC shares'
    New-Item -ItemType Directory E:\Shared | Out-Null
    $rights = Get-Acl E:\Shared; $rights.SetAccessRuleProtection($true, $false); $rights.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new('Anna', 'Modify', 'ContainerInherit,ObjectInherit', 'None', 'Allow')); Set-Acl E:\Shared $rights
    New-SmbShare Shared E:\Shared -ChangeAccess Anna | Out-Null
    $to, $x = '\\127.0.0.1\Shared', (New-Profile 'Share' @{ folder = '\\127.0.0.1\Shared' } 'C:\Work')
    Say ((Act $x).signIn -eq '127.0.0.1') 'it asks for a password'
    Say ((Act @{ do = 'sign in'; folder = $to; user = 'Anna'; password = 'wrong' }).no -like '*wrong*') 'not with a wrong one'
    $done = Act @{ do = 'sign in'; folder = $to; user = 'Anna'; password = 'Anna-test-1' }
    Say ($done -eq 'done') "but with the right one $($done.no)"
    Say ((Act $x) -eq 'done') 'then it takes the backup'
    Say (($x = Save-Now 3) -eq 'good') "which goes well: $x"
    Say (!(Select-String -Path 'C:\ProgramData\Furl Backup\*' -Pattern 'Anna-test-1' -Quiet)) 'and the password is in no file'

    'the whole drive'
    Say ((Act (New-Profile 'Drive' @{ folder = 'E:\Backups' } $null 'C:\')) -eq 'done') 'a backup of C:'
    Say (($x = Save-Now 4 1500) -eq 'good') "goes well, $([math]::Round((Get-Backup 4).size / 1GB, 1)) GB: $x"

    'a message'
    Act @{ do = 'set rule'; keep = @(0, 7, 4, 12, 0); limit = 1 } | Out-Null
    [IO.File]::WriteAllText('C:\Work\new.txt', 'new'); Act @{ do = 'back up'; id = 2 } | Out-Null
    $told = Wait-For 150 { Get-CimInstance Win32_Process -Filter "Name='FurlBackup.exe'" | Where-Object CommandLine -like '*--tell*' }
    $who = Get-CimInstance Win32_Process -Filter "Name='FurlBackup.exe'" | Where-Object CommandLine -like '*--tell*' | Select-Object -First 1 | ForEach-Object { "$((Invoke-CimMethod $_ -MethodName GetOwner).User), $($_.CommandLine)" }
    Say ($told -and $who -like 'Furl, *') "comes to whoever is signed in: $who"
    "$script:wrong"
}
$crash = {
    'crashes'
    Act @{ do = 'set rule'; keep = @(0, 7, 4, 12, 0); limit = 0 } | Out-Null
    $server = (Get-CimInstance Win32_Service -Filter "Name='FurlBackupServer'").ProcessId
    Stop-Process -Id $server -Force
    Say (Wait-For 120 { $now = (Get-CimInstance Win32_Service -Filter "Name='FurlBackupServer'").ProcessId; $now -and $now -ne $server -and (Look).keeps.pcs.Count -eq 1 }) 'the server is started again'
    Stop-Process -Id (Get-CimInstance Win32_Service -Filter "Name='FurlBackup'").ProcessId -Force
    Say (Wait-For 150 { "$((Look).pc)" -eq $env:COMPUTERNAME }) 'and so is the other one'
    "$script:wrong"
}
$after = {
    'after a restart of Windows'
    Say (Wait-For 400 { "$((Look).pc)" -eq $env:COMPUTERNAME }) 'the service is there by itself'
    Say (Wait-For 150 { (Look).keeps.pcs.Count -eq 1 }) 'and the server as well'
    $all = (Look).backups
    Say ($all.Count -eq 4 -and !($all | Where-Object { !$_.lastGood })) "it knows all $($all.Count) backups"
    foreach ($id in 1, 2, 3) { Say (($x = Save-Now $id) -eq 'good') "another version of $($all[$id - 1].profile.name): $x" }

    'taken away again'
    $p = Start-Process $app '--stop' -Wait -PassThru
    Say ($p.ExitCode -eq 0 -and !(Get-Process FurlBackup -ErrorAction SilentlyContinue)) "both stop ($($p.ExitCode))"
    $p = Start-Process $app '--install' -Wait -PassThru
    Say ($p.ExitCode -eq 0 -and (Wait-For 150 { (Look).keeps.pcs.Count -eq 1 })) 'and go on as if for an update'
    $p = Start-Process $app '--remove' -Wait -PassThru
    Say ($p.ExitCode -eq 0 -and !(Get-Service FurlBackup* -ErrorAction SilentlyContinue)) "no service is left ($($p.ExitCode))"
    Say (!(Get-NetFirewallRule -DisplayName 'Furl Backup Server' -ErrorAction SilentlyContinue)) 'nor anything in the firewall'
    Say ((Test-Path "E:\Furl Backups\$env:COMPUTERNAME\There.furl") -and (Test-Path 'C:\ProgramData\Furl Backup\profiles.json')) 'backups and settings stay'
    $events = @(Get-WinEvent -FilterHashtable @{ LogName = 'Application'; Id = 1000, 1001 } -ErrorAction SilentlyContinue | Where-Object Message -like '*FurlBackup*').Count
    Say ($events -eq 0) "nothing has crashed by itself: $events"
    "$script:wrong"
}

# ---- out here

$wrong, $clock = 0, [Diagnostics.Stopwatch]::StartNew()
function Invoke-There([scriptblock]$What) {
    Invoke-Command -Session $script:there { Set-ExecutionPolicy -Scope Process Bypass -Force }
    $last = ''
    Invoke-Command -Session $script:there ([scriptblock]::Create("$tools`n$What")) | ForEach-Object { if ($last) { Write-Host $last }; $last = "$_" }
    if ($last -notmatch '^\d+$') { throw "It broke off: $last" }
    $script:wrong += [int]$last
}
New-Item -ItemType Directory -Force $Work, $Log | Out-Null
$disk, $second = "$Work\backup-$PID.vhdx", "$Work\backup-$PID-2.vhdx"
try {
    $from = Get-Base $Iso $Index $Base $Log
    New-Disk $disk $from
    New-VHD -Path $second -SizeBytes 64GB -Dynamic | Out-Null # an empty file
    New-Pc "furl-backup-$PID" $disk $Work
    Add-VMHardDiskDrive -VM $script:pc -Path $second
    Start-VM -VM $script:pc
    Wait-There
    Invoke-Command -Session $script:there { New-Item -ItemType Directory C:\furl | Out-Null }
    foreach ($name in 'FurlBackup.exe', 'furl.exe') { Copy-Item "$Programs\$name" C:\furl -ToSession $script:there }
    Invoke-There $install
    Save-Screen "$Log\message.png"
    Invoke-There $crash
    Restart-There
    Invoke-There $after
} catch {
    try { Save-Screen "$Log\when it broke off.png" } catch { }
    Write-Host "  WRONG   $_"; $wrong++
} finally {
    Remove-Pc
    Remove-Item -LiteralPath $disk, $second -Force -ErrorAction SilentlyContinue
}
"$(if ($wrong) { "WRONG, $wrong" } else { 'Good' }), after $([math]::Round($clock.Elapsed.TotalMinutes, 1)) minutes."
exit [int][bool]$wrong

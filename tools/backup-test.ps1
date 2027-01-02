# Tries Furl Backup with a real Windows: both services, who may do what, backups of files and of a whole drive, a server, a shared folder, crashes, a restart, and taking it all away again. In a virtual PC,
# see virtual-pc.ps1, because it changes Windows, and a second one that shares a folder. Needs an elevated PowerShell 7, Hyper-V, 8 GB of memory and 15 GB on the disk. Takes about 25 minutes.
#
#   tools\backup-test.ps1 -Iso WINDOWS.iso -Programs target\quick [-Setup dist\Furl-Setup.exe -Before Furl-Setup-1.7.2.exe]
#
# Programs: a folder with FurlBackup.exe and furl.exe. Setup: also tries the installer, first as an update of the one in Before. Base: where the disk with the finished Windows stays. Log: for pictures of the screen.
param([Parameter(Mandatory)][string]$Iso, [int]$Index = 1, [Parameter(Mandatory)][string]$Programs, [string]$Setup, [string]$Before, [string]$Base = "$env:TEMP\furl-vm", [string]$Work = "$env:TEMP\furl-backup-test", [string]$Log = $Work)
. "$PSScriptRoot\virtual-pc.ps1"
Assert-HyperV

# ---- what runs in there

. "$PSScriptRoot\backup-tools.ps1"
$prepare = {
    Initialize-Disk -Number 1 -PartitionStyle GPT -PassThru | New-Partition -UseMaximumSize -DriveLetter E | Format-Volume -FileSystem NTFS -NewFileSystemLabel Backups | Out-Null
    New-LocalUser Anna -Password (ConvertTo-SecureString 'Anna-test-1' -AsPlainText -Force) | Out-Null; Add-LocalGroupMember Users Anna
    New-Item -ItemType Directory 'C:\Work\deep' | Out-Null
    1..50 | ForEach-Object { [IO.File]::WriteAllText("C:\Work\deep\$_.txt", "file $_ " * 500) }
    New-Item -ItemType Junction C:\Work\away -Target C:\Windows\Web | Out-Null
    Get-NetAdapter | New-NetIPAddress -IPAddress 10.99.0.1 -PrefixLength 24 | Out-Null
    Add-Content C:\Windows\System32\drivers\etc\hosts "`r`n10.99.0.2 FURLNAS"
    New-Item -ItemType Directory 'C:\Program Files\Furl Backup' | Out-Null; Copy-Item C:\furl\* 'C:\Program Files\Furl Backup'
    "$script:wrong"
}
# These run as Anna, who has no rights but those of everybody.
$annaIsFirst = {
    $me = [Security.Principal.WindowsIdentity]::GetCurrent()
    Say ($me.Name -like '*\Anna' -and !([Security.Principal.WindowsPrincipal]$me).IsInRole('Administrators') -and $me.Groups.Value -contains 'S-1-5-4') "this is $($me.Name), who sits at this PC"
    New-Item -ItemType Directory 'C:\ProgramData\Furl Backup', "E:\Anna first\$env:COMPUTERNAME", 'E:\Anna first\Furl Backups' | Out-Null
    "$script:wrong"
}
# The other PC. It has the same name from the start, so it gets another one.
$share = {
    New-LocalUser Otto -Password (ConvertTo-SecureString 'Otto-test-1' -AsPlainText -Force) | Out-Null
    New-Item -ItemType Directory C:\Shared | Out-Null; icacls.exe C:\Shared /grant 'Otto:(OI)(CI)M' | Out-Null
    New-SmbShare Shared C:\Shared -ChangeAccess Otto | Out-Null
    Get-NetFirewallRule -Group '@FirewallAPI.dll,-28502' | Set-NetFirewallRule -Enabled True -Profile Any
    Get-NetAdapter | New-NetIPAddress -IPAddress 10.99.0.2 -PrefixLength 24 | Out-Null
    Rename-Computer FURLNAS -WarningAction SilentlyContinue
    "$script:wrong"
}
$asAnna = {
    'what Anna may do, who is no administrator'
    $view = Look
    Say ($view.pc -eq $env:COMPUTERNAME -and $view.mayChange -eq $false) "she may look, and no more: $(if ($view -is [string]) { $view } else { $view.mayChange })"
    Say (@($view.backups).Count -eq 1) 'she sees the backup'
    $x = $view.backups[0]
    Say ($x.profile.owner -eq '0' * 32) 'but not the number that marks its archive'
    Say ($x.unfollowed -eq 1 -and !$x.links) 'how many links were not followed, but not which'
    Say ("$((Act @{ do = 'stop'; id = 1 }).no)" -like '*set up this backup*') 'she cannot stop it'
    Say ("$((Act (New-Profile 'Hers' @{ folder = 'E:\Backups' } 'C:\Users')).no)" -like '*administrators*') 'she cannot make one of whatever she wants'
    foreach ($x in @{ do = 'invite' }, @{ do = 'remove'; id = 1 }, @{ do = 'keep for others'; folder = 'E:\x' }, @{ do = 'find servers' }, @{ do = 'sign in'; folder = '\\x\y'; user = 'a'; password = 'b' }) { Say ("$((Act $x).no)" -like '*administrators*') "nor: $($x.do)" }
    $p = Start-Process $app '--pause', '1', 'on' -Wait -PassThru
    Say ($p.ExitCode -eq 3 -and !(Get-Backup 1).profile.paused) "nor pause one without the rights for that: $($p.ExitCode)"
    Say ((Act @{ do = 'back up'; id = 1 }) -eq 'done') 'but she can start one that is there'
    Say ($view.keeps -and !$view.keeps.code) "there is a code for another PC, and she doesn't see it"
    Say ("$((Ask @{ read = 1 }).no)" -like '*can open it*') 'nor does the service read a backup for her that somebody else has set up'
    $read = try { Get-Content 'C:\ProgramData\Furl Backup\profiles.json' -ErrorAction Stop; 'she can' } catch { 'no' }
    Say ($read -eq 'no') "nor can she read the settings: $read"
    $write = try { [IO.File]::WriteAllText('C:\Program Files\Furl Backup\FurlBackup.exe', 'x'); 'she can' } catch { 'no' }
    Say ($write -eq 'no') "or write over the program: $write"
    # on a drive like this, Windows lets everybody change everything otherwise
    [IO.File]::WriteAllText('E:\hers.txt', 'x')
    foreach ($folder in "E:\Backups\$env:COMPUTERNAME", 'E:\Furl Backups') {
        $could = foreach ($try in { Get-ChildItem $folder }, { [IO.File]::ReadAllBytes("$folder\Work.furl") }, { [IO.File]::WriteAllText("$folder\x", 'x') }, { Remove-Item "$folder\Work.furl" }, { Rename-Item $folder gone }, { icacls.exe $folder /grant 'Anna:F' | Out-Null; if ($LASTEXITCODE) { throw } }) {
            try { & $try | Out-Null; "$try".Trim() } catch { }
        }
        Say (!$could) "she can't read or change anything in ${folder}: $($could -join '; ')"
    }
    # the pipe of the other service has the same rules
    $pipe = [IO.Pipes.NamedPipeClientStream]::new('.', 'FurlBackupServer', 'InOut'); $pipe.Connect(5000)
    $text = [Text.Encoding]::UTF8.GetBytes('{"act":{"do":"invite"}}'); $pipe.Write([BitConverter]::GetBytes($text.Length), 0, 4); $pipe.Write($text, 0, $text.Length)
    $answer = [IO.StreamReader]::new($pipe).ReadToEnd(); $pipe.Dispose()
    Say ($answer -like '*administrators*') "nor ask the other service directly: $($answer.Trim([char[]](0..31)))"
    "$script:wrong"
}
$services = {
    'both services'
    $p = Start-Process $app '--install' -Wait -PassThru
    Say ($p.ExitCode -ne 0) 'a folder for the settings that Anna has made is not used'
    Remove-Item 'C:\ProgramData\Furl Backup'
    New-Item -ItemType Directory E:\Open | Out-Null; Copy-Item $app E:\Open
    $p = Start-Process E:\Open\FurlBackup.exe '--install' -Wait -PassThru
    Say ($p.ExitCode -eq 0x20000001 -and !(Get-Service FurlBackup -ErrorAction SilentlyContinue)) "nor a program that everybody can change: $('{0:X}' -f $p.ExitCode)"
    $p = Start-Process $app '--install' -Wait -PassThru
    Say ($p.ExitCode -eq 0 -and (Get-Service FurlBackup).Status -eq 'Running') "installed ($($p.ExitCode)), and the first one runs"
    $one, $two = 'FurlBackup', 'FurlBackupServer' | ForEach-Object { Get-CimInstance Win32_Service -Filter "Name='$_'" }
    Say ($one.StartName -eq 'LocalSystem' -and $one.StartMode -eq 'Auto' -and $one.PathName -eq "`"$app`" --service") "it is the system: $($one.StartName), $($one.PathName)"
    Say ($two.StartName -eq 'NT SERVICE\FurlBackupServer' -and $two.State -eq 'Stopped' -and $two.StartMode -eq 'Manual') "the other one has an account of its own, and waits: $($two.StartName), $($two.State)"
    $who = (Get-Acl 'C:\ProgramData\Furl Backup').Access.IdentityReference.Value | Sort-Object -Unique
    Say (($who -join ',') -eq 'BUILTIN\Administrators,NT AUTHORITY\SYSTEM') "who gets at the settings: $($who -join ', ')"

    'the icon beside the clock'
    Say ((Get-Run) -eq "`"$app`" --tray") "Windows starts it when somebody signs in: $(Get-Run)"
    Say (Wait-For 120 { Get-Icon }) 'it is there without signing in again'
    $icon = @(Get-Icon); $owner = Invoke-CimMethod $icon[0] -MethodName GetOwner
    Say ($icon.Count -eq 1 -and $owner.User -eq 'Furl' -and $icon[0].SessionId -ne 0 -and $icon[0].Priority -eq 4) "once, for whoever is signed in, and in nobody's way: $($icon.Count), $($owner.User), priority $($icon[0].Priority)"

    'who may do what'
    $view = Look
    Say ((Start-Process $app '--pause', '7', 'on' -Wait -PassThru).ExitCode -eq 3 -and (Start-Process $app '--pause', '1', 'maybe' -Wait -PassThru).ExitCode -eq 1) 'nothing is paused that is not there, or with other words'
    Say ($view.mayChange -and $view.pc -eq $env:COMPUTERNAME -and !$view.problem) "an administrator may change something $($view.problem)"
    $c, $e = $view.drives | Where-Object root -in 'C:\', 'E:\'
    Say ($c.isSystem -and $c.asImage -and $e.label -eq 'Backups' -and !$e.isSystem) 'the drives are right'
    $files = New-Profile 'Work' @{ folder = 'E:\Backups' } 'C:\Work'
    $x = Act $files; Say ($x -eq 'done') "an administrator can make a backup $($x.no)$(if ($x -is [string]) { $x })"

    foreach ($on in 'on', 'off') {
        $p = Start-Process $app '--pause', '1', $on -Wait -PassThru
        Say ($p.ExitCode -eq 0 -and (Get-Backup 1).profile.paused -eq ($on -eq 'on')) "as the icon does it, paused is $on"
    }

    'files, one of them in use'
    $open = [IO.File]::Open('C:\Work\open.txt', 'Create', 'ReadWrite', 'None'); $open.Write([byte[]](1..200), 0, 200); $open.Flush($true)
    Say (($x = Save-Now 1) -eq 'good') "a backup: $x"
    $open.Close()
    $x = Get-Backup 1
    Say ($x.unread -eq 0 -and $x.versions -eq 1 -and $x.archive -eq "E:\Backups\$env:COMPUTERNAME\Work.furl") "nothing was left out: $($x.unread), $($x.archive)"
    & 'C:\Program Files\Furl Backup\furl.exe' x $x.archive -o C:\out -q
    $same = @(Get-ChildItem C:\Work, C:\Work\deep -File | Where-Object { (Get-FileHash $_.FullName).Hash -ne (Get-FileHash ($_.FullName -replace '^C:\\', 'C:\out\')).Hash }).Count
    Say ($LASTEXITCODE -eq 0 -and $same -eq 0) "all of it comes out again, $same files are different"
    Say ($x.unfollowed -eq 1 -and "$($x.links[0])" -eq 'C:\Work\away C:\Windows\Web') "a link that leads out is not followed, and that is said: $($x.links[0])"

    $folder = "E:\Backups\$env:COMPUTERNAME"; $acl = Get-Acl $folder
    $me = [Security.Principal.WindowsIdentity]::GetCurrent().Name
    $rules = @($acl.Access | ForEach-Object { "$($_.IdentityReference) $($_.FileSystemRights)" } | Sort-Object)
    Say ($acl.Owner -eq 'BUILTIN\Administrators' -and $rules.Count -eq 3 -and $rules -contains "$me ReadAndExecute, Synchronize") "who gets at the backups: $($rules -join '; ')"

    'rights that got lost, and folders that somebody has made first'
    icacls.exe $folder /reset /T | Out-Null # as if all of it was copied to another drive
    $x = Save-Now 1; $acl = Get-Acl $folder
    Say ($x -eq 'good' -and $acl.AreAccessRulesProtected -and $acl.Access.Count -eq 3) "the folder is locked again: $x, $($acl.Access.Count) rules"
    icacls.exe $folder /grant 'Anna:(OI)(CI)RX' | Out-Null
    $x = Save-Now 1
    Say ($x -eq 'good' -and (Get-Acl $folder).Access.Count -eq 4) "but what an administrator allows stays: $x"
    icacls.exe $folder /remove Anna | Out-Null
    # a folder that is called like this PC, and somebody has his files in it
    New-Item -ItemType Directory "E:\Files\$env:COMPUTERNAME" | Out-Null; [IO.File]::WriteAllText("E:\Files\$env:COMPUTERNAME\letter.txt", 'x')
    $before = (Get-Acl "E:\Files\$env:COMPUTERNAME").Sddl
    Act (New-Profile 'Among files' @{ folder = 'E:\Files' } 'C:\Work') | Out-Null; $id = Get-Number 'Among files'
    Act @{ do = 'back up'; id = $id } | Out-Null
    Say (Wait-For 60 { "$((Get-Backup $id).state.why)" -like '*has other files in it*' }) "no folder with other files is locked: $((Get-Backup $id).state.why)"
    Say ((Get-Acl "E:\Files\$env:COMPUTERNAME").Sddl -eq $before) 'and everybody can still change them'
    Act @{ do = 'remove'; id = $id } | Out-Null; Remove-Item E:\Files -Recurse
    # as if she had put it there herself, before the folder was locked
    icacls.exe "$folder\Work.furl" /setowner Anna | Out-Null
    Act @{ do = 'back up'; id = 1 } | Out-Null
    Say (Wait-For 60 { "$((Get-Backup 1).state.why)" -like '*put this archive there*' }) "nothing is added to an archive that is hers: $((Get-Backup 1).state.why)"
    icacls.exe "$folder\Work.furl" /setowner Administrators | Out-Null
    $x = Save-Now 1
    Say ($x -eq 'good') "and it goes on as soon as it's an administrator's again: $x"
    $before = (Get-Acl "E:\Anna first\$env:COMPUTERNAME").Sddl
    Act (New-Profile 'First' @{ folder = 'E:\Anna first' } 'C:\Work') | Out-Null; $id = Get-Number 'First'
    Act @{ do = 'back up'; id = $id } | Out-Null
    Say (Wait-For 60 { "$((Get-Backup $id).state.why)" -like '*made by an administrator*' }) "Anna's folder is not used: $((Get-Backup $id).state.why)"
    Say ((Get-Acl "E:\Anna first\$env:COMPUTERNAME").Sddl -eq $before -and !(Get-ChildItem "E:\Anna first\$env:COMPUTERNAME")) 'and stays as it is'
    Act @{ do = 'remove'; id = $id } | Out-Null
    $x = Act @{ do = 'keep for others'; folder = 'E:\Anna first\Furl Backups' }
    Say ("$($x.no)" -like '*made by an administrator*') "nor for the backups of other PCs: $($x.no)"

    'the other service keeps backups'
    Say ((Act @{ do = 'keep for others'; folder = 'E:\' }) -eq 'done') 'it starts'
    Wait-For 30 { $x = (Look).keeps; $x -and !$x.problem } | Out-Null
    $keeps = (Look).keeps
    Say ($keeps.folder -eq 'E:\Furl Backups' -and !$keeps.problem -and $keeps.free -gt 0) "in $($keeps.folder) $($keeps.problem)"
    $rules = @((Get-Acl 'E:\Furl Backups').Access | ForEach-Object { "$($_.IdentityReference) $($_.FileSystemRights)" } | Sort-Object)
    Say ($rules.Count -eq 4 -and ($rules -like 'NT SERVICE\FurlBackupServer *').Count -eq 1) "who gets at the backups there: $($rules -join '; ')"
    $two = Get-CimInstance Win32_Service -Filter "Name='FurlBackupServer'"
    $owner = Invoke-CimMethod (Get-CimInstance Win32_Process -Filter "ProcessId=$($two.ProcessId)") -MethodName GetOwner
    Say ($owner.User -eq 'FurlBackupServer') "as $($owner.Domain)\$($owner.User)"
    $rules = @(Get-NetFirewallRule -DisplayName 'Furl Backup Server')
    Say ($rules.Count -eq 2 -and !($rules | Where-Object { "$($_.Profile)" -match 'Public|Any' })) "the firewall lets it in: $($rules.Count) rules, $($rules.Profile -join '; ')"
    Say (@(Get-NetTCPConnection -State Listen -LocalPort 47820 -ErrorAction SilentlyContinue).OwningProcess -eq $two.ProcessId) 'it listens'
    $x = Act @{ do = 'invite' }
    Say ($x -eq 'done') "somebody wants a code $($x.no)"
    $code = "$(@((Look).keeps.code)[0])"
    Say ($code.Length -eq 9) "there is one: $code"
    "$script:wrong"
}
$more = {
    'backups to the server'
    $code = "$(@((Look).keeps.code)[0])"
    Say ((Act @{ do = 'connect'; address = '127.0.0.1'; code = $code }) -eq 'done') 'this PC is connected to itself'
    $print = (Look).servers[0].fingerprint
    Say ((Act (New-Profile 'There' @{ server = $print; name = 'Attic' } 'C:\Work')) -eq 'done') 'a backup to the server'
    Say (($x = Save-Now 2) -eq 'good') "goes well: $x"
    $there = "E:\Furl Backups\$env:COMPUTERNAME\There.furl"
    & 'C:\Program Files\Furl Backup\furl.exe' t $there -q
    Say ($LASTEXITCODE -eq 0) 'and what is there is good'
    Say (($x = Ask @{ read = 2 }) -eq 'done') "the service reads it for somebody who may: $($x.no)"
    Say (($x = Save-Now 2) -eq 'good') "and he is not in the way of the next one: $x"
    $found = (Act @{ do = 'find servers' }).found
    Say (@($found | Where-Object { $_[0] -eq $env:COMPUTERNAME }).Count -ge 1) "it is found in the network: $($found | ForEach-Object { $_ -join ' at ' })"
    Say (Wait-For 90 { (Look).keeps.tested }) "the server has tested it: $((Look).keeps.tested -join ', ')"
    Say (Wait-For 30 { (Look).servers[0].free }) "this PC knows how much room there is: $((Look).servers[0].free)"

    'a folder that another PC shares'
    $to = '\\FURLNAS\Shared'; $x = New-Profile 'Share' @{ folder = $to } 'C:\Work'
    $y = Act $x
    Say ($y.signIn -eq 'FURLNAS') "it asks for a password $($y.no)"
    $y = Act @{ do = 'sign in'; folder = $to; user = 'Otto'; password = 'wrong' }
    Say ($y.no -like '*wrong*') "not with a wrong one: $($y.no)"
    $y = Act @{ do = 'sign in'; folder = $to; user = 'Otto'; password = 'Otto-test-1' }
    Say ($y -eq 'done') "but with the right one $($y.no)"
    Say ((Act $x) -eq 'done') 'then it takes the backup'
    $id = Get-Number 'Share'
    Say (($x = Save-Now $id) -eq 'good') "which goes well: $x"
    Say (!(Select-String -Path 'C:\ProgramData\Furl Backup\*' -Pattern 'Otto-test-1' -Quiet)) 'and the password is in no file'
    $story = [IO.File]::ReadAllText('C:\ProgramData\Furl Backup\Furl Backup log.txt')
    Say ($story -match 'Furl Backup [\d.]+ begins, built 20' -and $story -match '"Work" is good after \d+ s, version 1,') 'the log says what happened'

    'a link in the place of a folder'
    New-Item -ItemType Directory C:\Elsewhere, E:\Linked | Out-Null; New-Item -ItemType Junction "E:\Linked\$env:COMPUTERNAME" -Target C:\Elsewhere | Out-Null
    $before = (Get-Acl C:\Elsewhere).Sddl
    Act (New-Profile 'Link' @{ folder = 'E:\Linked' } 'C:\Work') | Out-Null; $id = Get-Number 'Link'
    Act @{ do = 'back up'; id = $id } | Out-Null
    Say (Wait-For 60 { "$((Get-Backup $id).state.why)" -like '*is a link*' }) "is not followed: $((Get-Backup $id).state.why)"
    Say ((Get-Acl C:\Elsewhere).Sddl -eq $before -and !(Get-ChildItem C:\Elsewhere)) 'and what it leads to stays as it is'
    Act @{ do = 'remove'; id = $id } | Out-Null

    'another folder'
    $x = New-Profile 'Moves' @{ folder = 'E:\Backups' } 'C:\Work\deep'
    Act $x | Out-Null; $id = Get-Number 'Moves'; $x = Save-Now $id
    $old = "E:\Backups\$env:COMPUTERNAME\Moves.furl"; $before = (Get-FileHash $old).Hash
    $profile = (Get-Backup $id).profile; $profile.to = @{ folder = 'E:\New place' }
    Act @{ do = 'set'; profile = $profile } | Out-Null
    Say ($x -eq 'good' -and (Wait-For 120 { Test-Path "E:\New place\$env:COMPUTERNAME\Moves.furl" }) -and (Wait-For 60 { (Get-Backup $id).state -eq 'good' })) "a backup goes there by itself: $((Get-Backup $id).state | ConvertTo-Json -Compress)"
    Say ((Get-FileHash $old).Hash -eq $before) 'and the old archive stays as it is'
    Act @{ do = 'remove'; id = $id } | Out-Null

    'the whole drive'
    Say ((Act (New-Profile 'Drive' @{ folder = 'E:\Backups' } $null 'C:\')) -eq 'done') 'a backup of C:'
    $id = Get-Number 'Drive'
    Act @{ do = 'back up'; id = $id } | Out-Null
    Say (Wait-For 120 { (Get-Backup $id).state.done -gt 0 }) 'it is going on'
    $could = try { Rename-Item E:\Backups Away -ErrorAction Stop; 'somebody can' } catch { 'no' }
    Say ($could -eq 'no') "nobody can put another folder in the place of this one meanwhile: $could"
    Say (Wait-For 1500 { (Get-Backup $id).state -eq 'good' }) "goes well, $([math]::Round((Get-Backup $id).size / 1GB, 1)) GB: $((Get-Backup $id).state | ConvertTo-Json -Compress)"
    # ten minutes after the last backup at the earliest, and only if nothing else is going on
    Say (Wait-For 1200 { (Get-Backup 1).test.everyFile }) "the first one has been tested by itself: $((Get-Backup 1).test | ConvertTo-Json -Compress -Depth 5)"
    Say (!(Get-Backup 1).test.flaw) 'and all of it is good'

    'a message'
    Act @{ do = 'set rule'; keep = @(0, 7, 4, 12, 0); limit = 1 } | Out-Null
    [IO.File]::WriteAllText('C:\Work\new.txt', 'new'); Act @{ do = 'back up'; id = 2 } | Out-Null
    $told = Wait-For 150 { Get-CimInstance Win32_Process -Filter "Name='FurlBackup.exe'" | Where-Object CommandLine -like '*--tell*' }
    $who = Get-CimInstance Win32_Process -Filter "Name='FurlBackup.exe'" | Where-Object CommandLine -like '*--tell*' | Select-Object -First 1 | ForEach-Object { "$((Invoke-CimMethod $_ -MethodName GetOwner).User), $($_.CommandLine)" }
    Say ($told -and $who -like 'Furl, *') "comes to whoever is signed in: $who"
    "$script:wrong"
}
# Runs something in the name of whoever sits at the screen: from out here Windows neither shows his messages nor locks his screen.
$atTheScreen = {
    function Invoke-AtTheScreen([string]$Program, [string]$Words) {
        $action = New-ScheduledTaskAction -Execute $Program -Argument $Words
        Register-ScheduledTask furl-test -Action $action -Principal (New-ScheduledTaskPrincipal -UserId Furl -LogonType Interactive) -Force | Out-Null
        Start-ScheduledTask furl-test; Start-Sleep 1
        Wait-For 60 { (Get-ScheduledTask furl-test).State -ne 'Running' } | Out-Null
        Unregister-ScheduledTask furl-test -Confirm:$false
    }
    function Get-Told { @(Get-CimInstance Win32_Process -Filter "Name='FurlBackup.exe'" | Where-Object CommandLine -like '*--tell*').Count }
}
$messages = {
    'what becomes of a message'
    Say (Wait-For 60 { !(Get-Told) }) 'the program that shows it has ended'
    [IO.File]::WriteAllText('C:\furl\history.ps1', '$m = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]; $m::History.GetHistory("Furl.Backup") | ForEach-Object { $_.Content.InnerText } | Set-Content C:\Users\Public\history.txt')
    # Windows can take a moment to put it there
    foreach ($i in 1..6) {
        Invoke-AtTheScreen powershell.exe '-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File C:\furl\history.ps1'
        $kept = "$(Get-Content C:\Users\Public\history.txt -ErrorAction SilentlyContinue)"
        if ($kept -like '*used up its space*') { break }
        Start-Sleep 5
    }
    Say ($kept -like '*used up its space*') "but the message is still in the notification centre: $kept"

    'while the screen is locked'
    Act @{ do = 'set rule'; keep = @(0, 7, 4, 12, 0); limit = 0 } | Out-Null
    Start-Sleep 70 # the service hears that all is well
    Invoke-AtTheScreen rundll32.exe 'user32.dll,LockWorkStation'
    Say (Wait-For 30 { Get-Process LogonUI -ErrorAction SilentlyContinue }) 'it is locked'
    Act @{ do = 'set rule'; keep = @(0, 7, 4, 12, 0); limit = 1 } | Out-Null
    [IO.File]::WriteAllText('C:\Work\new.txt', 'newer'); Act @{ do = 'back up'; id = 2 } | Out-Null
    Say (!(Wait-For 150 { Get-Told }) -and "$((Look).keeps.pcs[0].warning)" -eq 'full') "the message waits for somebody: $((Look).keeps.pcs[0].warning)"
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

    'the folder of the server is gone'
    Stop-Service FurlBackup; Stop-Service FurlBackupServer; Rename-Item 'E:\Furl Backups' Moved
    Start-Service FurlBackup
    Say (Wait-For 150 { "$((Look).keeps.problem)" -like "*isn't there any more*" }) "that is said: $((Look).keeps.problem)"
    Say (!(Test-Path 'E:\Furl Backups')) 'and nobody begins anew'
    Rename-Item E:\Moved 'Furl Backups'
    Say (Wait-For 150 { (Look).keeps.pcs.Count -eq 1 }) 'it goes on when the folder is back'

    'settings that an administrator has copied'
    $settings = 'C:\ProgramData\Furl Backup'
    Stop-Service FurlBackup; icacls.exe $settings /reset /T | Out-Null; Start-Service FurlBackup
    Say (Wait-For 30 { (Get-Acl $settings).AreAccessRulesProtected }) 'are locked again'
    Say (@((Look).backups).Count -eq 4) 'and used'
    Stop-Service FurlBackup; [IO.File]::WriteAllText("$settings\profiles.new", '{}'); icacls.exe "$settings\profiles.new" /setowner Anna | Out-Null; Start-Service FurlBackup
    Say (Wait-For 30 { "$((Look).problem)" -like '*has put files into*' }) "but not if Anna has put a file there: $((Look).problem)"
    Stop-Service FurlBackup; Remove-Item "$settings\profiles.new"; Start-Service FurlBackup
    Say (Wait-For 60 { @((Look).backups).Count -eq 4 }) 'without it all is well'
    # it takes its new name with the next restart
    Rename-Computer FURLNEW -WarningAction SilentlyContinue
    "$script:wrong"
}
$after = {
    'after a restart of Windows, with another name'
    Say ($env:COMPUTERNAME -eq 'FURLNEW' -and (Wait-For 400 { "$((Look).pc)" -eq $env:COMPUTERNAME })) "the service is there by itself: $((Look).pc)"
    Say (Wait-For 150 { (Look).keeps.pcs.Count -eq 1 }) 'and the server as well'
    $all = (Look).backups
    Say (@($all).Count -eq 4 -and !($all | Where-Object { !$_.lastGood })) "it knows all $($all.Count) backups"
    foreach ($id in 1, 2, 3) { Say (($x = Save-Now $id) -eq 'good') "another version of $($all[$id - 1].profile.name): $x" }
    Say ((Test-Path E:\Backups\FURLTEST\Work.furl) -and !(Test-Path E:\Backups\FURLNEW)) 'where the others are, whatever the PC is called'
    Say (Wait-For 120 { @(Get-Icon).Count -eq 1 }) 'the icon is there by itself, once'

    'taken away again'
    $p = Start-Process $app '--stop' -Wait -PassThru
    Say ($p.ExitCode -eq 0 -and !(Get-Process FurlBackup -ErrorAction SilentlyContinue)) "both stop ($($p.ExitCode))"
    $p = Start-Process $app '--install' -Wait -PassThru
    Say ($p.ExitCode -eq 0 -and (Wait-For 150 { (Look).keeps.pcs.Count -eq 1 })) 'and go on as if for an update'
    Say (Wait-For 60 { @(Get-Icon).Count -eq 1 }) 'and so does the icon'
    $p = Start-Process $app '--remove' -Wait -PassThru
    Say ($p.ExitCode -eq 0 -and !(Get-Service FurlBackup* -ErrorAction SilentlyContinue)) "no service is left ($($p.ExitCode))"
    Say (!(Get-Icon) -and !(Get-Run)) "and no icon: $(Get-Run)"
    Say (!(Get-NetFirewallRule -DisplayName 'Furl Backup Server' -ErrorAction SilentlyContinue)) 'nor anything in the firewall'
    Say ((Test-Path 'E:\Furl Backups\FURLTEST\There.furl') -and (Test-Path 'C:\ProgramData\Furl Backup\profiles.json')) 'backups and settings stay'
    $events = @(Get-WinEvent -FilterHashtable @{ LogName = 'Application'; Id = 1000, 1001 } -ErrorAction SilentlyContinue | Where-Object Message -like '*FurlBackup*').Count
    Say ($events -eq 0) "nothing has crashed by itself: $events"
    "$script:wrong"
}

$installer = {
    'the installer'
    $app, $folder, $icon = 'C:\Program Files\Furl\FurlBackup.exe', 'C:\Program Files\Furl', 'C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Furl Backup.lnk'
    function Install([string]$File, [string[]]$More) {
        $p = Start-Process $File (@('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/LOG=C:\furl\setup.log') + @($More | Where-Object { $_ })) -PassThru -Wait
        $p.ExitCode
    }
    $desktop = 'C:\Users\Public\Desktop\Furl Backup.lnk'
    function Get-State { "$(Test-Path $app), $((Get-Service FurlBackup -ErrorAction SilentlyContinue).Status), $(Test-Path $icon)" }
    $there, $gone = 'True, Running, True', 'False, , False'
    $x = Install C:\furl\before.exe
    Say ($x -eq 0 -and (Test-Path "$folder\furl.exe") -and (Get-State) -eq $gone) "the Furl from before: $x"
    $x = Install C:\furl\setup.exe
    Say ($x -eq 0 -and (Get-State) -eq $gone) "an update brings nobody Furl Backup who has not asked for it: $x, $(Get-State)"
    # as the button in Furl's settings does it, for somebody who has changed the boxes: only Furl Backup comes, without a shortcut on the desktop
    Install C:\furl\setup.exe '/TASKS="open"' | Out-Null
    function Get-Boxes { "$((Start-Process "$folder\FurlApp.exe" '--state' -Wait -PassThru).ExitCode), $([Environment]::GetEnvironmentVariable('Path', 'Machine') -like '*\Furl*')" }
    $boxes = Get-Boxes
    $x = Install C:\furl\setup.exe '/ADDBACKUP'
    Say ($x -eq 0 -and (Get-State) -eq $there -and !(Test-Path $desktop)) "the button in Furl's settings adds it: $x, $(Get-State)"
    Say ((Get-Boxes) -eq $boxes) "and changes nothing else: $boxes, $(Get-Boxes)"
    $x = Install C:\furl\setup.exe '/TASKS="*backup"' # with all that belongs to it, as a click on the box does
    Say ($x -eq 0 -and (Get-State) -eq $there -and (Test-Path $desktop)) "with the box it is there, and on the desktop: $x, $(Get-State)"
    Say ((New-Object -ComObject WScript.Shell).CreateShortcut($desktop).TargetPath -eq $app) 'the shortcut leads to it'
    Say (Wait-For 60 { @((Look).backups).Count -eq 4 }) "with the settings from before: $(@((Look).backups).Count)"
    Say (Wait-For 150 { (Look).keeps.pcs.Count -eq 1 }) 'and the server'
    $version, $before = (Look).updatesItself, (Get-CimInstance Win32_Service -Filter "Name='FurlBackup'").ProcessId
    Say ($version -eq $false) 'nothing is installed without being asked for'
    # something has a file of Furl open, so Setup gives up after it has stopped the backups
    $held = [IO.File]::Open("$folder\7z.dll", 'Open', 'Read', 'None')
    $x = Install C:\furl\setup.exe
    $held.Close()
    Say ($x -ne 0 -and (Wait-For 60 { (Get-State) -eq $there -and @((Look).backups).Count -eq 4 })) "an update that breaks off leaves the backups on: $x, $(Get-State)"
    # as the service does it, and in the middle of a backup
    $id = Get-Number 'Drive'; Act @{ do = 'back up'; id = $id } | Out-Null
    Say (Wait-For 60 { (Get-Backup $id).state.done -gt 0 }) 'a backup is going on'
    Say (Wait-For 60 { @(Get-Icon).Count -eq 1 }) 'and the icon is there'
    $old = (Get-Icon).ProcessId
    $x = Install C:\furl\setup.exe
    $now = (Get-CimInstance Win32_Service -Filter "Name='FurlBackup'").ProcessId
    Say ($x -eq 0 -and (Get-State) -eq $there -and $now -ne $before) "an update: $x, $(Get-State)"
    Say (!(Get-Process -Id $old -ErrorAction SilentlyContinue) -and (Wait-For 60 { @(Get-Icon).Count -eq 1 })) 'the icon has gone for that, and is back'
    Say (!(Select-String 'C:\furl\setup.log' -Pattern 'Need to restart Windows\? Yes' -Quiet)) 'nobody has to restart Windows'
    Say (Test-Path $desktop) 'the shortcut on the desktop is still there'
    Say (!(Get-Process FurlApp -ErrorAction SilentlyContinue)) 'no window comes up'
    Say (Wait-For 60 { @((Look).backups).Count -eq 4 }) 'all backups are still known'
    & "$folder\furl.exe" t (Get-Backup $id).archive -q
    Say ($LASTEXITCODE -eq 0) 'the archive whose backup broke off is good'
    Say (($x = Save-Now $id 1500) -eq 'good') "and it goes on: $x"
    $x = Install C:\furl\setup.exe '/TASKS=""'
    Say ($x -eq 0 -and (Get-State) -eq $gone -and !(Test-Path $desktop) -and !(Get-Service FurlBackup* ) -and (Test-Path "$folder\furl.exe")) "without the box it goes, and Furl stays: $x, $(Get-State)"
    Say (!(Get-Icon) -and !(Get-Run)) 'and the icon goes too'
    Say ((Test-Path E:\Backups\FURLTEST\Work.furl) -and (Test-Path 'C:\ProgramData\Furl Backup\profiles.json')) 'and so do backups and settings'
    Install C:\furl\setup.exe '/TASKS="*backup"' | Out-Null
    Remove-Item $desktop; Install C:\furl\setup.exe | Out-Null
    Say ((Get-State) -eq $there -and !(Test-Path $desktop)) "an update doesn't bring back a shortcut that somebody has deleted: $(Get-State)"
    Install C:\furl\setup.exe '/TASKS="*backup"' | Out-Null
    # somebody has the window open, and the icon is there as well
    Register-ScheduledTask furl-open -Action (New-ScheduledTaskAction -Execute $app) -Principal (New-ScheduledTaskPrincipal -UserId Furl -LogonType Interactive) -Force | Out-Null; Start-ScheduledTask furl-open
    Say (Wait-For 60 { @(Get-Process FurlBackup -ErrorAction SilentlyContinue | Where-Object { $_.SessionId -ne 0 }).Count -ge 2 }) 'a window is open beside the icon'
    Unregister-ScheduledTask furl-open -Confirm:$false
    Start-Process "$folder\unins000.exe" '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait
    Say (Wait-For 60 { !(Test-Path "$folder\furl.exe") }) 'uninstalled'
    Say (!(Get-Process FurlBackup -ErrorAction SilentlyContinue) -and !(Test-Path $app)) 'no window and no icon stays, and so the program goes as well'
    Say ((Get-State) -eq $gone -and !(Test-Path $desktop) -and !(Get-Service FurlBackup*) -and !(Get-NetFirewallRule -DisplayName 'Furl Backup Server' -ErrorAction SilentlyContinue)) "nothing of Furl Backup is left in Windows: $(Get-State)"
    Say (Test-Path 'E:\Furl Backups\FURLTEST\There.furl') 'but the backups'

    'Furl where everybody can change it'
    $own = 'C:\Program Files\Furl Backup'; Remove-Item $own -Recurse # from the steps before
    $x = Install C:\furl\setup.exe '/DIR="E:\Apps\Furl"', '/TASKS="backup"'
    $path = (Get-CimInstance Win32_Service -Filter "Name='FurlBackup'").PathName
    Say ($x -eq 0 -and $path -eq "`"$own\FurlBackup.exe`" --service" -and (Get-Service FurlBackup).Status -eq 'Running') "Furl Backup lies in Program Files: $x, $path"
    Say ((Test-Path E:\Apps\Furl\furl.exe) -and !(Test-Path E:\Apps\Furl\FurlBackup.exe) -and (Test-Path "$own\FurlNoAVX2.dll")) 'and nothing of it in the other folder'
    $x = Install C:\furl\setup.exe
    Say ($x -eq 0 -and (Get-Service FurlBackup).Status -eq 'Running') "an update finds it there: $x"
    Start-Process E:\Apps\Furl\unins000.exe '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait
    Say (Wait-For 60 { !(Test-Path $own) -and !(Get-Service FurlBackup*) }) 'and it goes together with Furl'
    "$script:wrong"
}

# ---- out here

$net, $wrong, $clock = $null, 0, [Diagnostics.Stopwatch]::StartNew()
function Invoke-There([scriptblock]$What, $Session = $script:there) {
    Invoke-Command -Session $Session { Set-ExecutionPolicy -Scope Process Bypass -Force }
    $last = ''
    Invoke-Command -Session $Session ([scriptblock]::Create("$tools`n$What")) | ForEach-Object { if ($last) { Write-Host $last }; $last = "$_" }
    if ($last -notmatch '^\d+$') { throw "It broke off: $last" }
    $script:wrong += [int]$last
}
New-Item -ItemType Directory -Force $Work, $Log | Out-Null
$disk, $second, $third = '', '-2', '-nas' | ForEach-Object { "$Work\backup-$PID$_.vhdx" }
$nas = $null
try {
    $from = Get-Base $Iso $Index $Base $Log
    $net = New-VMSwitch -Name "furl-backup-$PID" -SwitchType Private
    New-Disk $third $from
    New-Pc "furl-backup-nas-$PID" $third $Work
    Add-VMNetworkAdapter -VM $script:pc -SwitchName $net.Name
    Start-VM -VM $script:pc
    Wait-There
    Invoke-There $share
    $asBefore, $who = $who, [pscredential]::new('FURLNAS\Furl', $who.Password)
    Restart-There
    $who = $asBefore
    $nas = $script:pc; Remove-PSSession $script:there; $script:there = $script:pc = $null # the functions of virtual-pc.ps1 only know one
    New-Disk $disk $from
    New-VHD -Path $second -SizeBytes 64GB -Dynamic | Out-Null # an empty file
    New-Pc "furl-backup-$PID" $disk $Work
    Add-VMHardDiskDrive -VM $script:pc -Path $second
    # nobody else is in this network, not even the PC out here
    Add-VMNetworkAdapter -VM $script:pc -SwitchName $net.Name
    Start-VM -VM $script:pc
    Wait-There
    Invoke-Command -Session $script:there { New-Item -ItemType Directory C:\furl | Out-Null }
    foreach ($name in 'FurlBackup.exe', 'furl.exe') { Copy-Item "$Programs\$name" C:\furl -ToSession $script:there }
    Invoke-There $prepare
    $script:anna = New-PSSession -VMId $script:pc.Id -Credential ([pscredential]::new('FURLTEST\Anna', (ConvertTo-SecureString 'Anna-test-1' -AsPlainText -Force)))
    Invoke-There $annaIsFirst $script:anna
    Invoke-There $services
    Invoke-There $asAnna $script:anna
    Remove-PSSession $script:anna
    Invoke-There $more
    Save-Screen "$Log\message.png"
    Invoke-There ([scriptblock]::Create("$atTheScreen`n$messages"))
    Save-Screen "$Log\locked.png"
    Invoke-There $crash
    $who = [pscredential]::new('FURLNEW\Furl', $who.Password)
    Restart-There
    Invoke-There $after
    if ($Setup) {
        Copy-Item $Setup C:\furl\setup.exe -ToSession $script:there
        Copy-Item $Before C:\furl\before.exe -ToSession $script:there
        Invoke-There $installer
    }
} catch {
    try { Save-Screen "$Log\when it broke off.png" } catch { }
    Write-Host "  WRONG   $_"; $wrong++
} finally {
    Remove-Pc
    if ($nas) { $script:pc = $nas; Remove-Pc }
    if ($net) { Remove-VMSwitch -VMSwitch $net -Force }
    Remove-Item -LiteralPath $disk, $second, $third -Force -ErrorAction SilentlyContinue
}
"$(if ($wrong) { "WRONG, $wrong" } else { 'Good' }), after $([math]::Round($clock.Elapsed.TotalMinutes, 1)) minutes."
exit [int][bool]$wrong

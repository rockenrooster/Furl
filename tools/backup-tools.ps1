# What backup-test.ps1 and stick-test.ps1 run in a virtual PC before everything else: says what is right and wrong, and talks to the service of Furl Backup.
$tools = {
    $ErrorActionPreference = 'Stop'
    $script:wrong = 0
    function Say([bool]$Good, [string]$What) { if ($Good) { "  ok      $What" } else { $script:wrong++; "  WRONG   $What" } }
    $app = 'C:\Program Files\Furl Backup\FurlBackup.exe'
    # Sends one message to the service, in the name of whoever this runs as.
    function Ask($What) {
        $id = [guid]::NewGuid().ToString('N'); $in, $out = "C:\Users\Public\$id.in", "C:\Users\Public\$id.out"
        [IO.File]::WriteAllText($in, ($What | ConvertTo-Json -Depth 9 -Compress))
        $p = Start-Process $app '--ask' -RedirectStandardInput $in -RedirectStandardOutput $out -Wait -PassThru -WorkingDirectory C:\Users\Public
        $text = [IO.File]::ReadAllText($out); Remove-Item $in, $out -ErrorAction SilentlyContinue
        if ($text) { $text | ConvertFrom-Json } else { "no answer, $('{0:X}' -f $p.ExitCode)" }
    }
    function Act($What) { Ask @{ act = $What } }
    function Look { Ask @{ look = $true } }
    # The icon beside the clock of whoever sits at the screen, and what starts it when he signs in.
    function Get-Icon { Get-CimInstance Win32_Process -Filter "Name='FurlBackup.exe'" | Where-Object CommandLine -like '*--tray*' }
    function Get-Run { (Get-ItemProperty HKLM:\Software\Microsoft\Windows\CurrentVersion\Run).'Furl Backup' }
    function Wait-For([int]$Seconds, [scriptblock]$What) {
        for ($w = [Diagnostics.Stopwatch]::StartNew(); $w.Elapsed.TotalSeconds -lt $Seconds; Start-Sleep -Milliseconds 500) { if (& $What) { return $true } }
        $false
    }
    function Get-Backup([int]$Id) { (Look).backups | Where-Object { $_.profile.id -eq $Id } }
    function Get-Number([string]$Name) { ((Look).backups | Where-Object { $_.profile.name -eq $Name }).profile.id }
    # Until it has gone well once more; says what is wrong otherwise.
    function Save-Now([int]$Id, [int]$Seconds = 120) {
        $before = (Get-Backup $Id).lastGood
        Act @{ do = 'back up'; id = $Id } | Out-Null
        if (Wait-For $Seconds { $x = Get-Backup $Id; $x.state -eq 'good' -and $x.lastGood -ne $before }) { 'good' } else { Get-Backup $Id | ConvertTo-Json -Depth 9 -Compress }
    }
    function New-Profile([string]$Name, $To, [string[]]$Files, [string[]]$Drives) {
        $p = @{ id = 0; owner = '0' * 32; name = $Name; file = $Name; to = $To; often = @{ hours = 1000 }; keep = $null; exclude = @(); cpu = 'normal'; disk = 'normal'; mostMB = 0; paused = $false; reader = ''; pc = '' }
        if ($Drives) { $p.drives = $Drives } else { $p.files = $Files }
        @{ do = 'set'; profile = $p }
    }
}

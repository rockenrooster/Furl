# A Windows in a virtual PC, for what must not happen on this one. Other scripts here take these functions with `. "$PSScriptRoot\virtual-pc.ps1"`, see windows-test.ps1.
#
# Nothing is ever attached to the PC that this runs on, no disk and no ISO: whatever goes wrong with that takes the whole PC with it. It only makes files, and all else happens inside of the virtual PC. That one
# starts from Microsoft's ISO, and a second small ISO tells it what to do: it puts Windows on its only disk and switches itself off. Then Windows starts there for the first time, with somebody signed in.
#
# That takes about five minutes, so the finished disk stays, write-protected, as a base. Every run gets a disk of its own that only has what is different from it, and is gone in the end.
#
# Whoever wants other answers or another user sets $answers and $who after that, and gets a base of his own. With $script:olderPc it is a PC of the older kind, with a BIOS and the older table of partitions.
#
# Needs an elevated PowerShell 7, Hyper-V, 4 GB of memory, and 8 to 17 GB on a disk for every Windows. The virtual PCs have no network, and no window comes up here.

$ErrorActionPreference = 'Stop'
$who = [pscredential]::new('FURLTEST\Furl', [Net.NetworkCredential]::new('', 'furl-test-1').SecurePassword) # of a PC that nobody can reach
$script:olderPc = $false
$script:pc = $null    # the virtual PC that this script has made, and no other that is called like it
$script:there = $null # the way into it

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
# What Microsoft's setup finds on the second ISO. It never gets as far as installing anything: the first thing it is told to do is install.cmd, and that switches the PC off.
$setupAnswers = @'
<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State">
  <settings pass="windowsPE">
    <component name="Microsoft-Windows-International-Core-WinPE" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <SetupUILanguage><UILanguage>en-US</UILanguage></SetupUILanguage>
      <InputLocale>en-US</InputLocale><SystemLocale>en-US</SystemLocale><UILanguage>en-US</UILanguage><UserLocale>en-US</UserLocale>
    </component>
    <component name="Microsoft-Windows-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <UserData><AcceptEula>true</AcceptEula></UserData>
      <RunSynchronous><RunSynchronousCommand wcm:action="add">
        <Order>1</Order><Path>cmd.exe /c for %d in (C D E F G H) do @if exist %d:\furl-install.cmd %d:\furl-install.cmd</Path>
      </RunSynchronousCommand></RunSynchronous>
    </component>
  </settings>
</unattend>
'@
# Runs in there, where disk 0 is the empty file that this script has made. If something goes wrong it stays on the screen, and Install-Windows takes a picture of that.
$install = @'
@echo off
(echo select disk 0& echo clean& TABLE& echo assign letter=S& echo create partition primary& echo format quick fs=ntfs& echo assign letter=W)> X:\disk.txt
diskpart /s X:\disk.txt || goto wrong
for %%d in (C D E F G H) do for %%k in (wim esd) do if exist %%d:\sources\install.%%k set image=%%d:\sources\install.%%k
dism /English /Apply-Image /ImageFile:%image% /Index:INDEX /ApplyDir:W:\ || goto wrong
W:\Windows\System32\bcdboot.exe W:\Windows /s S: /f FIRMWARE || goto wrong
md W:\Windows\Panther
copy "%~dp0unattend.xml" W:\Windows\Panther\ || goto wrong
wpeutil shutdown
exit
:wrong
echo Windows could not be installed.
pause
'@

# Stops whatever attaches virtual disks, unless this is a virtual PC. The script that calls it offers -EvenOnARealPC, and doesn't call it then. Works in the PowerShell that every Windows has as well.
function Assert-InVirtualPc {
    $here = Get-CimInstance Win32_ComputerSystem # HypervisorPresent says nothing: it is true on a real PC with Hyper-V as well
    if ("$($here.Manufacturer) $($here.Model)" -match 'Virtual|VMware|QEMU|KVM|Xen') { return }
    throw 'This attaches virtual disks, which can crash a real PC. Run it inside a virtual one, or say -EvenOnARealPC.'
}

# For what makes virtual PCs.
function Assert-HyperV {
    if (!([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'This needs an elevated PowerShell.' }
    if ($PSVersionTable.PSVersion.Major -lt 7) { throw 'This needs PowerShell 7 (pwsh).' }
    if (!(Get-Command New-VM -ErrorAction SilentlyContinue)) { throw 'This needs Hyper-V.' }
}

# Makes an ISO of some texts: { name = text }.
function New-Iso([string]$File, [hashtable]$Texts) {
    if (!('IsoFile' -as [type])) {
        Add-Type @'
using System; using System.IO; using System.Runtime.InteropServices; using System.Runtime.InteropServices.ComTypes;
public static class IsoFile {
    public static void Save(object image, string to) {
        var from = (IStream)image; var part = new byte[1 << 16]; IntPtr count = Marshal.AllocHGlobal(4);
        try { using (var file = File.Create(to)) for (int n = 1; n != 0; file.Write(part, 0, n)) { from.Read(part, part.Length, count); n = Marshal.ReadInt32(count); } }
        finally { Marshal.FreeHGlobal(count); }
    }
}
'@
    }
    $folder = "$File.d"
    New-Item -ItemType Directory $folder | Out-Null
    try {
        foreach ($name in $Texts.Keys) { [IO.File]::WriteAllText((Join-Path $folder $name), ($Texts[$name] -replace "`r?`n", "`r`n")) }
        $image = New-Object -ComObject IMAPI2FS.MsftFileSystemImage # Windows can make them, for burning CDs
        $image.FileSystemsToCreate = 3 # ISO 9660, and Joliet for the long names
        $image.VolumeName = 'FURL'
        $image.Root.AddTree($folder, $false)
        [IsoFile]::Save($image.CreateResultImage().ImageStream, $File)
    } finally { Remove-Item -LiteralPath $folder -Recurse -Force }
}

# Makes a virtual PC with that disk, switched off.
function New-Pc([string]$Name, [string]$Disk, [string]$Folder) {
    if (Get-VM -Name $Name -ErrorAction SilentlyContinue) { throw "There is a virtual PC called $Name already." }
    $script:pc = $vm = New-VM -Name $Name -Generation $(if ($script:olderPc) { 1 } else { 2 }) -MemoryStartupBytes 4GB -VHDPath $Disk -Path $Folder
    Set-VM -VM $vm -ProcessorCount 4 -StaticMemory -AutomaticCheckpointsEnabled $false -CheckpointType Disabled -AutomaticStartAction Nothing
    Get-VMNetworkAdapter -VM $vm | Remove-VMNetworkAdapter
    Set-VMVideo -VM $vm -ResolutionType Single -HorizontalResolution 1280 -VerticalResolution 800
}
# Its disk stays.
function Remove-Pc {
    if ($script:there) { Remove-PSSession $script:there; $script:there = $null }
    if (!$script:pc) { return }
    $vm = Get-VM -Id $script:pc.Id
    if ($vm.State -ne 'Off') { Stop-VM -VM $vm -TurnOff -Force -WarningAction SilentlyContinue }
    Remove-VM -VM $vm -Force
    $script:pc = $null
}
# Until somebody is signed in and has a desktop.
function Wait-There([int]$Minutes = 15) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($clock.Elapsed.TotalMinutes -lt $Minutes) {
        $ready = try {
            Invoke-Command -VMId $script:pc.Id -Credential $who -ErrorAction Stop -ArgumentList $who.UserName { param($user) [bool](Get-Process explorer -IncludeUserName -ErrorAction SilentlyContinue | Where-Object UserName -eq $user) }
        } catch { $false }
        if ($ready) { $script:there = New-PSSession -VMId $script:pc.Id -Credential $who; return "    signed in after $([int]$clock.Elapsed.TotalSeconds) s" }
        Start-Sleep 3
    }
    throw "Nobody is signed in after $Minutes minutes."
}
function Restart-There { Remove-PSSession $script:there; $script:there = $null; Restart-VM -VM $script:pc -Force -Type Reboot; Start-Sleep 5; Wait-There }
function Wait-Off([int]$Minutes, [string]$What) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ((Get-VM -Id $script:pc.Id).State -ne 'Off') {
        if ($clock.Elapsed.TotalMinutes -gt $Minutes) { throw "$What takes longer than $Minutes minutes." }
        Start-Sleep 2
    }
}

# Windows shuts itself down. Hyper-V could ask it for that, but the service in there that answers isn't always there ("The interface is unknown").
function Stop-There {
    Invoke-Command -Session $script:there { shutdown.exe /s /f /t 3 }
    Remove-PSSession $script:there; $script:there = $null
    Wait-Off 10 'Shutting down'
}

# Hyper-V's own view of it: a keyboard, and what is on the screen.
function Get-Inside([string]$Class) {
    $system = Get-CimInstance -Namespace root\virtualization\v2 -ClassName Msvm_ComputerSystem -Filter "Name = '$($script:pc.Id)'"
    Get-CimAssociatedInstance $system -ResultClassName $Class
}
# "Press any key to boot from CD or DVD" is there for five seconds, soon after the start.
function Send-Space([int]$Seconds) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($clock.Elapsed.TotalSeconds -lt $Seconds) {
        Get-Inside Msvm_Keyboard | ForEach-Object { Invoke-CimMethod $_ -MethodName TypeKey -Arguments @{ keyCode = [uint32]0x20 } | Out-Null }
        Start-Sleep -Milliseconds 500
    }
}
function Save-Screen([string]$File) {
    $settings = Get-Inside Msvm_VirtualSystemSettingData | Where-Object VirtualSystemType -eq 'Microsoft:Hyper-V:System:Realized'
    $service = Get-CimInstance -Namespace root\virtualization\v2 -ClassName Msvm_VirtualSystemManagementService
    # Hyper-V gives no picture in any other size than that of the screen, and a recovery environment has another one than Windows
    $screen = Get-Inside Msvm_VideoHead | Select-Object -First 1
    $wide, $high = [int]$screen.CurrentHorizontalResolution, [int]$screen.CurrentVerticalResolution
    if (!$wide) { return }
    $dots = (Invoke-CimMethod $service -MethodName GetVirtualSystemThumbnailImage -Arguments @{ TargetSystem = $settings; WidthPixels = [uint16]$wide; HeightPixels = [uint16]$high }).ImageData
    if (!$dots) { return }
    Add-Type -AssemblyName System.Drawing
    $picture = [Drawing.Bitmap]::new($wide, $high, [Drawing.Imaging.PixelFormat]::Format16bppRgb565)
    $all = $picture.LockBits([Drawing.Rectangle]::new(0, 0, $wide, $high), 'WriteOnly', $picture.PixelFormat)
    [Runtime.InteropServices.Marshal]::Copy([byte[]]$dots, 0, $all.Scan0, [Math]::Min($dots.Length, $wide * $high * 2))
    $picture.UnlockBits($all)
    $picture.Save($File); $picture.Dispose()
}

# The disk with a finished Windows from this ISO, which has to be an English one for x64. If it is not in the folder yet, it is made now. `$Log`: where a picture of the screen goes if that fails.
function Get-Base([string]$Iso, [int]$Index, [string]$Folder, [string]$Log) {
    $table, $firmware = if ($script:olderPc) { 'echo convert mbr& echo create partition primary size=200& echo active& echo format quick fs=ntfs', 'BIOS' } else { 'echo convert gpt& echo create partition efi size=200& echo format quick fs=fat32', 'UEFI' }
    $texts = @{ 'Autounattend.xml' = $setupAnswers; 'unattend.xml' = $answers; 'furl-install.cmd' = $install.Replace('INDEX', "$Index").Replace('TABLE', $table).Replace('FIRMWARE', $firmware) }
    # another one if anything about it changes
    $all = "$((Get-Item -LiteralPath $Iso).Length) " + (($texts.Keys | Sort-Object | ForEach-Object { $texts[$_] }) -join ' ')
    $key = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($all))).Substring(0, 8)
    $base = Join-Path $Folder "$([IO.Path]::GetFileNameWithoutExtension($Iso)) $Index $key.vhdx"
    if (Test-Path -LiteralPath $base) { return $base }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $name = "furl-base-$PID"
    New-Item -ItemType Directory -Force $Folder | Out-Null
    $disk, $second = (Join-Path $Folder "$name.vhdx"), (Join-Path $Folder "$name.iso")
    try {
        New-Iso $second $texts
        New-VHD -Path $disk -SizeBytes 64GB -Dynamic | Out-Null # an empty file
        New-Pc $name $disk $Folder
        if ($script:olderPc) {
            # the one that is there already is the first that it looks into
            Get-VMDvdDrive -VM $script:pc | Set-VMDvdDrive -Path $Iso
        } else { Set-VMFirmware -VM $script:pc -FirstBootDevice (Add-VMDvdDrive -VM $script:pc -Path $Iso -Passthru) }
        Add-VMDvdDrive -VM $script:pc -Path $second
        Start-VM -VM $script:pc
        Send-Space 12
        Wait-Off 25 'Putting Windows on the disk'
        Write-Host "    Windows is on a disk after $([int]$clock.Elapsed.TotalSeconds) s"
        Get-VMDvdDrive -VM $script:pc | Remove-VMDvdDrive
        Start-VM -VM $script:pc
        Write-Host (Wait-There 25)
        # everything has to be on the disk when it goes off, and nothing kept for a quicker start
        Invoke-Command -Session $script:there { powercfg.exe /hibernate off }
        Stop-There
        Remove-Pc
        Set-ItemProperty -LiteralPath $disk IsReadOnly $true
        Move-Item -LiteralPath $disk $base
        Write-Host "    kept for the next time: $base"
    } catch {
        if ($script:pc -and $Log) { try { Save-Screen (Join-Path $Log 'the screen when it failed.png') } catch { } }
        throw
    } finally {
        Remove-Pc
        Remove-Item -LiteralPath $disk, $second, (Join-Path $Folder $name) -Recurse -Force -ErrorAction SilentlyContinue
    }
    $base
}
# A disk for one run, on top of that one.
function New-Disk([string]$File, [string]$Base) { New-VHD -Path $File -ParentPath $Base -Differencing | Out-Null }

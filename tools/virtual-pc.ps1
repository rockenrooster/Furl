# Virtual PCs, for what must not happen on a real one. Other scripts here take these functions with `. "$PSScriptRoot\virtual-pc.ps1"`.

# Stops whatever attaches virtual disks, unless this is a virtual PC. The script that calls it offers -EvenOnARealPC, and doesn't call it then. Works in the PowerShell that every Windows has as well.
function Assert-InVirtualPc {
    $here = Get-CimInstance Win32_ComputerSystem # HypervisorPresent says nothing: it is true on a real PC with Hyper-V as well
    if ("$($here.Manufacturer) $($here.Model)" -match 'Virtual|VMware|QEMU|KVM|Xen') { return }
    throw 'This attaches virtual disks, which can crash a real PC. Run it inside a virtual one, or say -EvenOnARealPC.'
}

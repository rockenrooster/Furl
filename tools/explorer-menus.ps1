# Right-clicks in the real Explorer, as a person does, and looks how often Furl is in the menus: in a window, on the desktop, in the navigation pane and in the file dialog of another program. On Windows 11 that is the menu
# that opens first and the one behind "Show more options"; Windows 10 has only one. It goes by what screen readers are told, which the menus of the very first Windows 11 (22000) don't answer.
#
# A part of windows-test.ps1, which runs it inside of a virtual PC and has Check and Picture for it. It uses the mouse and closes the windows of Explorer, so it's nothing for a PC that somebody is working on.

Add-Type -ReferencedAssemblies UIAutomationClient, UIAutomationTypes, WindowsBase @"
using System; using System.Collections.Generic; using System.Runtime.InteropServices; using System.Text; using System.Threading; using System.Windows.Automation;
public static class Desk {
    // The first question has to come from a class like this. If a script asks first, the library doesn't load what it has for old kinds of windows, and finds nothing in their menus, trees and lists.
    public static void Begin() { AutomationElement.RootElement.FindFirst(TreeScope.Children, Condition.TrueCondition); }
    delegate bool Each(IntPtr window, IntPtr more);
    [DllImport("user32")] static extern bool EnumWindows(Each each, IntPtr more);
    [DllImport("user32")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr window, StringBuilder text, int size);
    [DllImport("user32")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32")] static extern void mouse_event(uint what, uint x, uint y, uint more, IntPtr extra);
    [DllImport("user32")] static extern void keybd_event(byte key, byte scan, uint what, IntPtr extra);
    [DllImport("user32")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32")] static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32")] static extern bool ShowWindow(IntPtr window, int how);
    [DllImport("user32")] static extern bool MoveWindow(IntPtr window, int x, int y, int width, int height, bool paint);
    public static string ClassOf(IntPtr window) { var text = new StringBuilder(256); GetClassNameW(window, text, 256); return text.ToString(); }
    // the windows of all menus that are open: old ones are #32768, and those of the new ones have different names from version to version
    public static List<IntPtr> Menus() {
        var all = new List<IntPtr>();
        EnumWindows((w, more) => { string c = ClassOf(w); if (IsWindowVisible(w) && (c == "#32768" || c.Contains("Popup"))) all.Add(w); return true; }, IntPtr.Zero);
        return all;
    }
    public static void Click(int x, int y, bool right) {
        SetCursorPos(x, y); Thread.Sleep(100);
        mouse_event(right ? 8u : 2u, 0, 0, 0, IntPtr.Zero); Thread.Sleep(30);
        mouse_event(right ? 16u : 4u, 0, 0, 0, IntPtr.Zero);
    }
    public static void Press(byte key) { keybd_event(key, 0, 0, IntPtr.Zero); keybd_event(key, 0, 2, IntPtr.Zero); Thread.Sleep(200); }
    public static void Front(IntPtr window) {
        ShowWindow(window, 9); MoveWindow(window, 40, 20, 1000, 700, true);
        for (int i = 0; i < 20 && GetForegroundWindow() != window; i++) { Press(0x12); SetForegroundWindow(window); } // Windows only allows it after a key, here Alt
    }
}
"@
[Desk]::Begin()
$element = [Windows.Automation.AutomationElement]
function Is-A([string]$Type) { [Windows.Automation.PropertyCondition]::new($element::ControlTypeProperty, [Windows.Automation.ControlType]::$Type) }
function Is-OldMenu { [bool]([Desk]::Menus() | Where-Object { [Desk]::ClassOf($_) -eq '#32768' }) }
# What stands in the menus that are open, and where. Some versions have the new menu inside of the window it belongs to.
function Get-Entries([IntPtr]$Window) {
    $from = @([Desk]::Menus())
    if (Is-OldMenu) { $from = @($from | Where-Object { [Desk]::ClassOf($_) -eq '#32768' }) } else { $from += $Window }
    $seen = @{ }
    foreach ($w in $from) {
        try {
            foreach ($e in $element::FromHandle($w).FindAll('Descendants', (Is-A MenuItem))) {
                $name, $r = $e.Current.Name, $e.Current.BoundingRectangle
                if (!$name -or $r.IsEmpty -or $r.Width -lt 1 -or $seen["$name $r"]) { continue } # the same one may be found by two ways
                $seen["$name $r"] = $true
                [pscustomobject]@{ Name = $name; X = [int]($r.X + [Math]::Min($r.Width / 2, 60)); Y = [int]($r.Y + $r.Height / 2) }
            }
        } catch { } # it has just gone, or doesn't like to be asked
    }
}
# Until a menu of that kind is open ('new', 'old', or 'any') and nothing changes in it any more. The new one shows "Loading..." where entries of packages are still to come. If that takes too long, Good is $false. What was there last is
# in Names, whatever kind it was.
function Wait-Menu([IntPtr]$Window, [string]$Kind) {
    $clock = [Diagnostics.Stopwatch]::StartNew(); $before = ''; $calm = 0
    while ($clock.Elapsed.TotalSeconds -lt 20 -and $calm -lt 4) {
        Start-Sleep -Milliseconds 250
        $old = Is-OldMenu
        $entries = @(Get-Entries $Window)
        $names = $entries.Name -join ' | '
        $right = $Kind -eq 'any' -or $Kind -eq $(if ($old) { 'old' } else { 'new' })
        if ($right -and $entries.Count -gt 2 -and $names -ceq $before -and $names -notlike '*Loading...*') { $calm++ } else { $calm = 0 }
        $before = $names
    }
    [pscustomobject]@{ Good = $calm -ge 4; Old = $old; Entries = $entries; Names = $names }
}
# A right-click there, which has to open a menu of that kind. Furl has to be in it once, and once behind "Show more options" if it is a new one. What was in them goes to the log, also if it was not the right menu.
function Test-Menus([string]$Where, [IntPtr]$Window, $Thing, [string]$Kind = 'new') {
    $look = {
        param($menu, $name)
        if ($menu.Good) { Check "${Where}: Furl is in $name once" (@($menu.Entries | Where-Object Name -ceq 'Furl').Count -eq 1) }
        else { Check "${Where}: $name is there and complete within 20 seconds" $false }
        "            $($menu.Names)"
    }
    if (!$Thing) { Check "${Where}: there is something to click on" $false; Picture "menus - $Where"; return }
    $r = $Thing.Current.BoundingRectangle
    [Desk]::Click([int]($r.X + [Math]::Min($r.Width / 2, 14)), [int]($r.Y + $r.Height / 2), $true) # on its picture: a wide row counts as the folder behind it
    $first = Wait-Menu $Window $Kind
    Picture "menus - $Where"
    $two = $Kind -eq 'new' -or ($first.Good -and !$first.Old)
    & $look $first $(if ($two) { 'the menu that opens first' } else { 'the menu' })
    if ($two -and $first.Good) {
        $more = $first.Entries | Where-Object Name -eq 'Show more options' | Select-Object -First 1
        if ($more) {
            [Desk]::Click($more.X, $more.Y, $false)
            $second = Wait-Menu $Window 'old'
            Picture "menus - $Where, more options"
            & $look $second 'the menu behind "Show more options"'
        } else { Check "${Where}: there is `"Show more options`"" $false }
    }
    1..3 | ForEach-Object { [Desk]::Press(0x1B) } # Esc
}
function Find-Thing([IntPtr]$Window, [string]$Type, [string]$Name) {
    $names = $Name, [IO.Path]::GetFileNameWithoutExtension($Name) # the desktop may still hide what kind of file it is
    for ($i = 0; $i -lt 40; $i++) {
        $found = $element::FromHandle($Window).FindAll('Descendants', (Is-A $Type)) | Where-Object { $_.Current.Name -in $names -and !$_.Current.BoundingRectangle.IsEmpty } | Select-Object -First 1
        if ($found) { return $found }
        Start-Sleep -Milliseconds 250
    }
}
function Select-Things($View, [string[]]$Names) { $how = 1 + 4 + 8 + 16; foreach ($n in $Names) { $View.SelectItem($View.Folder.ParseName($n), $how); $how = 1 }; Start-Sleep -Milliseconds 600 }

$shell = New-Object -ComObject Shell.Application
function Close-Folders { foreach ($w in @($shell.Windows())) { try { $w.Quit() } catch { } }; Start-Sleep 1 }
function Open-Folder([string]$Folder) {
    Start-Process explorer.exe "`"$Folder`""
    for ($i = 0; $i -lt 100; $i++) {
        Start-Sleep -Milliseconds 200
        $window = @($shell.Windows()) | Where-Object { try { $_.Document.Folder.Self.Path -eq $Folder } catch { } } | Select-Object -First 1
        if ($window) { [Desk]::Front([IntPtr]$window.HWND); Start-Sleep 1; return $window }
    }
    throw "Explorer does not show $Folder."
}

$kind = if ([Environment]::OSVersion.Version.Build -ge 22000) { 'new' } else { 'old' } # what opens first
$place = 'C:\furl\menus'
New-Item -ItemType Directory -Force "$place\twenty" | Out-Null
$names = 1..20 | ForEach-Object { '{0:d2}.txt' -f $_ }
$names | ForEach-Object { Set-Content "$place\twenty\$_" 'x' }
Set-Content "$place\one.txt" 'x'
$desktop = [Environment]::GetFolderPath('Desktop')
Set-Content "$desktop\on the desktop.txt" 'x'
$settings = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced'
Set-ItemProperty $settings HideFileExt 0
Set-ItemProperty $settings NavPaneExpandToCurrentFolder 1 -Type DWord # so the folder that is open is in the navigation pane as well
Close-Folders

$window = Open-Folder $place
Select-Things $window.Document 'one.txt'
Test-Menus 'a file in a window' $window.HWND (Find-Thing $window.HWND ListItem 'one.txt') $kind
Test-Menus 'a folder in the navigation pane' $window.HWND (Find-Thing $window.HWND TreeItem 'menus') $kind
Close-Folders

$window = Open-Folder "$place\twenty"
Select-Things $window.Document $names
Check 'twenty files are selected' ($window.Document.SelectedItems().Count -eq 20) $window.Document.SelectedItems().Count
Test-Menus 'twenty files' $window.HWND (Find-Thing $window.HWND ListItem '01.txt') $kind
Close-Folders

$shell.MinimizeAll(); Start-Sleep 2
$window = $shell.Windows().Item([uint32]8) # the desktop
Select-Things $window.Document 'on the desktop.txt'
Test-Menus 'a file on the desktop' $window.HWND (Find-Thing $window.HWND ListItem 'on the desktop.txt') $kind

$ask = "Add-Type -AssemblyName System.Windows.Forms; `$d = New-Object Windows.Forms.OpenFileDialog; `$d.InitialDirectory = '$place'; `$d.Title = 'Another program'; [void]`$d.ShowDialog()"
$other = Start-Process powershell.exe "-NoProfile -STA -Command `"$ask`"" -PassThru
$dialog = $null
for ($i = 0; $i -lt 100 -and !$dialog; $i++) {
    Start-Sleep -Milliseconds 200
    $dialog = $element::RootElement.FindFirst('Children', [Windows.Automation.PropertyCondition]::new($element::NameProperty, 'Another program'))
}
if ($dialog) {
    $handle = [IntPtr]$dialog.Current.NativeWindowHandle
    [Desk]::Front($handle); Start-Sleep 1
    Test-Menus 'a file in the file dialog of another program' $handle (Find-Thing $handle ListItem 'one.txt') 'any' # on Windows 11 (26300) that is the old one as well
} else { Check 'another program shows its file dialog' $false }
$other | Stop-Process -Force
Remove-Item "$desktop\on the desktop.txt"

<#
.SYNOPSIS
    Prints the right-click menu that Explorer makes of a key in the registry, submenus set in.

.DESCRIPTION
    For test.ps1 and tools\windows-test.ps1. The key takes the place of HKEY_CLASSES_ROOT, but only within this process, so nobody else gets to see it.

    With -Library, that is FurlMenu.dll, also what it has for the menu of Windows 11, after a line "Windows 11". It is asked as Explorer does it, but nothing has to be
    registered for that.

    With -OtherProgram it asks for the menu as file managers do. Then Windows 11 adds the entries of all packages that are installed.
#>
param([string]$Key, [string[]]$Files, [string]$Library, [switch]$OtherProgram)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

[ComImport, Guid("000214E6-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IShellFolder {
    void ParseDisplayName(); void EnumObjects(); void BindToObject(); void BindToStorage(); void CompareIDs(); void CreateViewObject(); void GetAttributesOf();
    void GetUIObjectOf(IntPtr window, uint count, [MarshalAs(UnmanagedType.LPArray)] IntPtr[] items, ref Guid id, IntPtr reserved,
        [MarshalAs(UnmanagedType.IUnknown)] out object made);
}
[ComImport, Guid("000214F4-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IContextMenu2 {
    void QueryContextMenu(IntPtr menu, uint index, uint first, uint last, uint flags);
    void InvokeCommand(); void GetCommandString();
    [PreserveSig] int HandleMenuMsg(uint message, IntPtr w, IntPtr l);
}
[ComImport, Guid("00000001-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IClassFactory { void CreateInstance(IntPtr outer, ref Guid id, [MarshalAs(UnmanagedType.IUnknown)] out object made); }
[ComImport, Guid("B63EA76D-1F85-456F-A19C-48159EFA858B"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IShellItemArray { }
[ComImport, Guid("A08CE4D0-FA25-44AB-B57C-C7B1C323E0B9"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IExplorerCommand {
    void GetTitle(IShellItemArray items, [MarshalAs(UnmanagedType.LPWStr)] out string title);
    void GetIcon(); void GetToolTip(); void GetCanonicalName();
    void GetState(IShellItemArray items, [MarshalAs(UnmanagedType.Bool)] bool mayTakeLong, out uint state);
    void Invoke(); void GetFlags();
    void EnumSubCommands(out IEnumExplorerCommand commands);
}
[ComImport, Guid("A88826F8-186F-4987-AADE-EA0CEF8FBFE8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IEnumExplorerCommand { [PreserveSig] int Next(uint count, out IExplorerCommand command, out uint got); }
public static class Explorer {
    [DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)] static extern IntPtr LoadLibraryW(string file);
    [DllImport("kernel32", CharSet = CharSet.Ansi, SetLastError = true)] static extern IntPtr GetProcAddress(IntPtr library, string name);
    delegate int GetClassObject(ref Guid type, ref Guid id, [MarshalAs(UnmanagedType.IUnknown)] out object factory);
    [DllImport("shell32", PreserveSig = false)] static extern void SHCreateShellItemArrayFromIDLists(uint count, IntPtr[] items, out IShellItemArray array);
    [DllImport("advapi32")] static extern int RegOverridePredefKey(IntPtr key, IntPtr by);
    [DllImport("shell32", CharSet = CharSet.Unicode, PreserveSig = false)] static extern void SHParseDisplayName(string name, IntPtr context, out IntPtr item, uint ask, out uint told);
    [DllImport("shell32", PreserveSig = false)] static extern void SHBindToParent(IntPtr item, ref Guid id, out IShellFolder folder, out IntPtr last);
    [DllImport("user32")] static extern IntPtr CreatePopupMenu();
    [DllImport("user32")] static extern int GetMenuItemCount(IntPtr menu);
    [DllImport("user32")] static extern IntPtr GetSubMenu(IntPtr menu, int index);
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetMenuStringW(IntPtr menu, uint index, StringBuilder text, int size, uint flags);

    static void List(IContextMenu2 from, IntPtr menu, string margin, List<string> lines) {
        for (int i = 0; i < GetMenuItemCount(menu); i++) {
            var text = new StringBuilder(300);
            GetMenuStringW(menu, (uint)i, text, text.Capacity, 0x400);
            if (text.Length > 0) lines.Add(margin + text.ToString().Replace("&", ""));
            IntPtr below = GetSubMenu(menu, i);
            if (below == IntPtr.Zero) continue;
            from.HandleMenuMsg(0x117, below, (IntPtr)i); // WM_INITMENUPOPUP: only now it gets its entries. Some of Windows itself want nothing to do with that, and say so.
            List(from, below, margin + "    ", lines);
        }
    }
    static void ListNew(string library, IShellItemArray items, List<string> lines) {
        IntPtr loaded = LoadLibraryW(library);
        if (loaded == IntPtr.Zero) throw new System.ComponentModel.Win32Exception();
        var ask = Marshal.GetDelegateForFunctionPointer<GetClassObject>(GetProcAddress(loaded, "DllGetClassObject"));
        Guid type = Guid.Empty, factoryId = typeof(IClassFactory).GUID, commandId = typeof(IExplorerCommand).GUID;
        object factory, made;
        Marshal.ThrowExceptionForHR(ask(ref type, ref factoryId, out factory));
        ((IClassFactory)factory).CreateInstance(IntPtr.Zero, ref commandId, out made);
        var menu = (IExplorerCommand)made;
        uint state, got;
        menu.GetState(items, true, out state);
        if ((state & 2) != 0) return; // ECS_HIDDEN
        string title;
        menu.GetTitle(items, out title);
        lines.Add(title);
        IEnumExplorerCommand below;
        menu.EnumSubCommands(out below);
        for (IExplorerCommand command; below.Next(1, out command, out got) == 0 && got == 1;) {
            command.GetTitle(items, out title);
            lines.Add("    " + title);
        }
    }
    public static List<string> Menu(IntPtr classes, string[] files, string library, bool otherProgram) {
        Guid folderId = typeof(IShellFolder).GUID, menuId = new Guid("000214E4-0000-0000-C000-000000000046");
        IShellFolder folder = null;
        List<IntPtr> items = new List<IntPtr>(), whole = new List<IntPtr>();
        foreach (string file in files) {
            IntPtr item, last; uint told;
            SHParseDisplayName(file, IntPtr.Zero, out item, 0, out told);
            SHBindToParent(item, ref folderId, out folder, out last);
            items.Add(last);
            whole.Add(item);
        }
        IShellItemArray array;
        SHCreateShellItemArrayFromIDLists((uint)whole.Count, whole.ToArray(), out array);
        int error = RegOverridePredefKey((IntPtr)unchecked((int)0x80000000), classes);
        if (error != 0) throw new System.ComponentModel.Win32Exception(error);
        // Explorer says both. Other programs leave out the second one, and then Windows 11 asks the packages as if this was the menu that opens first.
        const uint ItemMenu = 0x80, AsyncVerbState = 0x400;
        var lines = new List<string>();
        // Windows leaves out a package that takes too long, so it's the longest menu of five.
        for (int i = 0; i < (otherProgram ? 5 : 1); i++) {
            object made;
            folder.GetUIObjectOf(IntPtr.Zero, (uint)items.Count, items.ToArray(), ref menuId, IntPtr.Zero, out made);
            IntPtr menu = CreatePopupMenu();
            ((IContextMenu2)made).QueryContextMenu(menu, 0, 1, 0x7fff, otherProgram ? 0 : ItemMenu | AsyncVerbState);
            var now = new List<string>();
            List((IContextMenu2)made, menu, "", now);
            if (now.Count > lines.Count) lines = now;
        }
        if (!string.IsNullOrEmpty(library)) {
            lines.Add("Windows 11");
            ListNew(library, array, lines);
        }
        return lines;
    }
}
'@
$classes = (Get-Item -LiteralPath $Key).Handle
[Explorer]::Menu($classes.DangerousGetHandle(), $Files, $Library, $OtherProgram)

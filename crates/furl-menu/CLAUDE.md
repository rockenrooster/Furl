# The menu of Windows 11

`FurlMenu.dll`: Furl in the right-click menu of Windows 11, the one that opens first. The entry behind "Show more options" does not come from here, but from the registry
(`crates/furl-app/src/shell/explorer.rs`).

| File | What |
|---|---|
| `src/lib.rs` | what Explorer asks for, as COM objects |
| `src/entries.rs` | reads out of the registry what is to be shown, and makes the command lines |
| `src/explorer.rs` | what Explorer does for it: starts the app, and says what is selected |
| `installer/package` | the package that tells Windows about the library; `crates/furl-app/src/shell/package.rs` adds it and takes it away |

**It has no commands, texts or settings of its own.** It shows what the app has written into the registry for the other menu. So whoever changes a command there has changed it here, and what is switched
off in the settings is gone here as well. The test `the_menu_of_windows_11_has_the_same` of the app holds both together.

## Rules that are easy to break

- **One entry in each menu.** Old menus also show what is in packages, but they have the entry from the registry already. These are the one behind "Show more options" and those of other programs, such as file managers.
  So the library hides itself there (`GetState`). Two things tell it who asks:
  - Explorer says for its old menu that nothing may take long. The new menu doesn't say that, and neither do other programs.
  - Whoever shows the entry gives it a site. An old menu gives itself, which is an `IContextMenu`. The new menu gives the window, which is none (`is_old_menu`). If there is no site, or it doesn't answer, the entry is shown.
- **Explorer names 16 files at most** when it asks, however many are selected, and all of them only when somebody presses a command. So from 16 on the library asks the window what is selected (`NAMED`), and `Invoke` looks at all files again before
  it starts anything. Otherwise 16 archives and a text behind them would have "Unfurl here", and 1,000 archives a window each.
- **Nothing that takes long.** Explorer waits for `GetState`, and shows "Loading..." meanwhile. No file is opened: names are enough. Of more than 100 files only the first one is looked at.
- **The app is started by Explorer, not from here** (`explorer.rs`). What this process starts itself belongs to the package. Windows then may keep its files below AppData in another folder that nobody else sees, which for a program that unpacks files
  would be a disaster. The manifest forbids that, for the case that Explorer cannot be asked.
- **Nothing may panic through COM:** `guarded` around everything that does more than return a number.
- **It runs inside Windows processes, on every CPU that Windows 11 supports.** So it's built without AVX2 (`.cargo/no-avx2.toml`), and `build.ps1` checks that.
- **The library stays loaded** after a right click, for five seconds, on 22000 for minutes. So the installer gives it another name before it copies a new one, and the app ends the process that has it before the package goes: Windows
  itself would wait for 40 seconds.
- **Whoever changes the manifest** raises its version, there and in `package.rs`.

## Trying it

The tests of this crate use the library as Explorer does, on a registry of their own, and `installer/test.ps1` tries the whole of it with a package of another name. `tools/windows-test.ps1` right-clicks in the
real Explorer of a virtual PC: in a window, on the desktop, in the navigation pane and in a file dialog. How it looks, whether windows come to the front, and what several users of one PC see, only a real desktop
shows. Never add the package on a PC that is not yours: take a virtual machine, without a network, from the evaluation images of Microsoft. [What has been tried](../../docs/RESEARCH.md#the-right-click-menu-of-windows-11-29-december), and on which versions.

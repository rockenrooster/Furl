# The app

`FurlApp.exe`, for Windows alone, and in another build `Furl.sfx`, the program that self-extracting archives begin with. All of it stands in `lib.rs`, and `main.rs` only calls it, because `FurlNoAVX2.dll` has it as
well ([CPUs](../furl-engine/CLAUDE.md#cpus)). `docs/DESIGN.md` says how it looks, what it says and how it
behaves; read section 7 before you write a text that people see.

| Folder | What |
|---|---|
| `src/core` | `app.rs` holds the state; jobs, settings, drafts of new archives |
| `src/views` | the screens |
| `src/ui` | a small widget toolkit of its own; `src/gfx` draws, with Direct2D and DirectComposition |
| `src/shell` | what concerns Windows: the window (`window.rs` for every program, `furl_window.rs` for Furl), Explorer, drag and drop, screen readers, moving away from an old copy |
| `src/update` | the updater |
| `src/dev` | tools for work on the app: the fake engine, the stage, self-tests, pictures |

The window of Furl Backup is made of the same parts ([its guide](../furl-backup-app/src/window/CLAUDE.md)). What is `pub` in `lib.rs` is for that: `base`, `gfx`, `ui`, a part of `core` and `shell`, and with the feature `dev` the tools. What a program is for its window says the
trait `Program` in `shell/window.rs`. Nothing about Furl itself belongs into these parts.

Views know the window only as a `Host` (`ui/host.rs`): `shell/window.rs` is the real one, `dev/stage.rs` that of tests and pictures. All of this lives in one thread; calls of the
engine have threads of their own (`core/job.rs`, `worker.rs`) and report to it. A mistake inside leaves a line in `%LOCALAPPDATA%\Furl\crash.log`.
Somebody waits for every one of these threads: what it does goes through `or_error` (`core/worker.rs`), or a mistake there would leave the window waiting for ever.

## What people want from it

- Easy to read, and no space wasted. Everything that can be pressed shows clearly when the mouse is over it and when it is pressed, also with a contrast theme.
- One entry in the right-click menu of Explorer, "Furl", with everything else in its submenu. Never a second one. Windows 11 has two such menus, and each of them has it once: `shell/explorer.rs` writes it into the registry, and
  [crates/furl-menu](../furl-menu/CLAUDE.md) shows the same in the new menu, if `shell/package.rs` could add it to Windows.
- "Furl here" makes an ordinary archive, and asks nothing but whether to include what lies elsewhere, if links lead there. The kind that was chosen last is remembered, but never the self-extracting one: that is for one archive only.
- Nothing pops up by itself, nothing takes the focus, nothing is downloaded or installed without being told to.

## Work on it

```
python tools/app-test.py [NAME...]                                                    the self-test: drives the real window off screen, on a fake engine; --no-avx2: through FurlNoAVX2.dll
cargo run --profile quick -p furl-app --features mock -- --selftest [--only NAME]     the same in one go, or one part of it with every check that it makes
cargo run --profile quick -p furl-app --features mock -- --shot SCENE|all OUT         pictures of every state: look at them after a change
cargo run --profile quick -p furl-app --features mock -- --monkey [SECONDS] [SEED]    clicks, types and drags at random, and says where that panics
```

`--features mock` replaces the engine with `dev/mock_engine.rs` and made-up archives, `--features dev` does the same on the real one. Give a copy that you start `--settings FILE`, or it
takes the settings of whoever uses this PC.

## Rules that are easy to break

- The thread of the window, and whoever holds a lock that it needs, never calls `StopToken::stopped()`: that waits while a job is paused. They ask `cancelled()`.
- Views count in units of the layout, never in pixels. In the compact look (`gfx/density.rs`) a unit has fewer pixels, but text keeps its size and needs more units: multiply a width that
  is there for words by `room()`, and keep nothing that you have measured from one layout to the next. The self-test `labels` finds words that are cut off; `--shot all OUT --compact --cut`
  makes the pictures and names such words.
- Several windows have the same settings file, and each only reads it when it opens. So it is written with `Settings::save_changes`, which only takes along what this window has changed; a new field goes into its list.
- No `RefCell` may stay borrowed while a widget or a handler is called: it may come back to the same place.
- What somebody has opened has to be there as soon as possible, in the very first picture. The driver of a graphics card takes longer to load than all else together, so the processor draws at first, and the card takes over as soon as it can
  (`gfx/device.rs`). `Window::show` waits a moment for the archive before it draws. What loads libraries of Explorer, such as the helper for drag and drop, waits until somebody needs it, or until there is something to see. The part `pace` of the
  self-test says how long the start takes and what a frame of everyday things costs; `FurlApp.exe --first-picture ARCHIVE` does it for one start.
- Windows' recovery environment, where the USB stick of Furl Backup runs, has no DirectComposition. Every picture is drawn in memory there and copied with GDI (`Copied` in `gfx/device.rs`). Never go back to a swap chain for that window: after about 1,000 pictures, `dxgi.dll` of Windows 11 ends the program there (`docs/RESEARCH.md`, "A USB stick that restores a PC"). With `FURL_WITHOUT_COMPOSITION=1`, programs with the feature `dev` draw like that on every PC, and the self-tests have to pass both ways.
- Whatever is made for a graphics device goes by `Gfx::generation()`: there is a second one a moment after the start, and another one whenever a driver crashes. The last picture stands until there is a new one.
- Rows can come later than keys and clicks (`SYNC_LIMIT`). Whatever is selected has to be among the rows on the screen, and whoever takes "nothing selected" for everything looks whether that is what people were told.
- Every command in the registry says that it runs nothing (`RUNS_NOTHING`, "NoSmartScreen", which Windows documents nowhere). Without it Explorer takes "Furl here" for opening and asks first, for scripts and programs from the internet. Tried on Windows 11 26H2 with all ways to register an entry: a command, DelegateExecute and
  DropTarget all ask, and only this value and a library in Explorer do not. The entry in the new menu never asks, as `FurlMenu.dll` starts Furl itself.
- The image of a disk in an archive has a `Session` of its own, and `Session::around` is that of the archive. Its path (`backup.furl\C.vhdx`) is none on the disk: whoever wants a folder beside the archive, or its mark from the internet, takes `on_disk()`, and its `version` is that of the archive around it.
- Furl Backup shows a backup that lies on a server in Furl's own window (`show_from_elsewhere`). `App::only_reads()` is true there: whoever adds something that changes an archive, or leads to another page, hides it then. That program is another one than Furl, so nothing there may write to the registry.
- Two names are the same if `furl_engine::key_of()` says so: for Windows, and so for the engine, "Docs" and "docs" are one folder. `compare_names()` is only for the order of a list.
- Look for empty slices before they go to functions of Windows: a length of 0 often means "up to the next zero" there (`update/web.rs`, `trust.rs`).
- Never start the app with `--register`, `--clean-up` or `--leave-old-copy`, and do not switch on its integration into Explorer on a PC that is not yours. The self-tests use a
  pretended registry; only `installer/test.ps1` uses the real one, in a part of its own (`--below`), and cleans up.
- The programs' manifest (`crates/furl.manifest`) must not switch the character set of the process to UTF-8: old ZIP files and their passwords need the old ones.

**Languages**
- Every text that people read goes through `t!("...")` (`base/words.rs`), with the English text as its key; `t!("{} of {}", a, b)` fills in. Always whole sentences: put together from pieces they cannot be translated. A number with a word is
  `format::plural`, a tooltip with keys `words::with_keys`, an error `words::of_error`. Texts in tables and constants stay plain, and are looked up where they are shown (`words::of`).
- What is compared, or goes to the disk, the settings or the registry, is no text for people and never goes through `t!`: names of new archives and folders are the same in every language.
- Translations lie in `languages/zh-CN.txt`, two lines for each text. What is missing there stays English: `cargo test -p furl-app missing -- --nocapture` lists it. Whoever changes an English text changes its key there as well.
- Tests and pictures speak English, whatever Windows speaks. `--shot all OUT --language zh-CN --cut` makes the others.
- The command line, `Furl.sfx`, the entries in Explorer and the installer are only in English.

**The updater**
- It looks for the newest release on GitHub at every start and sends nothing but Furl's own version. First it only asks where the address of the newest release leads to: GitHub's
  interface for programs answers 60 questions an hour for everybody behind one address, so that one comes only when there is something newer.
- It trusts nothing but the signature of the manifest (`key.rs`), and downloads and installs only when told to.
- Furl Backup comes the same way (`Updates::with_backup`), with the installer of the newest release. Setup hears `/ADDBACKUP` then, and never `/TASKS` or `/MERGETASKS`: with these it takes the boxes as in a new installation, and would bring back what somebody has switched off.
- Nothing of it may slow the app down: the look comes four seconds after the window, in a thread of its own, and the banner (`views/update_banner.rs`) is only made when there is
  something to say. The view moves down for it when nobody has touched mouse and keyboard for a second (`Ui::hands_rest`). Whatever else moves the view by itself has to wait for that as well.
- Never change the key in `update/key.rs`, the AppId in `update/installer.rs` and `installer/Furl.iss`, or the names and fields of the manifest: copies that people have installed
  know no others and would never be updated again.

**Self-extracting archives**
- What one does on somebody's PC is decided by whoever starts it, never by the archive: it can suggest to open a file, and that is all.
- `Furl.sfx` is started among downloads, so it must not take libraries from its own folder (`resources.rs` and the first line of `main()`). A new dependency on a library of
  Windows other than kernel32, user32 and the like goes into the list there.
- It is built with the feature `extractor` and the profile `small`, without AVX2 (`.cargo/no-avx2.toml`), because it has no other files to fall back on. There `EXTRACTOR` is true, a constant, and cuts off every way to the rest of the app where it branches, so
  that the compiler leaves it out. `extractor.rs` starts it, `views/unfurl_view.rs` is its page. The app has that page as well (`App::unpack_itself`), for tests and pictures.
- Anything new in the app that the extractor can reach makes every such archive larger: look at the size of `Furl.sfx` (2.6 MB; 2.2 while it needed AVX2, 1.9 before the decoders of version 5 of the format).

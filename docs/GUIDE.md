# Using Furl

[Windows app](#windows-app) · [File Explorer](#file-explorer) · [Compression levels](#compression-levels) · [Version history](#version-history) · [Self-extracting archives](#self-extracting-archives) · [Command line](#command-line) · [Supported formats](#supported-formats) · [Links](#links) · [Installation and updates](#installation-and-updates) · [Linux](#linux) · [Limits](#limits)

## Windows app

**Furl files into an archive.** Drag files or folders onto the home screen. Give the archive a name. Choose a format and where to save it, then click **Furl**. You can also start with **Furl files** and use **Add files** or **Add folder**.

**Open an archive.** Drag one archive onto the home screen or click **Open archive**. Browse the folders, search by name or double-click a file to open it. The colored bar at the top shows the mix of file types.

**Unfurl files to a folder.** Click **Unfurl all** and choose a destination folder. If you only want some of the files, select them first. The button then says how many, such as **Unfurl 3**. You can also drag files out of the archive.

**Edit an archive.** Drag files into the open archive to add them. To remove an item from the archive, select it and click **Delete**. The original files on your computer stay where they are. Some formats are [read-only](#supported-formats).

| Home screen | New archive |
|---|---|
| ![Home screen with recent archives](images/home.png) | ![Choosing an archive format](images/create.png) |

While Furl works, the progress window shows CPU and memory usage. Click **Pause** to stop temporarily and **Resume** to continue. Choose **Background** to keep Furl running at a lower priority so other apps have first access to the CPU and disk.

In **Settings**, choose a light or dark theme or follow the Windows theme. You can also switch between English and Simplified Chinese, turn on **Compact UI**, set the default compression level and destination folder, and limit how many CPU threads Furl uses. **Test new archives** checks every new archive by extracting it once, before it replaces an old one.

## File Explorer

Right-click files or folders in File Explorer and open the **Furl** submenu.

| Command | What it does |
|---|---|
| **Furl here** | Creates an archive next to the selected files using your saved settings. |
| **Furl into an archive...** | Lets you choose a name, format and destination before creating the archive. |
| **Unfurl here** | Extracts files into the same folder as the archive. |
| **Unfurl to...** | Lets you choose where to extract the files. |
| **Test archive** | Checks a `.furl` archive for errors without saving extracted files. |

Furl shows progress in a small window. In **Settings**, choose how long the window stays open after a successful task.

![A small window showing extraction progress](images/small-window.png)

On Windows 11, look under **App extensions** if Furl isn't in the main menu. If you see **Customize menu**, you can use it to move Furl up. For the portable version, check **Show more options**.

## Compression levels

| Level | When to use it |
|---|---|
| **Fast** `-1` | You need to compress a large folder quickly. |
| **Balanced** `-2` | Start here for everyday use. This is the default. |
| **Maximum** `-3` | You want a smaller archive that still extracts quickly. |
| **Ultra** `-4` | You want the smallest archive and can wait longer to create and extract it. Extraction can take up to eight times as long as with Maximum. |

**Ultra is experimental.** To try it, turn on **Ultra level (experimental)** in **Settings**, then select **Ultra** when creating a `.furl` archive. Test important archives: turn on **Test new archives** in **Settings**, or add `--test` on the command line.

## Version history

A `.furl` archive can store multiple versions of a folder. Each time you save a version, Furl checks file sizes and modification dates and stores only the changes. If a save is interrupted, you can still open earlier versions.

Turn on **Keep versions** when creating the archive. To save another version, open the archive and choose **Versions** → **New version...**. Check the source files and folders before you save.

To restore an earlier version, select it under **Versions** and click **Unfurl to...**. Choose a new folder if you want to compare the restored files with your current copies. If you unfurl over your current files, Furl only writes the ones that are different. Deleting a version permanently removes any files stored only in that version.

To see what changed, select a version and click **Changes**. Furl compares it with the version before. Select two versions to compare them with each other.

<img alt="Version history showing the date and amount of data added by each backup" src="images/versions.png" width="640">

| Task | Command |
|---|---|
| Save a version of a folder | `furl s work.furl D:\Work` |
| Save a version and keep the five most recent versions | `furl s work.furl D:\Work --keep 5` |
| Save a version and keep one for each of the last 7 days, 4 weeks and 12 months. Days without a version don't count | `furl s work.furl D:\Work --keep 7d4w12m` |
| List saved versions | `furl v work.furl` |
| Show what changed in version 3 | `furl v work.furl 3` |
| Show what changed between versions 1 and 3 | `furl v work.furl 1 3` |
| Save files that are open in other programs too | `furl s work.furl D:\Work --shadow-copy` |
| Extract version 3 | `furl x work.furl -v 3 -o D:\Old` |
| Delete versions 1 through 9 | `furl f work.furl 1-9` |

**If a drive is disconnected or a file can't be read**, Furl reports the problem and reuses the previous copy when available. It skips automatic deletion for that backup, even if you specified `--keep`. If you're backing up multiple folders with the same name, some files may be available only in [earlier versions](ROADMAP.md#known-limitations).

**Files that are open in other programs**, such as an Outlook mailbox, often can't be read. Furl names each of them. On Windows, you can save them too: `furl s work.furl D:\Work --shadow-copy`. Windows then makes a shadow copy of the drive first, and Furl reads the files from there, all of them as they were at the same moment. This requires administrator privileges. Windows can't make shadow copies of some drives, such as USB sticks with FAT or exFAT and network drives. Furl reads the files there as usual and tells you which drives they are.

To save time, Furl only reads files that are new or may have changed. In [rare cases](ROADMAP.md#known-limitations), it can miss a change if the size and modification date stayed the same, for example on a network drive. Use `--read-all` to have Furl reread every file.

**To back up on a schedule,** use [Furl Backup](FURL-BACKUP.md). If you don't have it yet, open Furl's settings and click **Install** next to it. It can also save your whole PC, restore it from a USB stick, and keep the backups of several PCs in one place.

## Self-extracting archives

To share files with someone who uses Windows 10 or 11 and doesn't have Furl, choose **Self-extracting** (`.furl.exe`) as the archive format. The recipient runs the file, chooses a destination and clicks **Unfurl**.

You can suggest a file to open after extraction, such as `setup.exe`. To extract the files without opening the suggested file, clear **Open … afterwards** before clicking **Unfurl**.

A self-extracting archive is a Windows program. Windows may warn about the unsigned executable. To inspect the contents without running it, open Furl first and use **Open archive**.

<img alt="Self-extracting archive with a destination folder and an option to open harbour.exe" src="images/self-extracting.png" width="460">

Run `photos.furl.exe -?` for help.

**Silent extraction overwrites existing files without asking.** Choose an empty destination folder before running `photos.furl.exe -s -o D:\Restored`. With `furl x`, the `-s` flag has a different meaning. It skips existing files.

With `-s`, a self-extracting archive returns `0` for success, `1` for an error, `2` for invalid arguments and `3` if the password is missing or wrong.

## Command line

Run `furl` without arguments for the full command list. The examples use Windows paths.

| Task | Command |
|---|---|
| Create an archive or add files to it | `furl a photos.furl D:\Photos` |
| Create a self-extracting archive on Windows | `furl a photos.furl.exe D:\Photos` |
| Extract an archive | `furl x photos.furl -o D:\Restored` |
| List files | `furl l photos.furl` |
| Test an archive | `furl t photos.furl` |
| Delete entries matching a pattern | `furl d photos.furl "old/*"` |
| Show archive details | `furl i photos.furl` |

### Common options

| Option | Effect |
|---|---|
| `-1` through `-4` | Choose a [compression level](#compression-levels). `-0` stores files without compressing them. |
| `-p PASSWORD` | Encrypt a new archive or supply the password for an existing one. |
| `-x PATTERN` | Exclude matching paths. |
| `-t N` | Limit Furl to N threads. |
| `--background` | Let other apps use the CPU and disk first. |
| `--test` | Test a new archive before it replaces the old one. If anything is wrong, nothing changes. |
| `--links-outside skip` | Skip links that point outside the selected files and folders. |
| `--shadow-copy` with `furl s` | Also save files that are [open in other programs](#version-history). |
| `-s` with `furl x` | Skip existing files. |
| `-y` with `furl x` | Overwrite existing files without asking. |

**Exit codes** are `0` for success, `1` for an error or skipped files, `2` for invalid arguments and `130` for cancellation with Ctrl+C.

### Disk images on Windows

Disk imaging is experimental and requires administrator privileges for physical drives. Furl extracts the image as a virtual disk (`.vhdx`), but you can [get single files](#open-disk-images) without extracting it.

- `furl m backup.furl D:` saves an image of drive D.
- `furl m system.furl C: --disk` saves the entire physical disk that contains drive C. To do that on a schedule and restore the PC later, use [Furl Backup](FURL-BACKUP.md).
- `furl l backup.furl/D.vhdx` lists the files on the saved drive D.
- `furl x backup.furl/D.vhdx Users/Anna/letter.docx` gets one of them back. Add `-v 3` to get it from version 3 of the backup.

## Supported formats

Furl chooses the archive format from the file extension. For example, `photos.zip` creates a ZIP archive.

| Format | Open and test | Create and edit | Password support |
|---|---|---|---|
| Furl (`.furl`, `.furl.exe`) | Yes | Yes | Yes, including file names |
| ZIP | Yes | Yes | Yes, file names remain visible |
| 7z | Yes | Yes | Yes, including file names |
| TAR, TAR.GZ, TAR.BZ2, TAR.XZ | Yes | Yes | No |
| TAR.ZST | Yes | Windows 11 and Linux | No |
| ZPAQ | Yes, including all versions | No | Open encrypted archives, including file names |
| RAR, ISO, CAB, LZH, WIM, DEB, RPM, MSI and others | Yes | No | Open encrypted archives where supported |
| [Disk images](#open-disk-images): VHDX, VHD, VMDK, VDI, QCOW2, DMG and raw images | Yes | No | No |
| Individual gzip, bzip2, xz, zstd and lz4 files | Yes | No | No |

If an archive with a password only encrypts the files and not their names, as ZIP files do, Furl shows what's inside right away. It asks for the password when you extract, open or test something. `furl l` lists such archives without a password as well.

For formats such as TAR and ISO that lack checksums for file contents, **Test** can tell you whether Furl could read the files. It can't verify that every file is intact.

**ZPAQ archives can store versions too.** Browse, compare and extract them the same way as [versions in a `.furl` archive](#version-history). If a ZPAQ archive consists of several files, such as `backup_0001.zpaq` and `backup_0002.zpaq`, keep them in the same folder and open any one of them. Archives made with zpaqfranz work as well, except those encrypted with its `-franzen` option. JPEG files packed with its `-jpg` option come out right, but extracting them takes more than a minute per megabyte.

Furl reads ordinary ZIP files and ZPAQ archives directly. On Windows, it uses system libraries and the bundled [7-Zip](https://www.7-zip.org) library for other formats. Keep `7z.dll` in the same folder as Furl. Furl can also open 7z archives compressed with Zstandard.

### Open disk images

Furl opens virtual disks and images of drives like archives, so you can get single files out of them. Nothing has to be mounted, and Furl never changes the image. In the app, choose **Open archive** and then **Disk images** as the file type. A virtual disk that you drop on Furl gets furled like any other file.

- **Each partition is a folder** with a number and a name, such as `3 Windows`, or `3 Basic data partition` if the drive has no name. If there's only one, you see its files right away.
- **Furl can read** NTFS, FAT, ext2, ext3, ext4, HFS+ and APFS. A partition with something else on it, such as XFS, Btrfs, exFAT, ReFS or a drive locked by BitLocker, is listed as a single file, such as `2 Data (BitLocker).img`. Furl can't look into NTFS drives with sectors of 4 KB yet, which are rare.
- **Some files have to stay behind:** those that Windows has encrypted (EFS), deduplicated, compressed in its own way or keeps in the cloud. In a fresh Windows 11, that's about 500 of 150,000 files, for example the program files of OneDrive. Furl names each of them.
- **Snapshots** only contain the changes since another disk. Keep that disk in the same folder, and Furl shows the files as they were in the snapshot. That works for Hyper-V (VHD and VHDX), but not for VMware, VirtualBox and QCOW2.
- **VMware disks in several files:** keep them in one folder and open the one without a number, such as `Server.vmdk`.
- **Images in a `.furl` archive** don't have to be extracted first. In the app, double-click the image, and it opens in the same window. The arrow above the list takes you back to the archive. If you've opened an older version of the archive, you see the disk as it was then. In the command line tool, write the name of the image after the archive: `furl l backup.furl/D.vhdx`. That works for `l`, `x`, `t` and `i`, and for other archives in a `.furl` archive too. It takes a few seconds if the archive was made at the default level. With Maximum or Ultra, it can take a minute. If the archive has a password, `-p` is used for both. Snapshots and disks in several files have to be extracted before you can open them.
- Drives have no checksums. **Test** can tell whether Furl could read all files, but not whether they're intact.

## Links

On Windows, a link inside a folder can point to files outside it. The app shows those paths and asks whether to include the linked files. Choose **Leave out** to exclude them.

![Furl asks whether to include files outside the selected folder](images/links.png)

The command-line tool follows these links by default and reports them. Use `--links-outside skip` to exclude them or `--links-outside ask` for a prompt in an interactive terminal.

On Windows, Furl never creates links when it extracts an archive. If an archive in another format contains links, Furl skips them and lists them. On Linux, Furl stores links as links and creates them again when you extract the archive, also from other formats.

## Installation and updates

The Windows installer puts Furl in Program Files. You can add Furl to the right-click menu, associate `.furl` files with Furl, include other formats in **Open with**, and add the `furl` command to PATH. You can change Explorer integration later in **Settings**. To get [Furl Backup](FURL-BACKUP.md), tick it in the installer. You can run the installer again for that at any time. Updates don't add it by themselves.

By default, Furl checks GitHub for updates a few seconds after it starts. If there's a new version, a banner under the title bar tells you. Furl downloads the installer only when you choose **Update now**, and verifies it before installing it. **Later** hides the banner, and **What's new** shows the changes. You can turn off automatic checks in **Settings**. If you use the portable version, download the new release manually. Furl Backup isn't part of it.

To install an older version, uninstall the current one first. Check [archive compatibility](#limits) before downgrading.

## Linux

The command-line tool requires glibc 2.17 or later. Choose the x86-64 build for Intel processors since 2009 and AMD processors since 2011 (with SSE4.2 and POPCNT), or the ARM64 build for processors with CRC32 instructions. Keep `furl-no-avx2` in the same folder as `furl`, which needs it on processors without AVX2. It doesn't need additional archive libraries for `.furl` files. Support for other formats depends on `libarchive.so.13` and `7z.so`.

On Linux, `.furl` archives preserve file permissions and symbolic links. They don't preserve file ownership or access control lists.

## Limits

- **Compatibility.** Opening a `.furl` archive created by Furl 1.6 or later requires at least Furl 1.6. Newer versions can open all earlier archives. Adding a version to an older archive upgrades its format. You'll need Furl 1.6 or later to open it afterward.
- **Split archives.** Furl can open multipart archives but can't create them.
- **Damage.** If part of an archive is damaged, or the disk can't read it, Furl may lose the files stored there. It extracts everything else it can and lists the files it couldn't recover. TAR archives such as `.tar.gz` have no checksum for each file, so Furl can only tell you that the archive is damaged. Check the files that come out of it.
<!-- evidence: memory-used -->
- **Memory.** In a test with a 5.9 GB folder and 24 threads, Furl used 1.3 GB at Fast, 1.4 GB at Balanced, 2.2 GB at Maximum and 2.7 GB at Ultra. Extraction used up to 2.2 GB. Fewer threads need less memory: compressing 189 MB of programs at Balanced took 495 MB with four threads (`-t 4`) instead of 731 MB.
<!-- end -->
- **File metadata.** Furl keeps the date of the last change and basic attributes. It doesn't preserve creation dates, file ownership, access control lists, alternate data streams, extended attributes or hard link relationships.

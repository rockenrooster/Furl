# Using Furl Backup

[Your first backup](#your-first-backup) · [What your backups protect you from](#what-your-backups-protect-you-from) · [Getting files back](#getting-files-back) · [If your PC doesn't start any more](#if-your-pc-doesnt-start-any-more) · [Reinstalled Windows or a new PC](#if-youve-reinstalled-windows-or-have-a-new-pc) · [Old versions](#old-versions) · [Is a backup still good?](#is-a-backup-still-good) · [Keep backups on another PC](#keep-backups-on-another-pc) · [Shared folders](#shared-folders) · [If something goes wrong](#if-something-goes-wrong) · [Good to know](#good-to-know)

Furl Backup saves your drives or folders on a schedule. The first backup has everything, and each one after that only adds what's new. Backups run in the background, even when the window is closed, and every backup is an ordinary `.furl` archive that Furl opens.

To get it, [download `Furl-Setup.exe`](https://github.com/rockenrooster/Furl/releases/latest), run it and tick **Install Furl Backup**. If you already have Furl, click **Install** next to **Furl Backup** in Furl's settings. Windows asks for permission, and everything you've chosen for Furl stays as it is. Furl's own updates never add Furl Backup by themselves. Then open **Furl Backup** from the Start menu.

## Your first backup

Click **New backup** and answer four questions:

1. **What do you want to back up?** **Whole PC** saves complete drives with everything Windows needs to start. **Files and folders** saves just the ones you choose.
2. **Where should it go?** To a [backup server](#keep-backups-on-another-pc), or to a folder, such as one on a USB drive or in a [shared folder](#shared-folders). Don't use the drive that you're backing up: if it fails, the backup is gone too. A drive with NTFS is best, because FAT32 can't hold files larger than 4 GB.
3. **When?** The first backup starts right away, and the next ones every day at 9 PM, unless you choose something else. If your PC is off at that time, the backup starts soon after you turn it on. On battery, it waits until your PC is plugged in.
4. **How many old versions?** See [Old versions](#old-versions).

The icon in the taskbar, next to the clock, shows whether your backups are fine, one is running, or something needs your attention. Point at it to read more, or right-click it to start or pause a backup. Before pausing, Windows asks for an administrator. Windows may put it behind the small arrow there; drag it out to always see it. To hide it, click the gear in the window and turn off **Show an icon in the taskbar**. Your backups run either way.

Files that are open in other programs are saved too. If a file can't be read anyway, its last saved version stays in the backup, and the window shows which file it was.

Furl Backup doesn't follow links that lead out of the folders you've chosen, such as a Documents folder that's really on another drive. The window shows them, so you can add those places to the backup.

Backups have the lowest priority for the CPU and the disk, so you shouldn't notice them. To change that, open **Speed and priority**. You can also limit how many CPU threads a backup uses there. While it runs, you see its speed, how much memory it has used at most, and about how long it still takes. If a backup goes to a backup server, you can also limit how much of your network it uses.

Setting up or changing backups takes administrator rights. Everyone who uses the PC can see them and click **Back up now**. Only administrators and the person who set up a backup can stop it. A backup you've stopped doesn't start again by itself until the next one is due. The files in a backup are protected too: only administrators can change or delete it, and besides them, only the person who set it up can open it. Drives with FAT or exFAT, such as many USB sticks, can't protect files like that.

## What your backups protect you from

| What happens | Backup on a USB drive | In a shared folder | On a [backup server](#keep-backups-on-another-pc) |
|---|---|---|---|
| The drive in your PC fails | Yes | Yes | Yes |
| You delete or change a file by mistake | Yes | Yes | Yes |
| Ransomware or a hacker takes over your PC | Only if the drive isn't connected at that moment | No | Yes |
| Fire or theft | Only if the drive is somewhere else | Only if the other PC is somewhere else | Only if the server is somewhere else |

For important files, it's best to have two backups in different places. For example, set up a second one on a USB drive that you keep with a friend, and pause it while the drive is away.

After an attack, get your files back from a version made before it. The newest version may already have the encrypted files. [If a PC was hacked](#if-a-pc-was-hacked)

## Getting files back

Click **Open** next to a backup. Furl shows your files as they were in the newest version, and you drag out what you need. For an older version, click **Versions**. The backup stays as it is.

**If the backup is on a [backup server](#keep-backups-on-another-pc),** this works the same way, as long as that PC is on and connected to your network. If the connection breaks, Furl keeps trying and says so. On the PC that keeps the backups, you can also open them with Furl directly. Look in the folder that you chose there, or in **Furl Backups** inside it. Each PC has a folder with its name.

Backups go on while you get files back. The window keeps showing the version that was the newest when you opened it. If Furl says that the backup has changed since then, click **Open again** to see the newest files.

**If you need your files on another PC,** install Furl there and connect the drive with the backup. Your old PC has a folder with its name there, so open an archive such as `E:\Backups\Laptop\Documents.furl`. Windows may ask for administrator rights before it lets you in.

**If you need single files from a backup of the whole PC,** open the backup as usual. It has one large file for each disk, such as `Disk with C.vhdx`. Double-click that file, and Furl shows what's on the disk, without extracting all of it. Each partition is a folder, and your files are in the one with Windows, below `Users`. For an older version, click **Versions** first. The arrow above the list takes you back to the backup. Furl can't look into drives with ReFS, or into NTFS drives with sectors of 4 KB, which are rare. You can still unfurl the whole image of such a drive. [More about disk images](GUIDE.md#open-disk-images)

## If your PC doesn't start any more

With a backup of the kind **Whole PC** and a USB stick, you get everything back, also on a new drive: Windows, your programs and your files.

### Make the stick now, while everything works

1. Plug in a USB drive with at least 2 GB. Everything on it will be deleted.
2. Click **USB stick for emergencies** at the bottom of the window, choose the drive, and click **Make USB stick**. It takes a few minutes, and nothing is downloaded: Furl Backup uses the recovery environment that Windows already has on your PC.
3. Try it once: start your PC from it, as described below, and see whether it finds your backup. Then close the window, and the PC restarts. Nothing on your drives changes unless you click **Delete everything and restore**.
4. Keep the stick in a safe place. Make a new one if Furl Backup tells you that it's too old for your backups.

For a virtual PC, click **Save as an ISO file...** instead.

If a drive is locked with BitLocker, the stick needs its password or its recovery key to read backups on it. Write that key down somewhere outside of your PC.

### Restore your PC

1. Connect the drive with your backup. If the backup is in a shared folder or on a backup server, connect the PC with a network cable.
2. Plug in the stick, turn on the PC, and press the key for the boot menu right away, several times. It's often F12, F11, F8 or Esc. Choose the USB stick in that menu.
3. Furl Backup looks for backups on all drives. If yours isn't in the list, click **In a shared folder...** or **On a backup server...**. For a backup server, you also need a code: open Furl Backup on the server, go to **Backups of other PCs**, and choose **Restore this PC** in the menu of your PC.
4. Choose the backup and the version. If your files were encrypted or deleted, take a version from before that.
5. Choose the drive that your PC goes onto. **Everything on it will be deleted**, and you see once more what that is. The drive can be smaller than the old one if everything fits.
6. Click **Delete everything and restore**. Furl checks the whole backup first. If something is wrong with it, nothing is deleted. If the network fails later or a cable comes loose, you have 10 minutes to fix that, and Furl goes on by itself as soon as the backup is there again. After that, you have to start the restore again.
7. When your PC is restored, remove the stick and click **Restart**.

**If you didn't make a stick,** install Furl Backup on another PC and make one there. It has the drivers of that PC, so it may not find the drive or the network of yours.

**If you restore your PC onto a second one and keep using both,** remove the backup in Furl Backup on one of them and set up a new one there. Otherwise, both PCs add to the same backup.

**If you only backed up files and folders,** install Windows and your programs again. Then [get your files back](#getting-files-back) from the backup.

## If you've reinstalled Windows or have a new PC

Furl Backup on a fresh Windows doesn't know your old backups, but it can continue them. Then the old versions stay, and the next backup only adds what's new.

1. Click **New backup**, choose **Folder or USB drive**, and choose the folder where your backups are, the same one as before. Don't choose a folder inside it.
2. The backups that are there already appear below, such as "Laptop → Laptop - Whole PC, 23 versions, last one yesterday at 9:00 PM". Choose yours.
3. Check what's backed up. Furl Backup fills in the drives. For files and folders it only knows their names, so choose where they are now.
4. Look at **Old versions** as well. Your choice also goes for the versions that are already there, so a stricter rule deletes some of them.
5. Click **Continue backup**. If the backup is from a PC with another name, or has a version from the last 7 days, Furl Backup asks whether that PC still uses it.

If you've already set up a new backup with the same name there, it fails because the archive belongs to the old one. Remove the new one from the window first, then continue the old one.

Only one PC can add to a backup. If the old PC is still around and tries it again, Furl Backup there says that the backup is continued on another PC, and adds nothing. To back up both, start a new backup for one of them.

An archive with a password, a damaged one, or one from a newer Furl Backup can't be continued. The list says why. If there are other files in the same folder, move the backup into a new folder first: Furl Backup locks the folder with a backup, so you couldn't change those files any more.

**If your backups are on a backup server,** it has to know your PC first, because the old key is gone:

1. On the PC that keeps the backups, open **Backups of other PCs**. In the menu of your old PC, click **Connect a new PC to these backups**. You see a code that works once, for 10 minutes.
2. On your new PC, click **New backup**, choose **Backup server**, connect to the server and type the code. Type it only there: whoever uses this code gets all backups of the old PC.
3. Your old backups appear below. Choose the one you want to continue, and go on as above.

From then on the server refuses the old PC. Its versions stay, and so do the rule for old versions and the limit.

## Old versions

**7 days, 4 weeks, 12 months** means: one version for each of the last 7 days, one for each of the last 4 weeks, and one for each of the last 12 months. Days without a backup don't count. Everything from the last 24 hours stays as well, so you can go back to any backup of today. If a test finds damage in a backup, all of its old versions stay. On a backup server, that lasts until you click **OK, I've seen it** there. For a backup in a folder, it lasts until a later test finds nothing wrong.

**Backups that you start yourself with "Back up now" stay until you delete them,** whatever the rule says. They're marked as manual in the history and in Furl's list of versions. To let the rule decide about them too, turn off **Keep manual backups**. A backup server always keeps them. If somebody else who uses your PC starts a backup, the rule always decides about it, unless that person is an administrator. However many backups run in one day, Furl Backup keeps the last one, so they can't push out your older versions. Furl Backup deletes the others after the next successful backup. If a file couldn't be read this time, it deletes nothing, because an older version may have the last good copy.

**To delete a version yourself,** right-click **Furl** in the Start menu and choose **Run as administrator**. Open the backup from there, click **Versions**, select the version and click **Delete**. If you open the backup from Furl Backup's window instead, Furl mostly isn't allowed to delete anything in it. On a backup server, [only its owner can delete versions](#keep-backups-on-another-pc).

**To make your own rule,** choose **Custom...** at the end of the list, and type how many days, weeks, months and years you want. If you back up every hour, you can also keep some of the newest versions, such as the last 24, even if they're from the same day. The PC that keeps your backups has the same choice. Its rule goes for the backups of all your PCs.

## Is a backup still good?

Drives can lose data without anybody noticing. So Furl Backup tests your backups on USB drives, in folders and in shared folders by itself. When a backup is new, it unpacks every file in it and compares it. After that, it reads the whole backup once a month and compares it with its checksums, which shows whether anything has changed on the drive since. Each backup in Furl Backup says when that last happened:

- **Every file was tested on December 12:** every file was unpacked and compared.
- **The saved data was unchanged on January 11:** everything was read, and it's still what was saved.
- **Not every file has been tested yet:** your PC was never on long enough at a stretch. Furl Backup tries it again after your PC has been on for longer.

Tests run at the lowest priority, never on battery, and never while a backup is running. If you unplug the drive or turn your PC off, the monthly check goes on later where it was. While a backup is being tested, Windows may say that the drive is in use when you want to remove it.

If something is damaged, Furl Backup tells you once, and **damaged files** on the backup shows which ones they are. The files on your PC aren't affected. Make a new backup on another drive, and keep the damaged one until that's done: everything else in it is still good. A backup on a backup server is tested there.

Furl Backup can also come across damage while it makes a backup. It tells you then as well, and tests every file soon after that. Until the test finds nothing wrong, all old versions stay. If the backup is on a backup server, the drive there may be failing.

## Keep backups on another PC

One of your PCs can keep the backups of all the others. This is the safest way: **your other PCs can add and restore backups, but never delete them.** Even if one of them gets hacked, its old backups survive.

**On the PC that keeps the backups:**

1. Click **Keep backups for other PCs**, turn it on and choose a folder with plenty of space.
2. Click **Show a code**. It looks like `K7QF-2MXR` and works once, for 10 minutes. Click **Copy** if you want to send it to the other PC.

**On each of your other PCs:**

1. Click **New backup** and choose **Backup server**.
2. Pick your server from the list, or type its name or address, then type or paste the code. You don't need to type capitals or the dash.

Both PCs have to be on the same network, and it has to be set to **Private network** in the settings of Windows. The PC with the backups has to be on and awake whenever your other PCs back up.

The PC with the backups decides how many old versions stay and how much space each PC gets. It tests each backup when it's new, and then once a month. It tells you if

- a PC hasn't backed up for more than a week,
- a PC has used up its space,
- a backup is damaged,
- **far more data than usual is new, or more than half of the files are gone.** That's what ransomware looks like. Furl Backup then keeps all old versions until you've looked at the backup and clicked **It's fine**.

**To delete versions or a whole backup,** choose **Versions...** in the menu of a PC. You see all versions of its backups, and you can delete any of them, also the newest one and manual ones. That only works on the PC with the backups and takes administrator rights. Your other PCs can never do it. At least one version stays. If you delete a whole backup, that PC starts from scratch with its next backup.

Anyone who takes over the PC with the backups can delete them or read them. So it's best to use that PC for nothing else, give it a password of its own, and encrypt its disk, for example with BitLocker.

[How Furl Backup talks to the backup server](BACKUP-PROTOCOL.md) explains the details for people who want to check them.

### If a PC was hacked

1. Clean the PC, or set up Windows again.
2. On the PC with the backups, choose **Remove this PC** in the menu of the hacked PC. Its backups stay.
3. On the PC that was hacked, remove its old backup if it's still there. Then click **New backup**, open the list of servers, and choose **Disconnect**. If you've set up Windows again, there's nothing to remove.
4. Connect to the server with a new code and create the new backup. It gets its own folder on the server.

Get your files back from a version made before the attack.

## Shared folders

You can also back up to a shared folder on another PC or a NAS. If it has a password, Furl Backup asks for it once, and Windows stores it safely. Keep in mind that a PC that can write to a shared folder can delete everything in it, and so can anyone who hacks that PC. A backup server protects you from that.

## If something goes wrong

Furl Backup stays quiet as long as everything works. If a backup fails, it tries again after 10 minutes and after an hour. You get a message if that doesn't help, if there's been no backup for three days, or if one has been running for that long.

**The backup isn't there any more.** Mostly, the drive with the backup just isn't connected. Connect it and click **Back up now**, or wait for the next scheduled backup. If you moved or deleted the archive yourself, set up a new backup. If you deleted it with **Delete this backup** on your backup server, you don't have to: the next backup starts from scratch. Furl Backup never starts over without telling you, or you'd believe that your old versions are still there.

**This PC can't find the backup server.** Check that the other PC is on, awake and connected to the same network. If it has a new address, Furl Backup finds it by itself.

**To see how a backup has been going,** right-click it and choose **History**. It shows how long each run took, how much was read and added, and why one failed.

**To see which files have changed between two backups,** open the backup, click **Versions**, select one or two versions and click **Changes**. For a whole PC, Furl looks at the files on the drives and starts with your own. **All** shows those of Windows and your programs as well. There, a file counts as changed if its size or date is different. Furl can't look into drives that are locked with BitLocker.

**To find out what happened, and when,** look at the log: `C:\ProgramData\Furl Backup\Furl Backup log.txt`. It says when each backup began, how it ended and why one failed, when your PC was asleep, and much more. A PC that keeps backups for others also has a `Furl Backup Server log.txt`, in the folder with the backups. You need administrator rights to open them. They have names of backups, PCs, folders and files in them, but no passwords or codes, so read through a log before you send it to someone.

## Good to know

- Later backups of a **Whole PC** only read what has changed on the drive, so they're much quicker than the first one. Before that works, you may have to restart your PC once, and Furl Backup's window tells you if so. Choose **Restart**, not **Shut down**. The first backup after that still reads everything, and the ones after it are quick.
- Some later backups of a **Whole PC** read everything again. That happens after a power cut or a crash, because then nobody can be sure what has changed, and the first time your PC has hibernated or started with Fast Startup. Furl Backup also does it as a check, for the first time after 3 days and then every 30 days. If a check ever finds a change that was missed, Furl Backup tells you, and from then on it always reads everything. Drives with ReFS are always read completely. If you want that for all drives, turn off **Only read what has changed** under **Speed and priority**.
- Backups of **Files and folders** skip files that haven't changed. They keep the contents, the names and the date of the last change, but not the creation date or who may open a file. A backup of a **Whole PC** keeps all of that.
- **Whole PC** only works for drives with NTFS or ReFS. For other drives and for drive pools, choose **Files and folders**.
- Backups aren't encrypted, and neither is a PC after you've restored it. Turn BitLocker on again if you used it. To protect your backups from someone who takes the disk, encrypt the disk.
- Removing a backup from the window only ends the schedule. The archive stays where it is, also if you uninstall Furl.
- Furl Backup looks for updates once a day and tells you in its window. They also update Furl. To have them installed without asking, open the menu at the top right and turn on **Install updates automatically**.
- Furl Backup is always installed in Program Files, even if Furl is somewhere else, because it can read and write everything on your PC. If Furl is in a folder that everyone can change, Furl Backup can't update it. Update Furl from its own window then.
- Furl Backup runs on Windows 10 (version 1809 or later), Windows 11, and Windows Server 2019 or later.

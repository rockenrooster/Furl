# Using Furl Backup

[Your first backup](#your-first-backup) · [Getting files back](#getting-files-back) · [Old versions](#old-versions) · [Keep backups on another PC](#keep-backups-on-another-pc) · [Shared folders](#shared-folders) · [If something goes wrong](#if-something-goes-wrong) · [Good to know](#good-to-know)

Furl Backup saves your drives or folders on a schedule. The first backup has everything, and each one after that only adds what's new. Backups run in the background, even when the window is closed, and every backup is an ordinary `.furl` archive that Furl opens.

## Your first backup

Click **New backup** and answer four questions:

1. **What do you want to back up?** **Whole PC** saves a complete drive with everything Windows needs to start. **Files and folders** saves just the ones you choose.
2. **Where should it go?** To a [backup server](#keep-backups-on-another-pc), or to a folder, such as one on a USB drive. Don't use the drive that you're backing up: if it fails, the backup is gone too.
3. **When?** Every day at 9 PM, unless you choose something else. If your PC is off at that time, the backup starts soon after you turn it on. On battery, it waits until your PC is plugged in.
4. **How many old versions?** See [Old versions](#old-versions).

Files that are open in other programs are saved too. If a file can't be read anyway, its last saved version stays in the backup, and the window shows which file it was.

Furl Backup doesn't follow links that lead out of the folders you've chosen, such as a Documents folder that's really on another drive. The window shows them, so you can add those places to the backup.

Backups have the lowest priority for the CPU and the disk, so you shouldn't notice them. To change that, open **Speed and priority**. For a backup server, you can also limit how much of your network a backup uses.

Setting up or changing backups takes administrator rights. Everyone who uses the PC can see them and click **Back up now**. Only administrators and the person who set up a backup can stop it. The files in a backup are protected too: only administrators can change or delete it, and besides them, only the person who set it up can open it. That doesn't work on drives with FAT or exFAT, such as many USB sticks, because these don't know who may do what.

## Getting files back

Click **Open** next to a backup. Furl shows all versions of it, and you drag out what you need. The backup stays as it is.

Backups of a whole drive work the same way: open the drive in the archive, then look for your files.

## If your PC doesn't start any more

Make a USB stick now, while everything works. With it, you can restore the whole PC later, also to a new drive.

1. Plug in a USB drive with at least 2 GB. Everything on it will be deleted.
2. Click **USB stick for emergencies** at the bottom of the window, choose the drive, and click **Make USB stick**. It takes a few minutes, and nothing is downloaded: Furl Backup uses the recovery environment that Windows already has on your PC.
3. Keep the stick in a safe place. Make a new one if Furl Backup tells you that it's too old for your backups.

To restore your PC, plug in the stick, turn on the PC, and press the key for the boot menu. It's often F12, F11, F8 or Esc. Furl Backup then looks for backups on all drives. If yours is in a shared folder or on a backup server, connect the PC with a network cable and click **In a shared folder...** or **On a backup server...**. For a backup server, you also need a code: open Furl Backup on the server, go to **Backups of other PCs**, and choose **Restore this PC** in the menu of your PC.

Before anything is deleted, you see what's on the drive that you've chosen, and Furl checks the whole backup. The new drive can be smaller than the old one if all your files fit.

The stick only restores backups of the kind **Whole PC**.

## Old versions

**7 days, 4 weeks, 12 months** means: one version for each of the last 7 days, one for each of the last 4 weeks, and one for each of the last 12 months. However many backups run in one day, it only counts once, so they can't push out your older versions. Furl Backup deletes the others after the next successful backup. If a file couldn't be read this time, it deletes nothing, because an older version may have the last good copy.

## Keep backups on another PC

One of your PCs can keep the backups of all the others. This is the safest way: **your other PCs can add and restore backups, but never delete them.** Even if one of them gets hacked, its old backups survive.

**On the PC that keeps the backups:**

1. Click **Keep backups for other PCs**, turn it on and choose a folder with plenty of space.
2. Click **Show a code**. It looks like `K7QF-2MXR` and works once, for 10 minutes.

**On each of your other PCs:**

1. Click **New backup** and choose **Backup server**.
2. Pick your server from the list, or type its name or address, then type the code.

Both PCs have to be on the same network, and Windows has to treat it as a private one.

The PC with the backups decides how many old versions stay and how much space each PC gets. It tests every new backup once, and then all of them once a month. It tells you if

- a PC hasn't backed up for more than a week,
- a PC has used up its space,
- a backup is damaged,
- **far more data than usual is new, or more than half of the files are gone.** That's what ransomware looks like. Furl Backup then keeps all old versions until you've looked at the backup and clicked **It's fine**.

Anyone who takes over the PC with the backups can delete them or read them. So it's best to use that PC for nothing else, give it a password of its own, and encrypt its disk, for example with BitLocker.

[How Furl Backup talks to the backup server](BACKUP-PROTOCOL.md) explains the details for people who want to check them.

### If a PC was hacked

1. Clean the PC, or set up Windows again.
2. On the PC with the backups, take the hacked PC off the list. Its backups stay.
3. On the hacked PC, remove its old backup, disconnect the server, and connect to it again with a new code.
4. Set up a new backup. It gets its own folder on the server.

Get your files back from a version made before the attack.

## Shared folders

You can also back up to a shared folder on another PC or a NAS. If it has a password, Furl Backup asks for it once, and Windows stores it safely. Keep in mind that a PC that can write to a shared folder can delete everything in it, and so can anyone who hacks that PC. A backup server protects you from that.

## If something goes wrong

Furl Backup stays quiet as long as everything works. If a backup fails, it tries again after 10 minutes and after an hour. You get a message if that doesn't help, if there's been no backup for three days, or if one has been running for that long.

**The drive isn't connected.** Connect it and click **Back up now**, or wait for the next scheduled backup.

**The backup isn't there any more.** Furl Backup never starts over without telling you, because you'd believe that your old versions are still there. If you moved or deleted the archive yourself, set up a new backup.

**This PC can't find the backup server.** Check that the other PC is on and connected to the same network. If it has a new address, Furl Backup finds it by itself.

## Good to know

- Backups of whole drives need a drive with NTFS. For other drives and for drive pools, choose **Files and folders**.
- Backups aren't encrypted, and neither is a PC after you've restored it. Turn BitLocker on again if you used it. To protect your backups from someone who takes the disk, encrypt the disk.
- Removing a backup from the window only ends the schedule. The archive stays where it is.
- Furl Backup always lies in Program Files, also if you install Furl somewhere else, because it may read and write everything on your PC. If everyone can change the folder of Furl, Furl Backup doesn't install updates by itself. Update Furl as usual then.
- Furl Backup runs on Windows 10 (version 1809 or later), Windows 11, and Windows Server 2019 or later.

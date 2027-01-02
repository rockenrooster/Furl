# How Furl Backup talks to the backup server

This page is for people who want to check how old backups stay safe, or who want to look for holes. The code is in [`crates/furl-backup`](../crates/furl-backup), and it's meant to be short enough to read.

## In short

- **A PC can list its own backups, read them, and add a version.** To restore a PC that's gone, somebody can read its backups with a code from the server's owner, and nothing else. There's no request to delete, overwrite or rename anything, so nobody can send one.
- **The server checks every new version before it counts.** If an earlier version is missing or different, the server refuses the new one, and the backup stays as it was.
- **Both sides know exactly who they're talking to.** You type a code once, and from then on each remembers the other's certificate.

So whoever takes over your PC can read its backups and add junk to them. The versions that are already there stay as they are.

## The connection

TCP on port 47820 and TLS 1.3 or 1.2, as Windows provides it. Each side makes a key for itself (ECDSA, P-256) and a certificate for that key. The key stays in Windows' key store, which doesn't hand it out. A certificate alone is worth nothing: TLS makes both sides prove that they have the key for it. Nobody else signs these certificates, and the names and dates in them mean nothing. All that counts is the fingerprint, the SHA-256 of the whole certificate.

- If the server's fingerprint isn't the one that the PC remembers, the PC says nothing and ends the connection.
- If the server doesn't know the PC's fingerprint, the PC can send a code, and nothing else.

### The code

1. The server shows a code of 8 letters and digits, such as `K7QF-2MXR`. It works once, for 10 minutes and 5 tries.
2. You type it on the PC. Both sides make 32 bytes from it with PBKDF2 (HMAC-SHA-512, 1,000,000 rounds). The salt is the fingerprint of the PC, followed by the fingerprint of the server.
3. The PC sends the first 16 bytes and its name. If they're right, the server remembers the PC and answers with the other 16. If those are right, the PC remembers the server.

Someone in between has other certificates, so what they hear from one side is worth nothing on the other. They'd have to find the code from it, out of a million million, while the PC waits for an answer. It gives up after 30 seconds. Every wrong code is reported to whoever looks after the server.

### Reading the backups of a PC that is gone

If a PC is broken or stolen, its key is gone too. So that you can still restore it, the server's owner can choose "Restore this PC" in the menu of that PC. The server then shows a code of the same kind, and whoever types it can read the backups of this one PC.

- It works like the code for a new PC: once, for 10 minutes and 5 tries, with the same proof on both sides. Neither code works in place of the other.
- Whoever has typed it can list, open and read, and the server refuses everything else.
- The server only keeps it in memory: for 24 hours after the last connection, and never longer than until it restarts. The owner sees that somebody can read there, and can end it at any time with "Stop restoring".
- "Stop restoring" and "Remove this PC" also cancel a code for that PC that nobody has typed yet.
- If you remove a PC by deleting its `fingerprint.txt`, nobody who has used such a code can connect any more either.
- If the network fails during a restore, the other side connects again with the same key, for up to 10 minutes, and asks for the missing piece once more. It only goes on if the archive is still the same: the same size, and the same first 12 KB, where the header and both pages are. Nobody has to type another code.

### A new PC for the backups of an old one

If you have a new PC, or have installed Windows again, the old key is gone, but the backups can go on. In the menu of the old PC, the server's owner chooses "Connect a new PC to these backups". The server then shows a code of the same kind, and the PC that uses it gets the folder of the old one.

- For the PC, it's an ordinary code, and it sends the same messages as always. Only the server knows what a code is for, and only its owner decides that. No request asks for another PC's folder, and an ordinary code always leads to a new one, whatever name the PC sends.
- It works once, for 10 minutes and 5 tries. "Remove this PC" also cancels it.
- The server replaces the fingerprint in the folder as a whole. From then on, it refuses the old key, ends its connections, and ends any restore from this folder that somebody has started with a code.
- If the new PC has a folder of its own there already, that one goes if it's empty. If there are backups in it, the server refuses, and nothing changes: otherwise these would belong to no PC.
- The PC lists the backups in its folder and continues the one that somebody chooses. Old versions, limits and warnings stay as they were.

### Finding the server

So that nobody has to type an address, a PC can ask its whole network by UDP, also on port 47820. The question has 256 bytes: `Furl Backup? (1)`, then zeros. A server answers with `Furl Backup: (1)`, the number of its port (2 bytes), and its name.

Anyone on the network can ask, and anyone can answer, so nothing depends on it. The first time, the server still has to know the code. After that, it needs the certificate that the PC remembers. An answer is never longer than the question, so servers can't be used to flood someone else.

## Messages

All numbers are little endian. First, each side sends 16 bytes, the PC before the server:

| At | Size | |
|---:|---:|---|
| 0 | 6 | `FURLBK` |
| 6 | 2 | the version of this protocol, 1 |
| 8 | 2 | the oldest version that this side also speaks, 1 |
| 10 | 2 | the latest version of the [`.furl` format](FORMAT.md) that it knows |
| 12 | 4 | the version of Furl |

These 16 bytes stay the same in every version of the protocol. If the two can't work together, both know which of them needs an update.

After that, the PC asks and the server answers, one thing at a time. Every message starts with a byte for its kind and 4 bytes for the size of what follows. Whoever sends a kind that doesn't exist, or more than its limit, is disconnected before the server sets aside any memory for it.

| Kind | Request | What follows | Answer |
|---:|---|---|---|
| 1 | connect with the code | the 16 bytes, then the name of the PC, up to 200 bytes | the other 16 bytes |
| 2 | list | nothing | for every backup: its size (8 bytes), the length of its name (1 byte), its name |
| 3 | open to read | the name of a backup, up to 200 bytes | its size, without what a PC is adding just now |
| 4 | open to add a version | the name of a backup | the end: where the next data goes |
| 5 | start a new backup | a name that isn't used yet, or whose backup the server's owner has deleted | the end |
| 6 | read | a position (8 bytes) and a size (4 bytes), up to 1 MB | the data |
| 7 | add | the end so far (8 bytes) and up to 1 MB of data | nothing |
| 8 | let it count | a page of 4096 bytes, as [the format](FORMAT.md#versioned-archives) describes it | the new end |
| 9 | about the server | nothing | how much this PC can still save there (8 bytes), and how many versions the server keeps: the last ones, then one each for so many days, weeks, months and years (4 bytes each) |
| 10 | read the backups of a PC that is gone, with the code for that | the 16 bytes | the other 16 bytes |

An answer has kind 0 if all went well. Any other kind is a no, followed by a sentence for people: 2 not there, 3 already there, 4 in use, 5 disk full, 6 bad sector, 7 damaged, and 1 for everything else, such as a version that's against the rules.

Data goes to the end of the archive on the server's disk, right behind what's there, but it doesn't count yet. If the connection breaks, the server cuts it off again.

## When a new version counts

An archive with versions only ever grows. New data goes behind the old, and then a new page takes the place of the older one of two. That page says where everything is. So the server only has to make sure that the new page still leads to everything the old one led to. It opens the archive the way the new page describes it and accepts the page only if

- it's a page exactly as Furl writes it, and the next one in the count;
- it ends where the data ends that this connection has sent;
- there's exactly one more version, with the next number, and **every earlier version is the same in every detail**;
- **every group of contents that was there is the same in every detail**, including where it lies;
- everything new lies in the data that this connection has sent, and nothing overlaps;
- the server can read the new lists, they don't build on more than 31 others, and there's enough memory for them.

Then the server writes the data to the disk, notes the new page in a file beside the archive, and replaces the older page. Each step has to be on the disk before the next one starts.

**If the power fails in between,** the server puts things in order the next time a PC wants to add something. Data that doesn't count yet is cut off. If the page is only half written, the server takes it from the file beside the archive and checks it once more, as if the PC had just sent it.

**If the newest version is damaged in any other way,** the server doesn't accept anything new for this backup and tells whoever looks after the server. New data would lie over the damaged version, and perhaps there's still a way to rescue it.

## How old versions are deleted

Only the server deletes old versions, by a rule that nobody can change over the network, such as one version a day for a week and one a month for a year. Everything from the last 24 hours stays all the same. So does every version whose comment says that somebody has started it by hand. A hacked PC could say that of all its versions: then more stays than necessary, never less, and the limit for each PC still counts. It goes by the server's own clock. If a PC is just reading a backup, perhaps to restore all of its files, the server leaves this backup alone and tries again the next day. After a week it ends the connection. The date in a version comes from the PC, and a hacked PC could make good versions look old.

If more than a quarter of a new version is new, or if it has less than half of the files of the one before, the server deletes nothing until its owner says that all is well. That's what it looks like if ransomware has encrypted or deleted files. This doesn't notice somebody who knows how Furl Backup works: how many files there are, and how much is new, is what the PC says, and a hacked PC can lie about it or send its changes bit by bit. The versions from before then stay as long as the rule says. That's why a rule always has days, weeks, months or years in it, and never only a number of versions: a hacked PC could push out all good ones by adding that many new ones.

**The owner of the server can also delete any version, or a whole backup,** in the Furl Backup window on that PC. There is no message for that in this protocol, and there never will be: a PC can't ask for it, whatever it sends. The window asks the service on the same PC, and that only listens to administrators. If a PC is adding to the backup or reading it, nothing is deleted, and the owner can try again later. Versions are numbered on, so no number is ever used twice.

If the owner deletes a version that looks like an attack, the next version that's still there counts as unusual from then on. It may have the same encrypted files, and on its own it would look harmless.

**A PC only starts from scratch if the owner has deleted its backup there.** The server notes that in a file beside the archive, before the archive goes. The next time the PC wants to add a version (4), the server says no, with a sentence that says so, and the PC asks for a new backup (5) on a new connection. Without that file, the server refuses a new backup in place of one that's gone, and the PC tells people that the backup isn't there any more. The file goes when the first new version counts.

## What the server can do on its PC

The part that listens to the network runs as a Windows service with an account of its own. That account can write to the folder with the backups, and to nothing else that Windows protects. The firewall lets it in on private networks and at work, and only while "Keep backups for other PCs" is on.

The settings are made in the Furl Backup window on that PC, and only by administrators. Windows says who is asking, not the window. Everyone else who is signed in there can look and start backups, but doesn't see the code for a new PC. A backup can only be stopped by administrators and by the person who set it up.

Every backup is unpacked and checked once when it's new, and then once a month. If something is wrong with a backup, its owner hears about it.

While somebody is adding to a backup or reading one, the PC with the backups doesn't go to sleep by itself. As soon as no backup is open any more, it may.

## Opening a backup on the PC it belongs to

To get single files back, people open the backup in Furl's window on their PC. That window runs without administrator rights and never gets the PC's key. It asks the Furl Backup service on the same PC through a named pipe, and the service reads for it over its own connection.

- **The service only does two things for a window:** open to read (3) and read (6), with the same messages as above. Any other message ends the connection. Nothing that a window sends is passed on to the server.
- **The window says the number of a backup, not its name.** Which archive that is, and on which server, is in the settings of the service.
- **Only administrators and the person who set up the backup can read it.** Windows tells the service who is asking, and it checks this for each connection. An administrator who hasn't confirmed the question from Windows counts as everyone else.
- **Limits:** 4 windows at a time and 2 for each person, 10 seconds to take an answer, and a minute without a request. Then the service closes the connection, and the window gets a new one when it needs it. So the server doesn't stay awake for a window that's only open.

A PC can add a version while somebody reads, because new data goes behind everything that counts. Whoever reads keeps seeing the version that was the newest when the connection began, and nothing of the new one: the server reads the header and the pages when the backup is opened, and answers from that. If a new connection finds another state, the window has to open the backup again. Old versions stay while somebody reads, for up to a week, as described above.

## On the server's disk

Every PC has a folder of its own, and no request leads out of it.

| File | |
|---|---|
| `Furl Backup Server.json`, beside the folders of the PCs | the rule for old versions, the limit for each PC, which versions the owner has confirmed, and when each backup was tested. If this file is damaged, the server neither accepts nor deletes anything |
| `fingerprint.txt` | the fingerprint of the PC. Without this file, the server doesn't know the PC any more; its backups stay |
| `NAME.furl` | an ordinary `.furl` archive with versions, which you can open on the server |
| `NAME.deleted` | the owner has deleted this backup, and its PC may start a new one. It goes as soon as that has a version |
| `NAME.pages` | the page of every version that's still there. Old versions that go by the rule never include the newest one, so its page stays. Each has 8 bytes in front: the date and time by the server's own clock, as Windows counts it (steps of 100 ns since 1601) |

## Limits

| | |
|---|---|
| Connections from PCs that the server doesn't know | 32 at a time, 30 seconds each |
| Connections of one PC | 8 at a time |
| PCs that add to the same backup | 1 at a time |
| Backups of one PC | 1,000 |
| Space for one PC | as much as the server's owner allows |
| A connection that's dead, for example because the cable is out | noticed within half a minute |

## What this can't prevent

- **Someone who has taken over a PC can read that PC's backups.** The PC needs to, or it couldn't restore anything. It never sees those of other PCs.
- **They can spoil the backups that come later**, for example by saying that a file hasn't changed when it has. So once the PC is clean again, start a new backup.
- **They may have copied the PC's key.** Windows doesn't hand it out, but with administrator rights there are ways around that. Then they can go on reading and adding from another PC on your network. So once the PC is clean again, delete its `fingerprint.txt` on the server, and connect it with a new key and a new code. Its old backups stay on the server, and nobody can reach them over the network any more.
- **They can use up the space that this PC has on the server.** The owner can set a limit for each PC. At the limit, the server takes nothing more from that PC, deletes nothing, and tells its owner. Without a limit, a hacked PC can fill the whole disk, and then there's no room for the backups of other PCs.
- **Whoever gets a code for restoring a PC can read all its backups**, and could keep a copy. So only give it to somebody who may see everything on that PC.
- **Whoever gets a code for a new PC gets all backups of the old one.** They can read them and add versions, and the old PC is locked out. They still can't delete or change anything that's there. If that has happened, remove the PC on the server, or connect the right PC with a new code: the wrong one is refused from then on. So type this code yourself, on the new PC.
- **Someone who has taken over the server can do anything.** The backups on it aren't encrypted by Furl, and the server refuses archives with a password, because it couldn't check them.
- **Someone who uses the PC with the backups, even without administrator rights, may be able to move the folder away.** They can't read, change or delete what's in the folder that you've chosen, as Furl Backup locks it. But if it lies in a folder that everyone can change, they can rename that one while no PC is connected, and put another one in its place. The server notices that after its next start at the latest. It doesn't keep the folder open all the time, because you couldn't safely remove the drive then. So choose a folder at the top of the drive, as Furl Backup does if you choose a whole drive.
- **Someone on your network can use up the tries for a code.** The server shows that it happened, and you ask it for a new code.

## Check it yourself

`cargo test --profile sizes -p furl-tests --test server` plays a PC that someone has taken over, with all of Furl to make its lies look right. `cargo fuzz --only server` goes on from there with random lies for as long as you like, and `cargo fuzz --only attacks` also lets the power fail on the server at any moment. If you find something, [SECURITY.md](../SECURITY.md) explains how to tell us without telling everyone else.

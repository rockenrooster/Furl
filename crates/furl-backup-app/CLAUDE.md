# Furl Backup, the app

One program, `FurlBackup.exe`. What it does depends on its first word:

| Started as | Runs as | Does |
|---|---|---|
| (nothing) | whoever opens it | the window |
| `--service` | the system | schedule, backups, settings |
| `--back-up` | the system, one process for each backup | one backup; the service tells it which one through a pipe |
| `--test` | the system, one process for each test | tests one backup in a folder or on a drive, in the same way |
| `--server` | an account of its own with few rights | keeps the backups of other PCs ([furl-backup](../furl-backup/CLAUDE.md)) |
| `--tell TEXT` | whoever is signed in | shows one message from the service, in the language that they have chosen in Furl |
| `--tray` | whoever is signed in, without administrator rights | the icon beside the clock, one for each of them |
| `--pause NUMBER on\|off` | an administrator, after Windows has asked | pauses one backup or lets it go on, for the icon, and shows nothing |
| `--open NUMBER NAME` | whoever is signed in, without administrator rights | Furl's window with a backup that lies on a server, which the service reads for it |
| `--ask` | anybody | one message to the service from stdin, for `tools/backup-test.ps1` |
| `--stick` | the system, in Windows' recovery environment | the window of the USB stick, which restores a PC |
| `--install`, `--stop`, `--remove` | an administrator | for the installer |

From the schedule to the disk:

- `when`: when a backup is due; `keeper`: which one is next, and what people have heard. Plain functions of a pretended clock.
- `profile`: what is backed up, where to, and how; `store`: the files of the service.
- `service`: the loop; `job`: the process for a backup; `run`: the backup itself; `network`: the way to a server.
- `tester`: which backup in a folder is tested next, and what is known about it, also a plain function of a pretended clock; `tested`: the process for that, and the test itself, which the server uses as well.
- `existing`: backups that are at a place already and belong to no job here, so that somebody can continue one.
- `changes`: whether the next backup of a whole PC may read only what has changed, and the file with what the engine knows about the last one; `events`: what Windows says about its starts, and where the journals of the drives are. At each shutdown that is written down (`Starts::end`), and from the next start on it says which files nobody has open any more.
- `host`: looks after the backups of other PCs: old versions, a monthly test, warnings. What its owner deletes goes on in a thread of its own, one at a time, and a test of that backup gives way. What is suspected of a version (`Settings::suspects`) only goes once that version has gone: without it the rule takes the good ones before it. No old version goes as long as there is a warning about damage, and in folders `Service::rule_now` sees to that.
- `model`: what window and service tell each other, and the only thing that the window knows; `said`: the same as text; `pipe`: how it gets there; `office`: answers the window.
- `readers`: who reads a backup on a server through the service just now.
- `rescue`: finds backups and the disks in them, for the USB stick; `stick`: does for its window what this PC really can. The window (`window/rescue.rs`) only knows the trait between them, so tests have a PC that isn't there.
- `make`: makes the stick, out of this PC's own recovery environment; `drivers`: which drivers go along; `iso`: the same as an ISO file; `bitlocker`: unlocks drives when the PC has started from the stick.
- `reach`: keeps a backup that is a file readable while its drive or the network is gone for a moment.
- `notes`: what the stick writes into its log, `Furl Backup stick.log` on the stick. Never a name, an address or anything that somebody has typed.
- `tray`: the icon beside the clock, and how it comes and goes; `window/tray.rs`: its signs, words and menu, all without Windows.
- `windows`, `tell`, `shares`, `find`: services, messages, folders on other PCs, servers on the network.

## Rules

- **The service can read and write everything, so it believes nobody.** Who may change something, Windows says (`pipe::is_from_administrator`), never the window. Whatever a new command does: what could somebody without rights get out of it?
- Links that lead out of the folders of a backup aren't followed. Whoever can write to such a folder could otherwise get a copy of files that they must not see.
- **No window gets the key of this PC.** It asks the service to read, which does that and nothing else, for whoever may (`pipe::let_read`, `furl_backup::pass`). Backups go on meanwhile: only `forget` needs an archive alone, and the server spares readers there. A window that asks for nothing for a minute loses its connection all the same, as the server can neither tidy up nor sleep as long as it has one. `Readers::send_away` is for a backup that is taken off the list. The log has a line when somebody begins to read and when he ends, never one for each request.
- **Folders with backups are locked** (`locked.rs`): only the system and administrators change them, and whoever has set the backup up may read them. On a second drive, Windows would let everybody do everything. A link in the place of such a folder is refused, or the rights of something else would change. So is a folder that somebody without rights has made: as long as he has it open, he can take all of that back. And so is an archive in there that somebody without rights has put there before (`locked::is_ours`): it stays his, and he could read whatever comes into it.
- **A folder in which people have other files is never locked** (`locked::would_lock_others`), or they couldn't change these any more: neither to continue a backup nor for a new one.
- **The program only lies where administrators alone can change it** (`locked::is_safe_for_programs`): `--install` refuses any other folder, and the service doesn't update Furl if that lies in one, as Setup runs what is there.
- **Old versions go by the date, and never by a number alone** (`profile::goes_by_date`). Whoever can make five versions in five minutes would get rid of all good ones.
- No password and no key ever goes into a file, a command line or a message. Windows keeps them.
- **Whatever the services do is a line in their log** (`log.rs`): without it nobody finds out why something went wrong on another PC at night. Only administrators get at it. Of what people type it has one of our own words (`said::word_for`), never more. Nothing waits for the log, and tests have none unless they call `log::begin`.
- What can't be read isn't written over, and what isn't understood isn't guessed: profiles, settings of the server, and every message between window and service.
- **Two PCs never add to the same archive.** Every version has the number of its backup and that of its job (`run::Mark`). Whoever continues a backup keeps the first and gets a new second one, and `run::prepare` refuses to add behind a version of another job. The window only says which folder and file somebody has chosen: whose it is, the service reads itself.
- A backup that is gone is never begun anew without a word. That would look as if all was well.
- **Only `make::onto` erases a drive**, a USB drive that somebody has confirmed, and it looks once more right before whether that is still the same one, with nothing on it that he hasn't read of (`Seen`). The stick itself restores with `furl_engine::restore`, which has its own checks.
- **The drive with the backups must never look like any other.** As long as the settings can't be read, there is no stick (`Office::stays`). A folder that isn't there says nothing about the drive that has its letter now, so every drive is searched for backups (`rescue::Own`): with this PC's own it's refused, and others are named. What couldn't be searched says so. There are two searches: `rescue::look_in` finds a backup quickly for whoever wants one back, and leaves out a lot. Before something is erased only `Own::look_on` counts, which leaves out nothing: "nothing found" is only said if all of it was looked at.
- **The recovery environment for the stick is the one that Windows uses** (`make::recovery`), never one that only has the right name: on a second partition, anybody could put one there, and it would run with all rights.
- **A backup that is gone for a moment never ends a restore,** wherever it is: the old contents of the drive are gone by then. Everything on the stick opens backups with `Stick::open`, and behind that is `furl_backup::Lasting`. Whether a file is gone or only a place in it is bad, no error code says for certain, so `reach` looks whether the file is there.
- **Nobody waits for the other service** (`office::Beside`): all that comes from the network goes there, so it may hang or be taken over. It's asked aside, people see what it has said last, and only `changes_kept` is held while it starts or stops. `watch_server` has a thread of its own, or this PC's backups would wait as well.
- Whatever a window asks for anew, the old answer goes at once, and so does what was chosen from it. An answer that comes too late is thrown away.
- On the stick, backups on a server are opened one at a time, and only for as long as somebody reads them (`Visit::open`). The code works once, so nothing that goes wrong may end the `Visit`.
- **"Tested" is only said of a backup of which every file was unpacked and compared.** After that it's read once a month and compared with its checksums, and that is called "unchanged". If the PC is never on for long enough for the first one, it's only read, and the window says that not every file was tested.
- **If the archive itself is among what a backup has skipped, that is damage, and no file that couldn't be read** (`run::tell`). In a folder it goes to the tester, which tests every file soon (`Tester::came_across`), and for a server people hear of it from the report.
- **A test is never in the way.** It ends before a backup begins, as `forget` needs the archive alone, and one that doesn't end within a minute is ended. What it has read stays in `tests.json`, and whatever makes no sense in there means that it begins anew. A drive that isn't there, or that is in use, says nothing about the backup.
- **A test reads from the drive, and not from the memory of Windows** (`furl_engine::past_the_cache`): right after a backup that would only say that the memory is good.
- **In doubt everything is read.** `changes::decide` is the only place that allows less, and it takes proof: every shutdown since the last backup was a proper one. A new reason for doubt goes in there, with a line in its test. If the monthly check ever finds a change that was missed, that backup always reads everything from then on.
- **The icon never stands in the way of an update.** Setup may run as the system, and then it reaches no window of whoever is signed in. So `--stop` rings an event that each icon has made (`tray::send_all_away`), and ends one that doesn't go. `--remove` ends every process of this program that people have (`tray::end_all`), or its file would stay, and goes on whatever goes wrong before that. Neither goes by the event alone: anybody can make one for any process, so session 0 with the services and backups is left out. After Setup, the service starts it for everybody who is signed in (`WITH_ICONS`), as only the system can do that; Setup never starts it itself, or it would run as the system. At sign-in Windows does, by the value in `Run`.
- `--pause` can be started by anybody with any words. It takes a number and on or off and nothing else, never a path or a text, and the service checks the rights as always. Whatever else the icon may do with administrator rights one day has to be as small.
- The icon has the lowest priority, but for its menu and whatever it starts (`tray::in_a_hurry`). Nothing in there may wait for the service, and nothing of the window's drawing may be loaded.
- Nothing disturbs: lowest priority by default, no message as long as all is well, and each problem is told once. Only a backup that has been stopped ends at normal priority, as somebody waits for it.
- Tests stay away from real drives, services, the firewall, saved passwords and the network. `office::Around` is there for that. Services and the firewall are only tried in a virtual PC: `tools/backup-test.ps1`, and the USB stick with `tools/stick-test.ps1`.

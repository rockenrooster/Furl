# The window of Furl Backup

`docs/DESIGN.md`, section 9, says what it shows and how it behaves; read section 7 before you write a text. The toolkit is that of Furl's app ([its guide](../../../furl-app/CLAUDE.md), and its rules count here as well). Nothing in here may be a second copy of something in there.

| File | |
|---|---|
| `app.rs` | asks the service, sends commands, knows which page is there |
| `backups.rs`, `edit.rs`, `others.rs`, `silent.rs` | the pages |
| `versions.rs` | the page with the versions of another PC; the list itself is Furl's own (`VersionList`) |
| `connect.rs`, `sign_in.rs` | the dialogs that connect this PC to a server, and the service to a folder of another PC |
| `say.rs` | everything that is said about a backup, a server or a PC. No widgets |
| `tray.rs` | the same for the icon beside the clock: its signs, its tooltip and its menu |
| `parts.rs` | small widgets, and `Stack`, `Line` and `Panel`, which put things in their place |
| `reader.rs` | Furl's own window for a backup on a server, and the line above it that says what is in the way |
| `letters.rs` | connected drive letters, which the service doesn't have |
| `pretended.rs` | a service that is none, with every state there is |
| `dev.rs`, `dev/` | pictures, self-test and random clicker, only with the feature `dev` |

## Work on it

```
python tools/app-test.py --backup [NAME...]                                               the self-test, off screen, on the pretended service
cargo run --profile quick -p furl-backup-app --features furl-backup-app/dev -- --shot SCENE|all OUT [--cut]   pictures of every state: look at them after a change
cargo run --profile quick -p furl-backup-app --features furl-backup-app/dev -- --shot-reading SCENE|all OUT    the same of a backup on a server in Furl's window (`dev/reading.rs`)
cargo run --profile quick -p furl-backup-app --features furl-backup-app/dev -- --monkey [SECONDS] [SEED]      clicks and types at random
cargo run --profile quick -p furl-backup-app --features furl-backup-app/dev -- --pretend                      the window itself, without a service
```

## Rules that are easy to break

- **The window never waits for the service, for a disk or for a network.** Questions and commands go through `App::look` and `App::act`, each in another thread. What looks at a path does so in another thread as well (`Card::open_archive`): a folder on a network can take half a minute to say that it's not there.
- **Nothing is drawn while nothing changes.** The service is asked every second, and mostly says the same. `App::news` only tells the page if something is different, or if another minute has begun, as "today" is not for ever. The part `resting` of the self-test notices a page that draws anyway.
- **News keep what is there:** cards are only made for new backups, or the focus and an open menu would be gone every second. A page with a form takes nothing from the news that somebody may have changed.
- **`may_change` is only for the look of things.** The service decides who may do what, and the window must be of no help to whoever wants to get around it.
- **A profile that is changed goes back with everything that it had**, also with what the form doesn't show, such as `exclude`. `Draft` keeps it for that.
- **A password goes to the service and nowhere else.** The field is empty again after every try, and no message, log or setting ever has it.
- **Every new text needs a Chinese one** in `languages/zh-CN.txt` of this crate, unless Furl's own file has it. The service only speaks English, and so do the server and the stick's helpers: `words::of_any` looks up their whole sentences, also those within others, here and for messages of Windows (`in_their_language`). So they need a Chinese one too. Two unit tests say which are missing.
- The clicker draws with the processor. It makes a graphics device for every run, and the driver of a graphics card can crash after some hundreds of them.
- Whatever has a new state gets a scene in `dev.rs`. The parts `words...` of the self-test take all scenes at every scale and find words that have no room.

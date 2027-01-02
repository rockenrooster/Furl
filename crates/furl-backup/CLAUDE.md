# The backup server, and how PCs talk to it

Both sides of Furl Backup, as a library: no window, no service and no schedule. [docs/BACKUP-PROTOCOL.md](../../docs/BACKUP-PROTOCOL.md) has the protocol and the rules, for people who want to check them. Whoever changes one of these changes that page as well.

**What it's for:** whoever takes over a PC gets nowhere near the backups that are there already. Everything from the network is hostile, also with the right certificate and right checksums. This is the only part of Furl that listens on a network, so it has little code, nothing clever, and nothing that isn't needed. When in doubt it refuses.

| File | |
|---|---|
| `check.rs` | whether a new version may count. The heart of it |
| `kept.rs` | an archive on the server that somebody adds to: the only place that writes to one |
| `serve.rs`, `server.rs` | what a PC may ask for; who is there, and what the owner of the server should hear of |
| `tidy.rs` | deletes old versions, by the rule of the server's owner and the server's clock, and whatever that owner wants to have gone |
| `wire.rs` | the messages and their limits |
| `pairing.rs`, `identity.rs`, `tls.rs`, `net.rs` | the code, the key of a PC, TLS, sockets. The last three only on Windows |
| `far.rs` | the PC's side: an archive on the server as a file for the engine (`MadeUp`) |
| `pass.rs` | lets a program on the PC that has no key read one backup through one that has it |
| `lasting.rs` | an archive for somebody who only reads, such as the USB stick: if it's gone, on a server, in a shared folder or with its drive, it is opened again |

## Rules that are easy to break

- **There is no request that deletes something or writes over it, and there never will be one.** Only the server takes versions out, with `forget`, between `alone_with()` and the end of its result: a PC that somebody has taken over never closes its connection by itself. What the owner deletes by hand (`delete_versions`, `delete_backup`) waits for nobody and ends no connection (`alone_now`). `serve.rs` must never know these names.
- **A PC begins anew only if `NAME.deleted` is there** (`kept::DELETED`), and only `kept::delete` writes that, before the archive goes. It stays until the first version counts, as that can break off. Any other way in which an archive disappears is an error for the PC.
- **Whoever takes out an unusual version hands the suspicion on** (`suspects_without`): what was encrypted is new in one version only, and the one after it has the same files and looks harmless. That is written down before anything goes.
- **`check` compares everything of the earlier versions, field by field** (`PartialEq` of `Edition` and `Group`). Whoever adds a field to one of these gets that for nothing. Whoever adds a shelf to a page adds it to `sheets_of`, or nobody checks where its sheets lie.
- **A new version of the format** needs the server to write the header, as only it writes in front of the first data. Until then, an archive on a server stays at its version.
- **The order in `Kept::commit`** is what makes it survive a power failure: data, `.pages`, the page, with a flush behind each. `newest` relies on it: if the newest page can't be read, the last one in `.pages` is the same page as a whole, and goes through `check` once more. If the last one there is older, no PC has sent the lost page: the server itself was taking versions out, and the state before that is whole. In every other case it refuses.
- **No memory before the size has been compared with the limit**, and for a stranger never more than 32 KB. To check a version of 4 TB with a million files and 1,000 earlier versions takes 1.4 seconds and 1.2 GB (`tests/server/large.rs`), so `check` first looks whether there is room for everything that it has to open. If not, that's `Errc::OutOfMemory` and not a rule that somebody has broken: the owner would hear that the PC may be hacked.
- **Whoever only reads an archive opens it with `kept::open`.** On Linux nobody else would know of it otherwise (`File::held`), and `forget` would move everything while somebody reads.
- **A lost connection is `Errc::Io` with the `os_code` 0, and nothing else is.** The engine takes some codes that Windows has for a timeout for bad sectors, so no code of a socket may get into an error (`far::lost`). And what the server says is never taken for a lost connection (`Said::error`).
- **What a code is for only the server knows** (`pairing::What`), because its owner has asked for it: a new PC, reading the backups of one, or a new PC in place of one (`hand_over`). A PC says the same with each of them, so nothing that it sends can lead to another PC's folder. Whoever changes which PC a folder belongs to holds `Server::changes`.
- **`pass` carries out two requests itself and passes nothing on.** Whoever adds one there has to ask what somebody without rights could do with it.
- **Somebody can read an archive while a PC adds a version to it.** So `Opened` keeps the header and both pages as they were at first, and its size is where everything ends that counts, and not where the file ends: whoever reads must never get a new page together with the old end, and whoever comes back during a backup has to find the same as before. Only `forget` needs an archive alone.
- **Only whoever reads goes on after a lost connection** (`Lasting`), on a new one and with the same request. Before that it compares the start of the archive, as the server may have moved everything meanwhile. Whoever adds begins anew.
- **The PC with the backups stays awake as long as an archive is open** (`serve::Awake`), and a connection alone doesn't count. So whoever reads closes what he doesn't need: nobody can take old versions out of it either.
- **`forget` and `end_reading` also take back a code for that folder**, and `let_read` looks for the PC once more after it has let somebody in: the two can happen at the same moment.
- **After anything has gone wrong, the PC says nothing else on this connection** (`Link::line`), and after a failed `Add` or `Commit` the server closes the archive. Nobody goes on in the middle.
- **`shutdown()` doesn't wake a thread that already waits for the other side,** at least not on Windows. `hang_up` also cancels what it waits for.
- **What a backup is, one rule decides** (`kept::size_of`, `serve::name_of`): for the list, for the count, and for whoever opens or begins one. Windows doesn't care about upper and lower case, so `Notes.FURL` is one there, and a folder never is. Compare names with `key_of` and `key_of_path`, never as they are.
- **An answer of the server that says "I don't know you"** makes people connect their PC again. So it has to be certain (`Server::who_is`).

## Trying it

`crates/furl-tests/tests/server.rs` has a hacked PC (`Rogue`), forged versions with right checksums (`Forged`), lines that break after any byte and servers that lie. `tests/served.rs` runs all tests for versions through a PC, the protocol and a server. The stage `server` of the fuzzer does all of that at random, and one of its `attacks` lets the power fail on the server at any moment.

- Only on 127.0.0.1 with a port that Windows chooses, and never an entry in the firewall.
- Keys lie in the key store of Windows, also those of tests. `Somebody` deletes its own when it goes. If a test is killed, its key stays: `certutil -user -csp "Microsoft Software Key Storage Provider" -key` shows it as `furl-test-...`, and `-delkey` deletes it.
- Two tests take minutes and only run by hand: `tls::tests::a_connection_that_lasts` (30 million messages with one key) and `large::a_thousand_versions_and_a_million_files`.

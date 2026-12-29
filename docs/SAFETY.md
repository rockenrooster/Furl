# Is it safe to open an archive from somebody else?

An archive can be made to attack whoever opens it. This page says what such an archive can try with Furl, what stops it, how that is tested, and what Furl cannot do for you. Whether your own files are safe with Furl is another
question: [Is anything lost?](HOW-IT-WORKS.md#is-anything-lost)

## In short

- To open an archive runs nothing that is in it, and changes nothing outside of the folder that you choose.
- Whoever sends you an archive can still send you a harmful program in it. Furl is no virus scanner. Extract first, then think before you open.
- **Furl is young, and nobody from outside has examined it who does that for a living.** What stands here has been tested by its own project, and read by some of the people who use it.

## What an archive can try

| It tries | What Furl does |
|---|---|
| to write outside of the folder, with names such as `..\..\Startup\x.exe` or `C:\x` | Such parts of a name lose their meaning: everything lands below the folder that you have chosen |
| to use names with a meaning for Windows, such as `CON`, `NUL` or `file.txt:hidden` | They get another name that is an ordinary one |
| to lead out of the folder through a link (Linux) | Links are made last, when all files are in place, and nothing is written through one that is there already. On Windows no links are made at all |
| to replace one of your files | You are asked first. In scripts nothing is replaced without `-y`. An older file only goes when the new one is complete and its checksum is right |
| to take all memory, with a few bytes that claim to be huge | Every number is checked before anything is made of it, and parts of a `.furl` archive have a fixed largest size. If memory runs out all the same, the job ends with an error |
| to keep Furl busy for ever | Such places have limits, and `Cancel` works within a fraction of a second |
| to fill the disk | It can. The archive says before how large its files get, and the app and `furl l` show it. There is no limit that Furl sets by itself |
| to look like something else in a list, with hidden marks or line breaks in names | They are shown as what they are |
| to make Furl read or write memory where it must not | See the next part |

- **What comes from the internet stays marked.** Windows marks downloads, and warns before programs from there run. Files out of a marked archive get the same mark.
- **An archive that unpacks itself is a program.** Whoever starts one has to trust whoever made it. Furl opens such archives without starting them: right-click, Furl. Those that Furl makes ask where the files go, take no libraries from the
  folder that they lie in, and can only *suggest* a file to open afterwards.
- **Passwords.** With a password nobody can read or change the contents unnoticed. Without one, whoever can change the file can change what is in it. Checksums only find accidents. [More](HOW-IT-WORKS.md#passwords)

## Memory

Furl is written in Rust, which rules out many of the mistakes that make archivers dangerous. But not all: for speed, the innermost loops use code in which Rust does not check every access (`unsafe`). That is
where a clever archive could get at something, so that is where most of the tests are:

- **A fuzzer** makes archives that are wrong on purpose but have the right checksums, so that they get as far as possible. It changes every kind of number in an archive, damages files of other kinds, refuses memory at any moment, lets disks fail, and
  cancels jobs in the middle. It runs for every change on GitHub, on Windows and on Linux, and longer before a release.
- **Guard pages:** with `--guard`, every block of memory ends at a page that nobody may touch. A single byte too far ends the program.
- **AddressSanitizer** watches every access while the codecs run and while damaged archives are opened (`tools/sanitize.py`).
- These tools are tested themselves: they get mistakes made on purpose and have to find them.

**Other people's code.** 7z, RAR and many rarer kinds go through `7z.dll`, the library of 7-Zip, some others through the library that comes with Windows or Linux. A mistake there is one in Furl as well. For what the library of the system cannot unpack itself it would start another program, such as an `lz4.exe` that lies in the current folder; Furl leaves out all these
parts of it, and a test puts programs of many such names everywhere and sees that none is started. Furl uses the version of `7z.dll` that comes with it, and
takes a new one with its own updates. Furl's own code reads `.furl`, ordinary ZIP files, GZIP and LZ4.

## Updates

Furl asks GitHub at most once a day for a newer version, if you leave that switched on, and sends nothing but its own version. An update is only taken if its signature fits the key that is built into Furl, and
it only downloads and installs when you say so. The programs do not have a signature that Windows knows, which costs money every year; so Windows may say "unknown publisher".

## What it does not do

- It does not run in a sandbox: Furl may do whatever you may do.
- It does not look for viruses. Files are written as they are, and the virus scanner sees them then.
- An archive with a password shows how large it is, and that Furl made it.
- Whoever can write to an archive and has an older copy of it can put that back, also with a password, and nothing in the file tells. With versions, the date of the newest one shows it.

## Found something?

[SECURITY.md](../SECURITY.md) says how to tell us without telling everybody else. To try it yourself: `cargo fuzz --only attacks`, and [DEVELOPMENT.md](DEVELOPMENT.md#testing) for the rest.

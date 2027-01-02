# Security

## Which versions get corrections

Only the newest release. Furl can update itself, and it opens all archives that older versions have made.

## Reporting a problem

**Please do not describe it in public.** Use [Report a vulnerability](https://github.com/rockenrooster/Furl/security/advisories/new) on the Security page:
only the owner of the project can read that.

What helps:

- the version (`furl` alone prints it), and Windows or Linux;
- an archive or a small script that shows it, with nothing private in it;
- what somebody could do with it, and what you have only read in the code but not tried.

You will hear whether it can be confirmed, and when a correction is out. Whoever has found it is named in the commit, unless they do not want that.

What an archive can try, and what stops it, stands in [docs/SAFETY.md](docs/SAFETY.md).

## What counts

- An archive that makes Furl run something, or write outside of the folder that somebody has chosen, or read or write memory where it must not.
- A password that protects less than `docs/FORMAT.md` says.
- An update that is accepted without the right signature.
- A PC that can delete or change old versions on a backup server, or read the backups of another PC there ([how it's meant to work](docs/BACKUP-PROTOCOL.md)).
- Somebody without administrator rights who can use Furl Backup to read, change or run something that they otherwise couldn't.

An archive that Furl refuses, or a crash that does nothing else, is an ordinary mistake: an issue is right for that. Some things look like a hole and are none; they stand in [CONTRIBUTING.md](CONTRIBUTING.md#intentional-behavior-and-compatibility-constraints).

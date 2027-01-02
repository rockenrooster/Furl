# Furl: app design

To furl is to roll up a sail. The app is built around that one picture.

## 1. The roll (signature element)

An archive is drawn as a **roll**: a ribbon wound into a spiral, seen from the end, with a short flat tail.
The ribbon is striped along its length by what is inside the archive (text, code, programs, pictures, sound,
other), in proportion. So every archive has its own recognisable roll.

Where it appears:

| Place | Size | Behaviour |
|---|---|---|
| Job view | 220 px, less in a low window, 76 px in the small one | Creating: a long flat ribbon is wound up from the right as progress rises. Extracting: it unrolls, and at the end the whole ribbon lies flat in the middle, every stripe on show. Testing: the roll stays wound, what has been read lights up along the ribbon. Failed: it stops and its colours fade. |
| Archive header | 56 px | Still. The archive's fingerprint. Rotates a few degrees on open, once. |
| Recent list, title bar | 20 to 28 px | Still, simplified to three turns. |
| App icon | 16 to 256 px | Coral roll with a cream inner turn on a deep ink rounded square; the ribbon runs in from the right edge. `.furl` files get a sheet of paper with the same roll. |

Drawing: Archimedean spiral, constant ribbon thickness, thin gap between turns, round tail end, a soft one-step
darker shade on the underside of each turn. The light comes from above, so the shade sits along the lower edge
everywhere, on the flat ribbon too. Flat colour, no bevels, no gloss, no drop shadow under the roll. Small rolls get
a ribbon of whole pixels. A long flat part keeps a faint wave that travels with the ribbon; the roll pulls it straight.

The stripes follow the order of the files in the archive, joined into at most 16 stretches in true proportion.

Nothing else in the app competes with it: everything around it is quiet.

## 2. Colour

Tokens. Never use a raw colour in a widget.

| Token | Dark | Light |
|---|---|---|
| `bg` (also the tint over Mica) | `#0F1216` | `#F6F4F1` |
| `surface1` panels | `#161B21` | `#FFFFFF` |
| `surface2` cards, hover | `#1F2730` | `#EFEBE6` |
| `surface3` pressed, selected | `#2B3541` | `#E2DCD4` |
| `line` | white 9% | black 10% |
| `lineStrong` | white 20% | black 24% |
| `text1` | `#F2F4F7` | `#1A1D21` |
| `text2` | `#A9B4C0` | `#515963` |
| `text3` (captions, disabled) | `#7E8A97` | `#747D88` |
| `accent` | `#FF7A4D` | `#D2451A` |
| `accentHover` | `#FF936D` | `#B93A13` |
| `accentPressed` | `#E45F31` | `#9A2E0D` |
| `onAccent` | `#1C0D06` | `#FFFFFF` |
| `focus` ring | `#FFD2C1` | `#7A2408` |
| `good` / `warn` / `bad` | `#4CC38A` / `#F5B83D` / `#FF6369` | `#18794E` / `#9A6700` / `#CD2B31` |
| `danger` / `onDanger` (delete button) | `#D13A41` / `#FFFFFF` | `#CD2B31` / `#FFFFFF` |

Content colours (stripes, type dots, composition bars), dark / light:
text `#46C2AE` / `#178A78`, code `#62A3FF` / `#2368D1`, programs `#B394FF` / `#7447D6`,
pictures `#F4BD54` / `#B47A06`, sound and video `#FF7C9C` / `#C9355B`, other `#8E9AA8` / `#6B7683`.
In the light theme these are dark so that icons can be read on white; spread over a whole roll they look heavy.
Large areas (rolls, ribbons, composition bars) therefore use a brighter step there: text `#24A491`, code `#3F82EB`,
programs `#8D63E8`, pictures `#DFA021`, sound and video `#E4557B`, other `#8A96A3`.

With a Windows contrast theme the tokens come from the system colours.

Contrast: `text1` and `text2` at least 4.5:1 on every surface they sit on. Hover, pressed, selected and focused
must each be obvious at a glance, in both themes, without relying on hue alone.

## 3. Type, space, shape

- Segoe UI Variable (Display for headings, Text for body, Small for captions); Segoe UI when missing. Numbers use
  tabular figures everywhere they change or line up.
- Sizes: 28 semibold (view title), 18 semibold, 14 (body), 13 (rows, buttons), 12 (captions). Job percentage: 56 light.
- 4 px grid. Controls 32 px high (26 for a button inside a field, 28 for "Update" in the title bar), list rows 32 px (36
  in New archive, which has a button in each), rows of settings 38 px, title bar 44 px. Page margin 24, gaps 8 / 12 / 16.
- Corners: 6 on controls, 10 on cards. 1 px hairlines. Shadows only on things that float (menus, dialogs).
- Icons: Segoe Fluent Icons (Segoe MDL2 Assets when missing), 16 px, one weight.
- Space-efficient: at 1080 x 720 the archive view shows at least 14 rows.
- **Compact UI**, a switch in the settings that is off at first, is the same layout at 25/32 of its size, in every window: rows and buttons have 25 px, the title bar 34, the small
  window 360 x 186, and the window with an archive shows 21 rows. Text that people read keeps its size (14, 13 and 12), because smaller text was hard to read; only titles shrink, to 24 and 17, and the percentage to 46. Icons have 14 px. Rows
  are whole pixels at every scale of the monitor. The switch works at once, in other open windows as well: they stay as large as they are, and only small ones fit themselves around their contents.
  Large ones can be made as small as 706 x 406, otherwise 760 x 520. Archives that unpack themselves always have the normal look.

## 4. Motion

- Hover and press: 90 ms. Views and sheets: 220 ms ease-out with a 12 px rise. Menus 120 ms.
- The roll turns at a speed tied to real throughput. It hangs on a spring that keeps its speed, because progress comes in steps, and moves the same way at every refresh rate.
  The quicker it turns, the tighter the ribbon is pulled; when it is slow or paused, the ribbon hangs in waves.
- Jobs are often done in a fraction of a second. Never delay the result for the animation: the roll goes on from where it is, without a jump, while the result is
  already there to read. Furling ends with a little tug on the end of the ribbon (half a second); unfurling lets the roll open, and the ribbon swings until it lies still (1.3 s).
- Respect the Windows "animation effects" setting: when off, everything snaps.
- Zero CPU and GPU work while idle. Nothing loops forever: the wave on the start page coasts to a stop in a few
  seconds and wakes when the pointer brushes past or files are dragged over; the text cursor stops blinking after 5 s.
- While a job runs, monitors faster than 110 Hz are drawn at half their rate if frames would take more than a tenth of a core; the cores are needed elsewhere.
- To judge how something moves: `--shot SCENE OUT.png --film 30` makes a series of pictures.

## 5. Window

Custom frame with Mica (plain `bg` when unavailable), native resize, snap layouts on the maximise button, system
menu, per-monitor DPI v2, minimum 760 x 520, default 1080 x 720, position remembered. Title bar: a back arrow (not
on the start page), app roll, name of the open archive or "Furl", then a settings button left of the caption buttons.
When there is a new version, a banner under the title bar says so, see "Update". After "Later", a small accent button
"Update" stands beside the settings instead, with the tooltip "Furl 1.3.0 is available". Neither of them takes the focus.
Dialogs dim everything but the caption buttons. Follows the system theme live unless set.

Closing is immediate. While a job runs it asks once, "Stop creating Harbour.furl?", with "Stop and close" and "Keep going". Then
the window is gone at once, and what is unfinished is cleared away without it. If the job has been cancelled already nobody is
asked.

A single job from the right-click menu has a small window instead, see "The small window" below.

## 6. Views

### Home
One ribbon runs flat across the upper third of the window with a slow, small wave. Under it:
**Drop files here to furl them** and, smaller, "or open an archive to look inside".
Buttons: `Furl files` (accent), `Open archive`, which shows archives at first, and self-extracting ones, disk images or all files if people choose that. Below, **Recent**: up to 8 rows with roll, name, folder, size,
percent saved, date; a click opens; right-click offers Open, Unfurl to..., Show in folder, Remove from list. Names and folders that are too long are shortened in the middle, as many names
only differ at the end, and then the whole path stands beside the pointer.
At rest the ribbon is coral with one stripe of each content colour. While something is dragged over the window it
lifts and takes on the stripes of what is being held, coming in from the right; an accent outline draws around the
window content, the headline becomes "Release to create an archive", or "Release to open" when it is a single archive
of any kind, and the line under it says what is held.

### New archive
Left: what goes in (icon, name, size, remove button), `Add files`, `Add folder`, then a one-line total with a
composition bar. Accepts drops. Right: **Name**, **Save in** with Browse, **Level** as cards, password toggle
that reveals two fields with show/hide and a strength bar ("File names are encrypted too"), and `Furl`.

Level cards: `Fast` "Quickest", `Balanced` "Best for almost everything", `Maximum` "Smaller archives". Each shows two
small meters, "Speed" and "Space saved"; more is better in both. No codec jargon.
Whoever has switched on `Ultra level (experimental)` in the settings has a fourth card for `.furl`, `Ultra` "Smallest, but slow to unpack"; `Maximum` says "Small and quick to unpack"
then. Ultra is chosen for a single archive and never remembered: neither the default level nor the right-click menu has it. Other kinds of archives keep three cards. An archive that was
made with Ultra goes on like that, whatever the settings say.

At the end of the name, inside its field, sits a small button with the extension and an arrow: `.furl`. It opens a menu
with every kind of archive that can be created, each with a few words on what it is good for ("ZIP: Works with most operating systems"), a check mark at the current one. A kind that cannot be made on this PC stays in there, switched off, and says why instead:
"Only on Windows 11" (TAR.ZST on Windows 10), "Missing 7z.dll". Choosing one changes the extension. The last choice is remembered, except for self-extracting: that is for one archive only.
An extension typed at the end of the name counts more, for as long as it stands there: "photos.tar.gz" becomes just
that, and the button then shows the kind (`TAR.GZ`), because nothing will be added. Names that are only suggested never
choose the kind.

The rest of the form follows. What a kind cannot do is switched off and says why in a few words: "Not with TAR.GZ, only with
Furl, ZIP and 7z" under the password, "TAR stores files without compression" beside the levels. The meters of the levels show what they
are worth for that kind, on one scale for all of them. A password for a ZIP archive comes with "File names stay readable."
What has been typed comes back when the kind is changed back.

The name is suggested from what goes in, the folder is where that lies. A missing folder is offered to be made, an
existing archive to be kept, replaced or left alone; the number for a second one goes before all of the extension
("a (2).tar.gz").

**Keep versions**, a switch above the password, is only for Furl archives ("Each new version stores only the changes"); for all other kinds it is off and says so. It is
never on by itself. When there is an archive with that name already, the question has `Add version` as its first answer if that one keeps versions, or
if this one is to: then "Replace" is not offered, because all versions would go with it.

**New version** is the same page, reached from an open archive. What goes in is what went in the last time, if this copy of Furl has made that version, or else what lies beside
the archive under the same names. Name, folder and kind are those of the archive and cannot be changed, and it does not ask for the password again.

For `Self-extracting` (`.furl.exe`) there is one line more below the levels: **Open after extraction**, a file among those that go in, typed or found with
Browse. It is empty at first ("Nothing"). A file that does not go into the archive is not taken, and the reason is told.

### Archive
Header: roll, name, one line of facts ("4,498 files, 105.6 MB, packed to 14.2 MB, 87% smaller"; for a disk image only "VHDX: 152,930 files, 29.4 GB", as nothing in it is packed), and the
composition bar with a legend on hover. For archives of other kinds the facts begin with the kind ("RAR 5: 4,498
files, ..."); for Furl's own it goes without saying. Toolbar: `Unfurl all`, or `Unfurl 3` with a selection, so that nobody has to guess what comes out (accent, with a menu: Unfurl to..., Unfurl
here, Unfurl to "name\"; with a selection "Unfurl selected to...", "Unfurl 3 selected to..."), `Add`, `Delete`, `Test`,
`Info`, for Furl's own archives and those of ZPAQ `Versions`, then a search field (Ctrl+F) on the right. The folder in the last entry of that menu is the name without all of
its extension: "a.tar.gz" goes to "a\".
Under it an up arrow and a breadcrumb that starts with an icon (the name is right above), then the list: Name (with
icon), Size, Packed, Saved (thin bar plus number), Modified, Type. A narrow window drops Type, then Modified, Packed.
Folders whose names differ only in case are one folder, as they will be on the disk.
Sortable columns, resizable, folders first, virtualised for a million entries, type-to-select, multi-select with
Ctrl/Shift/rubber band, drag out to Explorer, drop in to add (onto a folder row to add it there). Enter or
double-click opens a folder, or extracts the file to a temporary folder and opens it. Status line: selection count
and size.
Search filters the whole archive as you type and shows paths, with the match marked. Several words must all match;
`*` and `?` are wildcards; a slash searches paths. Case and accents do not matter. In very large archives the old rows
stay until the results are there. Down and Enter wait for these, and what has gone from the list is no longer selected:
"selected" never means what nobody can see, and never everything.

Adding, deleting and opening one file are errands: the archive stays on screen, the job view only appears after
0.3 s, and a short message says what happened; files that could not be read are named as not added, with the reason.
Replacing something in the archive asks first, whatever the case of the letters in its name. Until the changed archive
has been read again (for 7z and TAR that takes as long as reading all of it) the old contents stay, the buttons are off
and the thin busy line runs under the table header.

If an archive is damaged because its end is missing, as after an interrupted download, the facts, the message when it can't be opened and the results say so, with what people can do: "Download or copy it again."

A ZIP, 7z or RAR archive with a password often encrypts only its files and not their names. Then the page opens right away, and its facts end with "protected". Furl asks for the password when something needs what is in the files: `Unfurl`,
`Test`, `Add`, `Delete`, opening a file or dragging it out. With the right one that goes on by itself (dragging has to begin once more), and after Cancel everything is as it was.

Some archives can only be read. `Add` and `Delete` are off then, in the toolbar and in the menus, and their tooltip says
why: "RAR 5 archives are read-only", "Disk images are read-only", or "This TAR.GZ archive is read-only" when it is only this one. A short message
says the same when the Delete key is pressed or files are held over the window, which does not accept them.

An archive that keeps versions shows the latest one, "4,498 files, 101 MB, 14 versions packed to 17.9 MB". An older one is on the same page, "Version 3 from 12/12/2025 9:41 AM: 4,412 files,
99 MB". It can be browsed, searched and extracted, but "Only the latest version can be changed". Escape goes back to the latest one. Adding and deleting files makes another version, so
the question before deleting ends with "Earlier versions won't change."

Info shows the kind of archive and what is known about it. Level, creation date and duplicates are lines that only
Furl's own archives have; "Compression methods" needs more than one method to be worth showing.

### Versions (sheet)
"Versions of Harbour.furl", "14 versions take 119 MB together." and a list with the latest one at the top: number, date, files and size, on the right what it has added to the archive and how much of the
contents had changed. The one on screen says so. A comment and the number of files that could not be read stand behind the size. Several can be selected.

Buttons: `Open` (Enter, double-click) shows what was in it, `Changes` which files are different from the version before it, or between two that are selected, `Unfurl to...` extracts it, `Delete` (Del) asks first and gives back the space that no other version needs, and on the left `New version...`.
"Keep at least one version", so `Delete` is off when all are selected. An archive that keeps no versions explains what they are and has `New version...` as its main button: what is in
it then becomes the first one. If comparing two versions takes longer than 0.3 s, the line above the list says "Comparing these versions..." and `Changes` becomes `Cancel`.
Versions of a ZPAQ archive can be opened, compared and unfurled, but there is no `Delete` and no `New version...`: Furl only reads these archives.

Images of drives come from the command line (`furl m`) and from Furl Backup. In the app, such an archive has one file for each drive, such as "C.vhdx" or "Disk with C.vhdx".

### A disk image in an archive
Double-clicking a disk image in a `.furl` archive, or Enter, opens the image itself on the same page, and nothing is extracted for that. It's the image as it was in the version on the screen, and the facts say which one if that isn't the latest. Everything works as in any archive that can only be read: browse, search, open, drag out, unfurl, test.

The way back: the breadcrumb begins with the archive ("Whole PC.furl", then a drive icon for the image), and the up arrow is on at the top as well. Both lead back to the archive, and so does Escape after the search and the selection. The archive is where it was, with the image selected. Opening a large image takes seconds. Meanwhile, the page says "Opening...", and the way back is there already. "Unfurl here" means beside the archive. An image doesn't get into the list of recent archives.

**If there is nothing but disk images in an archive,** as in the backup of a whole PC, the free space below says what to do: **Your files are in this disk image**, "Double-click it to see them. You don't have to unfurl all of it.", and a button, `Look inside`. With several images there is no button, as nobody knows which one is meant. Nothing opens by itself.

If Furl can't look into an image, **Furl can't look into Disk with D.vhdx** says why, then "You can still unfurl the whole image.", with `Unfurl to...` and `Close`. Drives with BitLocker, ReFS and a few others are listed in the image as a file such as "3 Data (ReFS).img". A double-click on one of these says the same and doesn't extract anything. If there is nothing else on the disk, the free space says it right away.

### Changes (sheet)
"Changes in version 7", "Compared with version 6 of 10/13/2025 9:41 AM.", then a choice of what to show ("All 16", "12 new", "3 changed", "1 moved"), and a list by name: a sign and a word for what has become of a file (green plus New, yellow pencil Changed, accent arrow Moved, red bin Gone), its path, on the right the size, and before that what it was: "34.1 KB before", "from docs/old.md". Colour never says it alone. A file has moved if the same contents have another name or lie elsewhere. Folders are only named if there is nothing in them.
For the image of a drive, the sheet opens with `Your files: 42`, in front of "All 2,091": Windows and programs change thousands of files every day, and nobody looks for these. A person's own are those in his folder without `AppData`, hidden folders like `.nuget` and the files of the registry, and whatever lies elsewhere and isn't from Windows or a program. If there are none, all of them are shown and the first line says "None of these are your own files." The drive is only part of a path if there are own files on more than one. A drive that is new or gone is one row ("a whole drive, 1,284 files"), and one that Furl can't look into is named in the first lines: "Furl can't look into 4 Archive (BitLocker), so it can't tell what has changed there."
If all changes are of one kind, there is no choice and the first line says it: "Since version 6 of 10/13/2025 9:41 AM: 12 new."
Paths that are too long are shortened in the middle and stand beside the pointer in full. `Versions` leads back, with the same versions still selected.

### Job
Centre: the roll at work, with the percentage. Under it a small throughput graph (area, last 30 s), then four facts:
speed, elapsed, left, "212 MB to 43 MB", and two thin meters side by side: `CPU` with "87%", `RAM` with "1.2 GB". The current file name on one line, shortened in the middle.
`Background`, `Pause` and `Cancel`.
Finished, same place: **Furled in 0.31 s** and "212 MB became 43 MB, 80% smaller", or **Unfurled in 0.31 s** and
"1,284 files, 212 MB, extracted to Harbour", then `Open archive`, `Show in folder`, `Done`. For another version the line says "Version 15. 882 KB were new or had changed and take up 3.1 KB".
Files that were there already with the same contents are not written again, and a line of its own says how many: "1,280 of them were there already".
Between that line and the buttons there is everything else that is known, as a row of numbers with small names under them. It never repeats what the lines above say: files, folders, "202 MB"
`unpacked`, "43 MB" `archive`, speed, `Average CPU`, `Peak CPU`, `Peak RAM`. What says nothing is left out: no folders, the speed of a further version, for which most files are not even
read, and the processors of a job that was over before they could be measured. The average is about the time that the headline names, so without pauses. Jobs that did not work have no numbers.
Whoever has new archives tested sees one job, not two: packing goes up to 75%, the test from there to the end ("Testing the archive..." in place of the file), and the result says "Tested, no problems found".
If something is wrong it is a job that did not work: the old archive is still there, and the message names memory and disk, as nothing else can be the reason.
Skipped files and errors list below when there are any. Taskbar shows progress; the window flashes if it finished in the background after more
than 5 s, and its title carries the percentage. Cancel says "Cancelling..." and is done a moment later: it brings back the view
before, filled in as it was, with the message "Cancelled. No archive was created." Escape asks first once a job has run for
more than 5 s.

`Background` lets everything else on the PC go first, as 7-Zip's button of that name does; the window stays where it is. Then it says `Full speed`, and nothing moves: a button that changes its words has room for both
from the beginning. Every job begins at full speed, and after `Cancel` it is back at it, so that nobody waits long. Screen readers find "42%, in the background".

`Pause` becomes `Resume` and keeps its size. Meanwhile "Paused" stands where the file name was, there is no speed, and the clock stops, so that what is left stays right.
The PC stays awake while a job is at work, but not during a pause or while it waits for an answer, and the screen may go dark at any time.
The taskbar shows its yellow bar, and the title says "Paused, 42% Harbour.furl". A pause ends with `Resume` or when the job is cancelled, never by itself. Pauses do not count in "Furled in 0.31 s".

The meters are about Furl alone, not about the PC, and count as the Task Manager does: the share of all processors, a new number four times a second, and the memory that
Furl has for itself, against all that the PC has. The bars are grey, as only the roll and the graph have colour. During a pause the first one goes to 0%, for everybody to see.
Their tooltips say what they mean ("What Furl uses of all 32 processor threads"). Screen readers find them as progress bars and are not told when they change.

If links in a folder lead out of what somebody has chosen, the job asks before it writes anything: **3 links lead out of what you chose**, "Include the files and folders these links point to?", and a list of them
with what they lead to, five at a time, long paths shortened in the middle. `Include` (Enter), `Leave out`, `Cancel` (Escape). The clock stands still meanwhile, and the taskbar shows its yellow bar. The same for another version and
for what is added to an archive. Nobody is asked about links that lead to nothing or cannot be followed, nor about those that somebody has selected themselves. What has been included can hold links to other places again. Nobody has
heard of these yet, so there is a second question, **2 more links point outside your selection**, "Furl found more links in the folders you included. Add the files and folders they point to?", which `Leave out` answers for these alone. There
is never a third one: it is about all that are left, however deep they lie. So nothing gets into an archive that was not on one of the lists.

A new archive only replaces a file when somebody has said so. If another one with its name has appeared in the meantime, that one stays and the
new archive gets a number; the result says which.

From a damaged archive everything is extracted that can be read. The result is **Not everything was extracted**, with a warning, and a list of the files that are lost, each with the reason. If Furl cannot tell which files these are, as with some other
kinds of archives, it says "Furl saved the files it could recover in Harbour. Some files may be missing or damaged." If files with the same names were there already, they stay, and it says "Furl didn't replace existing files, because recovered files may be damaged. To get them all, extract to an empty folder." If the end of a single packed file is missing, such as half a `log.txt.gz`, the part that can still be read is saved as `log (incomplete).txt`, and it says "Furl saved the part it could read and added "(incomplete)" to the file's name." All three have `Show in folder`. If nothing came out at all, it says "Furl couldn't recover any of the files. Existing files weren't changed.", without that button. If the disk is full, it is "Files already extracted are in Harbour. Free up space and try again." If the disk can't read parts of the archive, the last line says "The disk this archive is on is failing. Copy important files to another disk first.", also after a test. If a file only unpacked correctly on the second try, the job still counts as successful, and the last line says that the PC's memory may be faulty and how to test it. Files dragged out come as far as they
could be read, with a short message about the rest. A single damaged file is not opened; a message says why. If the newest version of an archive is
damaged, or the page with the newest state cannot be read, the state before comes out: the headline is **Unfurled an earlier version**, with a warning, the summary says why, and the small window stays. The page
of the archive and the end of a test say "Couldn't read the latest changes", and the list of versions says why.

A test ends with **No problems found**. TAR, ISO and a few others have no checksums; for them it is **Furl could read all the files**,
and "This archive has no checksums. Furl can't verify file contents." A test that fails says **This archive
is damaged** only when it is, "Successfully checked: 2,614 files", and lists the damaged ones. If only some files couldn't be tested, for example because they have another password, it is **Some files could not be tested**. Anything else that keeps Furl from reading it is **This archive could not be tested**, with
the reason.

### The small window
Jobs from the right-click menu do not need all of that. "Furl here", "Unfurl here", "Unfurl to..." and "Test archive" have a window of
460 x 238 with a title bar that can only minimise and close. It opens in the middle of the monitor with the pointer, and its place is
not remembered. When it has something to ask (a password, a file that exists, links that lead outside) it grows for as long as that takes.

Running: the roll on the left, beside it what is being done ("Unfurling Harbour.zip"), "42%, 90 MB of 212 MB, 320 MB/s", the current file and a
bar, and under that the meters; below, "0:12 left", `Background`, `Pause`, and `Cancel`, which closes the window. Before that, while the archive is read or files are still
coming in, "Looking inside..." or "Looking at the files...".

Finished: the same headline and summary as in the job view, the other numbers in two small lines ("1,284 files, 96 folders, 430 MB/s", "Average CPU usage 71%, peak 87%. Peak RAM: 1.2 GB"),
`Show in folder` and `Done`. Screen readers read out the headline and the summary, and find the rest when they look at the page. Then the window closes by itself, after a
second unless the settings say otherwise ("Small window closes after": 0 s, 1 s, 3 s, 5 s, Never; 0 is a quarter of a second, so that the
end can be seen). A thin line along the lower edge shows how much time is left. Moving the pointer over the window stops
that, and so does going around with Tab. If files were skipped or something went wrong it stays open, and grows to show which files and why, or
the details of the error.

"Furl into an archive..." asks for more, so it opens New archive in a window of the usual size. When all went well that one closes by itself in
the same way. After an error, or when somebody cancels, the form is back with everything in it.

### A self-extracting archive
It is called "Harbour.furl.exe". Windows hides ".exe" unless somebody has changed that, so people see "Harbour.furl" with the roll of Furl's own icon
instead of the white page of an archive. A whole name that somebody types ("Setup.exe") stays as it is. Explorer goes by ".exe" alone, so there is no
association, and nothing for them in the right-click menu; the app opens them when they are dropped on it.

What somebody sees who has got one and does not have Furl. The same small window, with a page of its own at first: the roll of the archive, its
name, "2,615 files, 227 MB" and the comment, then **Unfurl to** with Browse, and `Unfurl` and `Cancel`. It suggests the folder in which the
archive lies, and in there one with the archive's name if several things come out. Where nobody can write, like on a DVD, it is
the documents folder. Enter is enough.

If whoever made it wants a file to be opened then, a tick says so: "Open setup.exe after extraction". It can be taken away. Only what has just been
unpacked is opened, never something of that name that was there before and has been kept. After that the window goes.

Running and finished it looks like any small window, without the meters and the small numbers, but it does not close by itself: the first question is where things are now, so `Show in folder`
is the main button. The window keeps its height and does not jump. After cancelling, or when something went wrong, one can go back and
choose another folder. A password is asked for before anything else.

The archive has no say in anything else, above all it cannot do without the window. That is up to whoever starts it: `-y` asks nothing, opens
nothing and closes at the end, `-s` shows nothing and ends with 0 if all went well (3: the password, 1: anything else), `-o` and `-p` give folder and password. They can be
written as for those of 7-Zip and WinRAR. It writes nothing to the registry, keeps no settings, and takes no libraries from the folder
it lies in, where anybody may have put something.

### Settings (sheet)
Theme (System, Light, Dark) and beside it a globe for the language and `Compact UI`, default level, `Ultra level (experimental)` and beside it `Test new archives`, both off, where new archives go (next to the files, or a folder), processor use
(slider up to all cores), Explorer: open `.furl` with Furl, right-click menu, both also for archives of other
kinds, and when the small window closes. Changes apply at once. Theme and `Compact UI` are for all windows of Furl that are open, not only for this one; the language is for this one
and all that are opened from then on. In its menu each language stands under its own name, so that whoever cannot read the others finds it.
The others stay as they are in windows that are open already, but no window undoes what was changed in another one.

The right-click menu of Explorer has a single entry, "Furl", with everything else in its submenu: "Furl here" and "Furl into an archive..." on files and
folders, and before these "Unfurl here", "Unfurl to..." and "Test archive" on `.furl` files. "Furl here" asks nothing but what to do about links that lead outside: the archive lies beside what goes in and is named after it, with a number if that name is taken. Its
level is that from the settings, its kind the one chosen last. Several selected files become one archive, although Explorer starts Furl once
for each. The first one asks Explorer what is selected in the window in front, and begins as soon as all of that is there. Where nobody can say so, as with other file managers, it waits 0.4 seconds for more, and a second once there are several. Switching off removes exactly what was written.

Windows 11 has two of these menus, one that opens first and the old one behind "Show more options". Furl is in both, once in each, with the same commands. Other programs, such as file managers, show the old one, and it is there once as well. The first one only takes what comes as a package, and Windows wants an administrator
for that. So it is there for installed copies, for everybody who uses the PC; in any other copy the entry is in the old menu alone. If Windows does not take the package, nobody is told: the entry in the old menu is there as before. Whoever signs in
on a PC for the very first time finds it in the first menu from the second time on. For folders alone, versions 23H2 and 24H2 of Windows need their updates: as they came out they show no app there. On Windows 10 the installer brings nothing of all this; whoever changes to Windows 11 has it from the next update of Furl on.

Since the end of 2026 Windows gives this first menu another form, step by step (KB5127936): all that comes from apps is below "App extensions" there, and only Shift leads to the old menu. Furl is below "App extensions" then. Whoever wants it in the menu itself
switches it on under "Customize menu", the last line of it. That is a choice of the person, so Furl never makes it.

The entry is there for any number of files and folders. For more than 100 archives it only has "Furl here" and "Furl into an archive...", because each of them would be
extracted in a window of its own. Where Furl is in the first menu of Windows 11 the old one does that from 16 on: otherwise Windows would show the entry twice in the first.

In a copy that came with the installer the switches count for everybody who uses the PC. Their tooltip says so, and Windows asks for permission. If
that is refused the switch goes back, with the message "Windows did not allow that change." In any other copy they count for this user only,
and nobody is asked.

The third Explorer switch, "Include ZIP, 7z, RAR, TAR and other formats", is set in under the first two and adds to each of them
that is on: Furl among the programs under "Open with", and "Unfurl here" and "Unfurl to..." in the submenu. While the first two are off it is
off too, but keeps its position. It never decides what opens those files. Windows lets only people do that, in its own settings; an
installed copy has a quiet button "Default apps..." at the right end of the heading "Explorer", which opens these at Furl.

"Furl Backup: back up this PC on a schedule" has a card of its own above "About", with the button `Install`. Nothing is offered anywhere else, and nothing is looked for or downloaded before a click. Then the line below says what is going on:

| State | Line below the name | Button |
|---|---|---|
| not installed | nothing, or "This also updates Furl to 1.9.0." if there is a newer version | Install |
| after the click | Looking for the installer... | Install (off) |
| downloading | Downloading Furl 1.8.1 with Furl Backup... 42% | Cancel |
| Windows asks, or Setup is at work | Installing... Windows asks for permission first. | Install (off) |
| somebody has said no to Windows | Furl Backup wasn't installed. | Try again |
| anything else went wrong | what, in one sentence, as with an update | Try again |
| it's installed | nothing | Open |
| Furl itself isn't installed | This copy of Furl isn't installed. Run Furl-Setup.exe from the download page and tick "Install Furl Backup". | Open download page |

It gets the installer of the newest release, which is mostly the version that runs, and with the same checks as an update. Setup adds Furl Backup, closes Furl for a moment and leaves everything else as it was chosen. It makes no shortcut on the desktop. Then Furl opens where it was, Furl Backup opens in front of it, and a toast says "Furl Backup is installed." If Furl Backup doesn't start, a dialog says why and what to do. In self-extracting archives there is nothing of this.

About: the version, and under it what came of looking for a new one ("Checking...", "Furl is up to date", "Furl 1.3.0 is
available", or what went wrong). The button beside it is "Check for updates" until there is one, then "Update", which opens
the update sheet. "Look for updates when Furl starts" is on by default. The credit for 7-Zip stands beside "Done".

The sheet scrolls. In the window as it opens for the first time, everything down to Furl Backup can be seen without that.

### Update (banner)
It lies between title bar and view: "Furl 1.3.0 is available", under it the same line as in the sheet, and the buttons "What's new"
(opens the sheet), "Update now" and "Later". "Update now" begins at once. The banner then shows how far it is, with "Cancel", and what went
wrong, with "Try again". In a narrow window "What's new" gives way to the text.

Nobody may be disturbed by it at work:
- The view makes room in 0.22 s, only at the top, and nothing is covered. That waits until mouse and keyboard have rested for a second, so
  that nothing moves away under a click. With a new view it comes at once.
- A running job and its result have the whole window. There, and after "Later", the small button in the title bar takes its place.
- "Later" is for as long as the window is open. With archives it also counts for the next day, as each one that somebody opens is a start of
  its own. Furl opened by itself, on the start page, says it again each time.
- After an update the archive that was open is open again.

### Update (sheet)
"Furl 1.3.0 is available", "You have 1.2.0.", what is new as a list (with the versions as small headings when there are
several; it scrolls when it is long), and one line about what is going on. Buttons: "Update now" and "Later".

| State | Line above the buttons | Buttons |
|---|---|---|
| on offer | Windows asks for permission. Then Furl closes for a moment and opens again. | Update now, Later |
| downloading | Downloading... 42% and a bar | Cancel (Esc as well) |
| cancelled, but still going on | Stopping the download... | Update now (off), Later |
| a job is running | Wait until Furl has finished what it is doing. | Update now (off), Later |
| the installer is at work | Installing... | Later |
| failed | what went wrong, in one sentence | Try again, Later |
| somebody has said no to Windows | The update was not installed. | Try again, Later |
| another window has a job | Another Furl window is still working. Try again when it is done. | Try again, Later |
| not put here by the installer | This copy was not put here by the installer, so it cannot replace itself. | Open download page, Later |

"Update now" is the only question that Furl asks. After the download it saves its settings, starts the installer and waits: Windows asks for
administrator rights first, and whoever says no still has Furl in front of them. When the installer gets to work it closes Furl, and
opens it again with "--updated" and the toast "Furl has been updated to 1.3.0."

Furl looks for updates by itself at every start: four seconds after its window is there, in a thread of its own, and only when nobody
is using the window and no job is running. A window that Explorer has opened for a single task never does. If there is nothing new, one
small question to GitHub is all. Only what was really offered counts: a newer version without a valid signature is a sentence
in the settings and never a button.

### The installer
Light or dark, as Windows is. Furl is installed for everybody who uses the PC, in Program Files. The installer offers four things, all ticked: the
right-click menu, opening `.furl` files with Furl, offering Furl for archives of other kinds, and `furl` in the command line (PATH); a
shortcut on the desktop and "Install Furl Backup" are not ticked. Whoever ticks Furl Backup gets a shortcut for it on the desktop as well, unless they clear that box. When Furl is there already the boxes show how things stand, and what is chosen then counts. An
update asks nothing and leaves all of that as it is: it must not bring back what somebody has switched off. The last page offers to
start Furl, and to open the settings of Windows in which one can let it open archives of other kinds.

It closes all windows of Furl. One that is in the middle of a job refuses, and marks itself so that the others know beforehand.

Versions 1.0 and 1.1 were installed for one user, in AppData. Such a copy goes when the new one comes, or there would be two of them in every menu.
What it had switched on stays on, `.furl` files open with Furl from then on, and a button on the taskbar leads to the new one. If it is at
work just then it stays, and the new copy tries again whenever it starts. Settings are in the profile of each user, as before.

For all this the installer calls the app without a window: "--register" writes the Explorer entries for everybody and adds the package for the menu of Windows 11, "--state" tells which ones
there are, "--leave-old-copy" does what is said above, and "--clean-up" is for the uninstaller, which takes back everything that was written.

### Dialogs
Password (if it may have been right, the question says what else can be the reason: "The password is not correct, or "backup_1.zpaq" is missing"); file exists (Replace, Skip, Keep both, Cancel; "Do this for all remaining files"); errors in one plain sentence
with a `Details` expander; delete confirmation. Enter and Esc always work.

## 7. Words

Plain and short, sentence case, no exclamation marks. Say what happened and what to do next:
"Notes.txt is open in another program. Close it and try again." "Archive" means any kind; "Furl archive" only a `.furl`
file. What is switched off for a reason tells the reason, by a line beside it or a tooltip, and to screen readers as well.

The two main actions are called **Furl** and **Unfurl**, for archives of all kinds: on buttons, in menus, in Explorer, and
in the job view ("Furling", "Unfurled in 0.31 s"). The other verbs are Open, Add, Delete, Test. Nobody should have to
guess: wherever something is explained, asked or has gone wrong it is "create" and "extract". That goes for tooltips
(`Furl`: "Create the archive"), the lines under headlines, questions ("Stop creating Harbour.furl?"), the title of the
folder picker, the settings, and for what screen readers say about a button, a menu entry or a running job.

**Other languages** say the same as plainly, and need not keep the play on words: in Chinese both Furl and create are 压缩. Every text is a whole sentence with places to fill in, because other languages have another
order. `crates/furl-app/languages` has them, and nobody needs to know Rust to correct one. What goes to the disk, such as `Archive.furl` or the folder `photos files`, is called the same in every language.

## 8. Keyboard

Everything is reachable with the keyboard, with a visible focus ring (keyboard focus only, not mouse).
Ctrl+N new, Ctrl+O open, Ctrl+E extract, Ctrl+F search, Ctrl+A select all, Del delete, Backspace or Alt+Up up one
folder, Alt+Left/Right history, F5 test, Ctrl+, settings, Esc back or close.
Alt+Enter info, Ctrl+F3 / F4 / F5 / F6 sort by name, type, date, size (as in 7-Zip), Down in the search field goes to
the results, typing in the list jumps to a name, the menu key opens the context menu. In an archive Esc first ends the
search, then the selection, then closes the archive. Enter in New archive creates it. Down on a button with an arrow
opens its menu, on the current entry if it has one; a letter jumps to the next entry that starts with it.

## 9. Furl Backup

`FurlBackup.exe` has a window of its own, with the same look: colours, type, controls, title bar, motion and keys are those of Furl, and so are the words where both say the same. It is simple on purpose: three pages, no settings. Theme, language and `Compact UI`
are those that somebody has chosen in Furl. Its icon stands in the title bar, the gear opens a small menu with two switches, "Install updates automatically" and "Show an icon in the taskbar", and "About", and the title is always "Furl Backup".

The window only shows what the service says and sends what people want. It asks once a second while it can be seen, and not at all while it is minimized. It never waits: a button that was pressed is off until the service has answered, and everything else goes on.

### Backups
One card for each backup: a sign for what it is, its name, what goes where ("Drive C: and everything Windows needs to start → server "Attic""), on the right how it is, and the buttons `Back up now`, `Open` and "...", with Edit, Pause and Remove. While a backup runs or waits the first one is `Stop`, and for a paused one `Resume`.

| State | In bold | Below |
|---|---|---|
| good | Backed up today at 9:04 PM (green) | 23 versions, 214 GB |
| a test or a backup has found damage | Part of this backup is damaged (red) | Backed up today at 9:04 PM |
| a whole PC of which only a part had to be read | Backed up today at 9:04 PM (green) | 23 versions, 214 GB, only 3.0 GB read |
| the monthly check has found that changes were missed | Backed up today at 9:04 PM (green) | Changes on this PC were missed in earlier backups. This backup has read everything, so it's complete. |
| running | Backing up, 41% (accent), and a bar | 1.2 GB of 2.9 GB |
| deletes old versions | Finishing... (accent), and a full bar | |
| waits for another one | Waiting | Starts when the other backup is done |
| failed once | The last backup failed (yellow) | why |
| failed several times | The last backups failed (red) | why |
| none for days | No backup for 4 days (yellow), or "No backup yet" (red) if there never was one | why |
| paused | Paused | Last backup on December 20, 88 GB |

Below the bar of a backup that's running are its numbers, in as many lines as they need: "85 MB/s · 3,420 of 12,041 files · up to 1.2 GB of memory · 310 MB added to the backup · running for 1:15 · about 1:46 left". What isn't known isn't there. The speed is that of the last few seconds, and the time left goes by the average, as in Furl's own window.

If Windows' list of changes doesn't go back far enough, the next backup of a whole PC reads much again. Then a quiet line stands below: "Restart this PC once, and later backups will be much quicker. Choose Restart, not Shut down. The first backup after that still reads everything." It goes with the restart, and nobody gets a message about it.

A reason that is too long for the right end has the full width below. Skipped files are a quiet button on the card, "3 files skipped", which opens a list with the reasons. Links that lead out of the backup have a quiet line of their own at the bottom of the card, "3 links weren't followed", which opens the same kind of list. Backups in folders and on drives have one more line, which says whether they are still good. It never says more than what really happened:

| What happened | The line |
|---|---|
| nothing so far | Not tested yet |
| every file was unpacked and compared | Every file was tested on December 12 |
| and a month later the archive was compared with its checksums | Every file was tested on December 12. The saved data was unchanged on January 11. |
| only that, as the PC is never on for long enough | The saved data was unchanged on January 11. Not every file has been tested yet. |
| just now | "Testing every file, 42%" or "Checking that the saved data is unchanged, 7%" |
| damage | a button, "3 damaged files", and "Damage was found on January 11" |
| a new version needed something from the archive that is damaged there | a button, "What's damaged?", and "Damage was found during a backup". Every file is tested soon after that, and then the line is the one above, or the damage is gone from the window |

The button opens a list with the files. Above it stands that the files on the PC weren't touched, and what to do: make a new backup on another drive, and keep this one until that's done. Whoever isn't an administrator doesn't see the names. A backup on a server has no such line, as the server tests it and tells its owner. Only damage that a backup has found there is shown here as well.

The line at the bottom leads to "Backups of other PCs", with a warning sign if something is wrong there,
and says which backup comes next. Before a backup is removed, people hear that the backup files stay, and where.

Without any backup the page has one sentence and the button `New backup`. If the service doesn't answer there is never an empty list, which would look like that, but "The backup service isn't answering" and `Try again`. It goes back by itself as soon as there is an answer. What
somebody is typing into a form stays meanwhile. If something is wrong with all of Furl Backup, a red frame above every page says so. If there's a newer Furl as well, its banner says both and has the button, because the newer one may put it right.

### The icon in the taskbar
It's there for each person from the start, until that person hides it. It asks the service now and then, and the backups don't depend on it. It's Furl's icon, with a sign in the corner that has its own shape, so nobody needs to tell colours apart:

| Sign | When |
|---|---|
| none | nothing is wrong, and no backup is running |
| a blue disc with the "play" arrow | a backup is running |
| a yellow triangle with "!" | the window shows something in yellow or red about a backup, or warns about the backups of another PC, or the service hasn't answered for five minutes |

The tooltip has one or two short lines with the words of the window. What's wrong comes first, then what's running, then which backup is next:

- "All backups are fine" and "Next: Laptop - Whole PC, tomorrow at 9:00 PM"
- "Backing up Laptop - Whole PC, 41%"
- "Laptop - Whole PC: The last backup failed"
- "The backup service isn't answering", from the first moment, although the sign waits. Windows starts the service a while after people have signed in.

A backup that is paused or has never run is named, because "All backups are fine" would say too much.

A click opens the window or brings it to the front. The menu has `Open Furl Backup`, `Back up now`, `Pause` or `Resume`, and `Hide this icon`. With several backups, the ones in the middle open a list of names. A backup that can't be started now is off and says why at its right end: "Backing up, 41%".

`Pause` and `Resume` have the shield of Windows, as it asks for an administrator first. After "No" nothing happens and nothing is said. If it fails, a message says so and what to do. Only administrators can pause a backup, because a harmful program could otherwise turn the backups off without anybody noticing.

`Hide this icon` turns off "Show an icon in the taskbar" in the menu of the window, and one message says where to turn it on again. The icon brings no messages of its own: those come from the service, whether there is an icon or not.

### A backup on a server
`Open` shows a backup on a server in Furl's own window, like any other backup. That window is there for this one archive. What can't be done there isn't shown at all: no `Add` and `Delete`, no "Unfurl here", no start page, no settings, and in the list of versions no `Delete` and `New version...`. The back arrow is only there if it leads somewhere, from an older version or from a disk image in the backup.

A red frame above the page says what is in the way, and only if it lasts for more than a second:

- "The backup server isn't answering. Furl keeps trying." It goes as soon as there is an answer, and whatever was going on goes on. `Cancel` works meanwhile.
- "This backup has changed since you opened it, so the files you see here can't be read any more.", with the button `Open again`. That shows the newest version, in the same folder if it's still there. Nobody hears that while the connection lasts: backups go on meanwhile, and the window keeps showing what was there when it was opened.
- "This backup isn't there any more.", if somebody has taken it off the list. Somebody without rights hears who can open it.

If the server doesn't answer when somebody opens the backup, Furl tries for a minute, as the server may have to wake up first. If the backup can't be opened at all, a message says why, and the window closes after it.

### History
"History of Laptop - Whole PC", from the menu of a card, which also opens with a right click anywhere on it, or with a click on its status. On top are the numbers of the last 30 days: good backups, failed ones, how long they took on average, and how much was added. Below is a bar for each of the last 60 runs, as high as it took long, orange if all went well and red if not. Then the list, the newest one first: when, how long, how much was read and added, or why it failed. Names of files can be in there, so only administrators and whoever set up the backup see it. The service keeps the last 400 runs of each backup.

### New backup, Edit
One page, with good answers filled in: the whole PC, the first server, every day at 9:00 PM. On the left what to back up: `Whole PC` with the drives, or `Files and folders` with a list. On the right the name, where to, when, old versions, and "Speed and priority". The name follows what was chosen until
somebody types one. A time can be typed ("21:30", "9 pm") or chosen. Drives that Windows can't back up as a whole are off and say what to do instead. The name begins with that of the PC ("Laptop - Whole PC"), as backups of several PCs can lie side by side. "CPU threads" offers `All` and lower numbers. For a whole PC there is also the switch "Only read what has changed", which is on by default and says under it that everything is read after 3 days, and then every 30 days, as a check. A speed limit is only there for a server, and there the server decides about old versions. `Custom...` at the end of the rules for old versions asks for days, weeks, months, years and newest versions, and says how many versions that keeps at most. The server has the same. A number of newest versions alone isn't a rule, because anyone who can start backups could push out the good ones. Everything from the last 24 hours stays as well. So do manual backups, those that an administrator or whoever set up the backup has started by hand, unless `Keep manual backups` is off. Anybody may start a backup, and otherwise anybody could fill the drive with versions that never go.

If a new backup goes to a place that has backups of Furl Backup already, and no job on this PC belongs to them, they're listed below it: "Laptop → Laptop - Whole PC" and under it "23 versions, last one yesterday at 9:00 PM". One of them can be chosen, or none for a new backup. Those that can't be continued are off and say why, and what to do: for example if there are other files in the same folder, which nobody could change any more once Furl Backup locks it. Whoever chooses one finds the page filled in as far as anybody knows, reads that the rule for old versions goes for the old ones too, and the button says `Continue backup`. If this PC has a backup of that name as well, the name begins with that of the other PC, "Laptop - Documents". If a backup of this PC uses the same archive, the page says which one to remove first. The same goes for a backup server, where a PC only sees its own backups, and those of an old PC after it has used the code for them. In a folder, if the backup is from a PC with another name, or has a version from the last 7 days, there is one question: "Does Laptop still use this backup?", with `No, continue it here` and `Yes, start a new one`. If the folder is on a PC that wants a password, there is a button for that, and no dialog that comes up while somebody is typing.

A mistake is said in red where it is, but only after somebody has been there. What is still missing stands above the button, and in its tooltip. If a backup gets another place, a line says that it saves everything again there.

"Connect to another server..." in the list of servers opens a dialog: the servers that were found, or an address, and the code that the server shows. A wrong code is said in there, and what was typed stays. The same list has "Disconnect from Attic", which asks first and says that the backups stay there.

If a backup goes to a shared folder of another PC that doesn't let the service in, `Create backup` and `Save` first ask for a user name and a password: "Sign in to NAS". With the right ones the backup is saved by itself, and after Cancel the form is as it was.

### Backups of other PCs
A switch, the code for another PC in large letters with `Copy` beside it, the space with the rule for old versions, and the PCs. What is wrong comes first, always with what it means and what to do. "Unusual backup" is the most important: somebody may have encrypted the files on that PC.
It offers `Look at it`, and `It's fine` asks once more, because old versions are deleted again after that. `OK, I've seen it` puts a damaged backup aside, and the text above it says that old versions are only kept until then. "Restore this PC" in the menu of a PC shows a code for the USB stick in place of the one for a new PC, and says whose backups it opens; "Stop restoring" ends that. "Connect a new PC to these backups" shows one for a new PC, and says above it whose backups that one gets and that the old one can't get at them any more. If no PC can save anything at all, a red frame above everything else says why.

`Copy` says `Copied` for three seconds, and Ctrl+C does the same. The code goes into the clipboard like any other text, also into its history and to the other PCs of the same account: that's what people copy it for, and it works once and for ten minutes.

Wherever a code is typed, here or on the USB stick, letters turn into capitals and the dash comes by itself after the fourth one. Nobody has to delete the dash: Backspace takes the letter before it. Whatever is pasted, only the code in it stays ("Code: k7qf 2mxr"), in place of what was there, and no more than eight letters fit. No code has I, O, 0 or 1. Nobody can say which letter somebody has taken for one of these, so it isn't taken, and a line below the field asks to look again.

"Versions..." in the menu of a PC leads to a page with all its backups, and below each its versions, in the same list as in Furl's window: when, how many files, how much was added, "manual", and a yellow "Unusual" for one that holds back the deletion of old versions. One or several can be selected, and `Delete` asks once more, with their dates, and says that it can't be undone. One version always stays, as in Furl. `Delete this backup` has a question of its own, with the name of the backup, the PC and how many versions go, and says that the next backup of this PC saves everything again.

If somebody is adding to the backup or reading it, a message says so, and that nothing was deleted. Otherwise the page shows how far it is, "Deleting versions of "Daily", 41%", and it goes on if the window is closed. What goes wrong then stands in a red frame on this page. If the version after an unusual one stays when that is deleted, it has the sign from then on: it may have the same encrypted files. The back arrow leads to the other PCs.

### Making the USB stick
"USB stick for emergencies" at the bottom of the first page leads there. The page says in two sentences what the stick is for, and shows the USB drives with what's on them now. Looking through large drives takes a moment, so it says "Searching your USB drives for backups..." meanwhile.

- The drive that the backups go to is in the list, but can't be chosen, and the list says why.
- A drive with backups on it says whose they are. Neither that one nor one that Furl couldn't look through is ever chosen already. Another one is, if it's the only drive.
- Before anything is deleted, a dialog shows what's on the drive, larger than its name, and also which backups are on it, or why Furl couldn't look for them. If that has changed since the list was made, nothing is deleted, and the page shows the drives as they are now.
- `Save as an ISO file...` is for virtual PCs. It works without a USB drive, and also while the list of drives can't be read.

After that, one bar for three steps; the window can be closed meanwhile. When the stick is ready, the page says how to start a PC from it.

Sticks that were made are in the same list, with their date. Furl Backup doesn't remember which drive it was. If one of them can't read today's backups, the page and the button on the first page say so, and Windows shows one message.

### The USB stick
Whoever sees this window has lost a PC. So there's one question on each page, and one button that goes on, always at the bottom right. Nothing else is on the screen, and nothing needs to be known beforehand.

1. **Restore a PC**: the backups on all drives, the newest first and chosen, with its newest version. `In a shared folder...`, `On a backup server...` and `Look again` are below them, and the only buttons if there's no backup here. A version with far more new data than usual is marked in the list, and if it's chosen, a line says
that files encrypted by ransomware look like that. Nearly every PC has one drive in the backup, and only if there are more does the page ask which. A drive that's locked with BitLocker says so, and a click asks for its password or recovery key. A backup server gets a minute to answer, as it may have been asleep. After a few seconds the dialog says that, and Cancel works all the time.
2. **Choose a drive**: its model, its size as it stands on the box (1 TB, not 931 GB), and what's on it now. Two of the same model also have the end of their serial number, and USB drives say so. A drive is only chosen already if it's really empty and there's no other. If Windows can't show what's on a drive, such as a Linux, the list says that, and never that it's empty. The stick isn't in the list, and the drive with the backup can't be chosen.
3. **Everything on this drive will be deleted**: what's on it stands out more than its model, as it's the last time anybody sees it. Furl looks through this drive once more for that, and names all backups on it, also those of files, or says why it couldn't look at everything. Then what comes onto it, and which partitions get another size. The red button says what it does: `Delete everything and restore`. Enter alone doesn't press it.

After that there are three steps with one bar: checking the backup, writing, comparing. During the first, "Nothing on the drive has changed yet." If the backup is gone in the middle of that, the page says what: the connection to the backup server or to the shared folder, or the drive, and that Furl goes on by itself. It waits for ten minutes. If a step fails, the page says how the drive is now, and what can still be done: after a damaged backup that's `Choose another version`. `Stop` and closing the window ask first and say what it
means at that moment. Closing always means that the PC restarts. Everything works without a mouse as well, as there may be no driver for a touchpad: Enter goes on, and Escape goes back.

If the window ever ends by itself, it comes back, and its first page says that it ended unexpectedly and what that means for the drive. If it can't be shown at all, there's a text that says what people can do next. Nobody should sit in front of an empty screen.

### Without administrator rights
The window normally has none. People can look and start backups then, and stop those that they have set up. Opening one is up to Windows: only administrators and whoever has set it up can do that, and the window says so to everyone else. What they can't do is off and says why, and `Continue as administrator` opens the same window with these rights, after Windows has asked. Names of skipped files and the code for other PCs
are not there without them, and the window says so instead of showing nothing.

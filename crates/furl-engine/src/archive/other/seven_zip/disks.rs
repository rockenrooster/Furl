//! Virtual disks and images of drives. The library opens one layer at a time: the file that holds a disk, the table of its partitions, and the files on each of them. Here all of that becomes one archive, with a folder for every
//! partition.
//!
//! The streams of one layer share the place where the one below reads, and each of them believes that nobody else moves it. So every drive gets layers of its own, all the way down to the file. What nobody can look into is only copied, one after the other,
//! and shares the first ones: each set of layers can take hundreds of megabytes for its tables.
use core::ops::Range;

use super::*;
use crate::archive::attributes::{HIDDEN, SYSTEM};
use crate::base::memory::available;

/// What `disks` needs to know about the file.
pub(super) struct Disk<'a> {
    pub library: &'a SevenZip,
    pub path: &'a Path,
    pub kind: &'static Kind,
    /// How the file begins.
    pub head: &'a [u8],
    /// And how large it is.
    pub size: u64,
    /// How large the disk really is, if the library sees a larger one. See `Odd`.
    pub odd: Option<u64>,
    /// A new stream of the file each time.
    pub file: &'a dyn Fn() -> Res<Ref>,
    pub opening: &'a Ref,
    pub trouble: &'a Trouble,
    /// Turns out if a partition goes on behind the end of the disk.
    pub is_cut: &'a Cell<bool>,
}
/// Something that can be opened: a stream, and how it begins.
type Content = (Ref, Vec<u8>);

impl Disk<'_> {
    /// The layers down to the partitions, or to the files if there is only one file system, and what the last one of them is.
    fn layers(&self) -> Res<Option<(Vec<Layer>, &'static Kind)>> {
        const UNREADABLE: &str = "Furl can't read this disk image. It may be incomplete, damaged or encrypted, or it only has the \
                                  changes since another one, like a snapshot.";
        let mut kind = self.kind;
        let unreadable = || Fault::from(Error::new(Errc::Unsupported, UNREADABLE, self.path));
        match if kind.name == "QCOW" { needs_of_qcow(self.head) } else { 0 } {
            needs if needs & IN_ANOTHER_FILE != 0 => {
                let detail = "This disk image keeps its contents in a separate file, which Furl can't read.";
                return Err(Error::new(Errc::Unsupported, detail, self.path).into());
            }
            needs if needs & !KNOWN_NEEDS != 0 => return Err(unreadable()),
            _ => {}
        }
        let first = self.library.layer(kind, (self.file)()?, self.opening, self.trouble)?;
        // large ones can lie in several files
        if let Some(name) = lock(&self.trouble.missing).take() {
            return Err(Error::new(Errc::NotFound, "", self.path.with_file_name(name)).into());
        }
        let Some(first) = first else {
            // a file that is just called ".vhd" can be anything
            let is_one = (kind.holds == Holds::Disk || kind.at_end) && !kind.begin.is_empty();
            return if is_one { Err(unreadable()) } else { Ok(None) };
        };
        let mut layers = vec![first];
        if kind.holds == Holds::Disk {
            let content = self.content(&layers[0], 0)?.ok_or_else(unreadable)?;
            if let Some((inner, its)) = self.look_into(content, |k| k.holds == Holds::Partitions || k.is_volume())? {
                layers.push(inner);
                kind = its;
            }
        }
        Ok(Some((layers, kind)))
    }
    /// What an item has in it, if the library can read that from any place.
    fn content(&self, layer: &Layer, item: u32) -> Res<Option<Content>> {
        let Some(from) = (unsafe { layer.archive.also(&HAS_STREAMS) }) else { return Ok(None) };
        let mut made = null_mut();
        let r = unsafe { (from.table::<StreamsTable>().stream)(from.0, item, &mut made) };
        let made = (!made.is_null()).then(|| Ref(made));
        self.trouble.check()?;
        if r == E_OUTOFMEMORY {
            return Err(Fault::NoMemory);
        }
        let Some(stream) = made.and_then(|made| unsafe { made.also(&IN) }) else { return Ok(None) };
        let table = unsafe { stream.table::<InTable>() };
        let (mut head, mut there) = (heap::filled(0, DEEP_HEAD), 0);
        while there < head.len() {
            let room = &mut head[there..];
            let mut n = 0;
            let r = unsafe { (table.read)(stream.0, room.as_mut_ptr(), room.len() as u32, &mut n) };
            self.trouble.check()?;
            if r != S_OK || n == 0 {
                break;
            }
            there += (n as usize).min(room.len());
        }
        let r = unsafe { (table.seek)(stream.0, 0, 0, null_mut()) };
        self.trouble.check()?;
        Ok((r == S_OK).then_some((stream, head)))
    }
    /// Opens it as one of these kinds.
    fn look_into(&self, content: Content, fits: impl Fn(&Kind) -> bool) -> Res<Option<(Layer, &'static Kind)>> {
        let (stream, head) = content;
        let Some(kind) = KINDS.iter().find(|k| fits(k) && k.is(&head, &[])) else { return Ok(None) };
        Ok(self.library.layer(kind, stream, self.opening, self.trouble)?.map(|layer| (layer, kind)))
    }

    /// All that is on the disk. None if the library finds out that the file is something else.
    pub fn open(&self, stop: &StopToken) -> Res<Option<(Vec<Item>, Vec<Part>)>> {
        let Some((layers, kind)) = self.layers()? else { return Ok(None) };
        let (mut items, mut parts) = (Vec::new(), Vec::new());
        if kind.is_volume() {
            Part::of_volume(layers, kind, "", &mut items, stop)?.into_iter().for_each(|part| parts.add(part));
            return Ok(Some((items, parts)));
        }
        let table = layers.last().unwrap();
        if kind.holds == Holds::Disk {
            // nobody knows what is on it, but it can be had
            let says = self.content(table, 0)?.and_then(|(_, head)| name_of_unreadable(&head));
            let name = self.path.file_stem().unwrap_or_default().to_string_lossy();
            let name = says.map_or_else(|| format!("{name}.img"), |says| format!("{name} ({says}).img"));
            let size = self.odd.or_else(|| table.property(0, SIZE).number());
            items.add(Item { name, size, ..Item::default() });
            parts.add(Part { first: 0, numbers: vec![0], layers, most: self.odd });
            return Ok(Some((items, parts)));
        }
        let mut found = Vec::new();
        let mut taken: Vec<Range<u64>> = Vec::new();
        let enough = available() / 2;
        let size = if layers.len() == 1 { self.size } else { layers[0].property(0, SIZE).number().unwrap_or(u64::MAX) };
        for i in 0..table.count()? {
            if stop.stopped() {
                return Err(Fault::Cancelled);
            }
            let (path, said) = (table.text(i, PATH), table.text(i, FILE_SYSTEM));
            // what lies between the partitions has no ending
            let is_free = kind.holds == Holds::Partitions && !path.contains('.');
            if is_free || said == RESERVED {
                continue;
            }
            // No disk has them one over the other. A hundred that are all the same one would only be there to fill the memory.
            let place = table.property(i, OFFSET).number().map(|from| {
                let size = table.property(i, SIZE).number().unwrap_or(0);
                from..from.saturating_add(size)
            });
            // What only keeps older programs away from a disk with a GPT says that it is as large as can be.
            let goes_on = place.as_ref().is_some_and(|place| place.end > size) && !said.contains("GPT");
            self.is_cut.set(self.is_cut.get() || goes_on);
            let is_apart = place.is_none_or(|place| {
                let is_apart = taken.iter().all(|other| place.end <= other.start || other.end <= place.start);
                taken.add(place);
                is_apart
            });
            let head = self.content(table, i)?.map(|(_, head)| head);
            let says = head.as_deref().and_then(name_of_unreadable);
            let is_volume = |head: &Vec<u8>| KINDS.iter().any(|k| k.is_volume() && k.is(head, &[]));
            let volume = if is_apart && head.as_ref().is_some_and(is_volume) { self.volume(i, enough)? } else { None };
            let label =
                volume.as_ref().and_then(|(layers, _)| layers.last()).map(|layer| layer.text_of_all(VOLUME_NAME));
            let label = label.unwrap_or_default();
            let name = [label.trim(), name_of(&path)].into_iter().find(|x| !x.is_empty()).unwrap_or("");
            // what it is for, unless it is one of those that Windows makes for people, or the library knows only its number
            let is_for = if said == "Windows BDP" || said.contains('-') { "" } else { &said };
            let name = match says {
                Some(says) if name.is_empty() || name.eq_ignore_ascii_case(says) => says.to_string(),
                Some(says) => format!("{name} ({says})"),
                None if name.is_empty() => is_for.to_string(),
                None => name.to_string(),
            };
            found.add((i, name.replace(['/', '\\'], "_"), volume));
        }
        // those of Macs have tables and gaps in them that nobody wants to see beside the files
        if matches!(kind.name, "DMG" | "APM") && found.iter().any(|x| x.2.is_some()) {
            found.retain(|x| x.2.is_some());
        }
        let is_alone = found.len() == 1;
        let mut images = Vec::new();
        for (i, name, volume) in found {
            let name = format!("{} {name}", i + 1).trim_end().to_string();
            let Some((layers, kind)) = volume else {
                images.add((i, name));
                continue;
            };
            if !is_alone {
                parts.add(Part { first: items.len() as u32, numbers: vec![0], layers: Vec::new(), most: None });
                items.add(Item { name: name.clone(), folder: true, ..Item::default() });
            }
            let folder = if is_alone { String::new() } else { format!("{name}/") };
            Part::of_volume(layers, kind, &folder, &mut items, stop)?.into_iter().for_each(|part| parts.add(part));
        }
        if !images.is_empty() {
            let first = items.len() as u32;
            for (i, name) in &images {
                let size = table.property(*i, SIZE).number();
                items.add(Item { name: format!("{name}.img"), size, ..Item::default() });
            }
            parts.add(Part { first, numbers: heap::gather(images.iter().map(|x| x.0)), layers, most: None });
        }
        Ok(Some((items, parts)))
    }
    /// The layers down to the files of a partition, and what kind of drive that is. None if the library cannot open it after all. `enough`: so much memory has to be left, as an image of less than a megabyte can ask for many gigabytes.
    fn volume(&self, partition: u32, enough: u64) -> Res<Option<(Vec<Layer>, &'static Kind)>> {
        if available() < enough {
            return Err(Fault::NoMemory);
        }
        // or the file has changed in the meantime
        let Some((mut layers, _)) = self.layers()? else { return Err(Fault::Damaged) };
        let Some(content) = self.content(layers.last().unwrap(), partition)? else { return Ok(None) };
        let Some((files, kind)) = self.look_into(content, Kind::is_volume)? else { return Ok(None) };
        layers.push(files);
        Ok(Some((layers, kind)))
    }
}
/// What whoever reads a QCOW2 image has to know, a bit for each. A program that does not know one must not open it.
fn needs_of_qcow(head: &[u8]) -> u64 {
    let version = u32::from_be_bytes(head[4..8].try_into().unwrap());
    if version >= 3 { u64::from_be_bytes(head[72..80].try_into().unwrap()) } else { 0 }
}
const IN_ANOTHER_FILE: u64 = 4;
/// Somebody has not closed it, something in it is damaged, it is packed in another way, and its tables have more in them. The library says by itself if it cannot do one of these.
const KNOWN_NEEDS: u64 = 1 | 2 | 8 | 16;
/// Whether the program that has written to it has found damage.
pub(super) fn is_damaged_qcow(head: &[u8]) -> bool {
    needs_of_qcow(head) & 2 != 0
}
/// Says the library of a VHDX file whose last changes only stand in its log. Windows puts them where they belong when it opens the disk.
pub(super) const NOT_CLOSED: &str = "LOG was not replayed";

/// What Windows calls the partition that it keeps for itself. There is never anything in it.
const RESERVED: &str = "Windows MSR";

/// "Basic data partition" for "1.Basic data partition.ntfs".
fn name_of(path: &str) -> &str {
    let name = path.split_once('.').map_or("", |(_, name)| name);
    name.rsplit_once('.').map_or("", |(name, _)| name)
}

/// What a drive needs for itself, such as `$MFT` and the journal. The library puts that into a folder that is not there. Whoever has made one with that name finds it in the list.
pub(super) fn is_for_the_system(item: &Item) -> bool {
    /// How Linux calls files that have no name.
    const OF_LINUX: [&str; 11] = [
        "0",
        "Bad",
        "Root",
        "UserQuota",
        "GroupQuota",
        "BootLoader",
        "Undelete",
        "Resize",
        "Journal",
        "Exclude",
        "Replica",
    ];
    const NOBODY_SEES_IT: u32 = HIDDEN | SYSTEM;
    let (folder, name) = item.name.split_once(['/', '\\']).unwrap_or((&item.name, ""));
    match folder {
        "[SYSTEM]" if name.is_empty() => item.folder && item.attributes & NOBODY_SEES_IT == NOBODY_SEES_IT,
        "[SYSTEM]" => name.starts_with('$'),
        "[SYS]" if name.is_empty() => item.folder && item.modified == 0,
        "[SYS]" => OF_LINUX.contains(&name),
        // where a Mac keeps the contents of files with several names. It is always there, and mostly empty.
        _ => {
            item.folder
                && matches!(
                    name.rsplit(['/', '\\']).next(),
                    Some("[HFS+ Private Data]" | ".HFS+ Private Directory Data\r")
                )
        }
    }
}

/// What the library cannot open says where it is as well, so that people know what they have there.
fn name_of_unreadable(head: &[u8]) -> Option<&'static str> {
    const KNOWN: [(&str, usize, &[u8]); 9] = [
        ("BitLocker", 3, b"-FVE-FS-"),
        ("ReFS", 3, b"ReFS\0"),
        ("exFAT", 3, b"EXFAT   "),
        ("XFS", 0, b"XFSB"),
        ("Btrfs", 0x1_0040, b"_BHRfS_M"),
        ("F2FS", 1024, b"\x10\x20\xf5\xf2"),
        ("LUKS", 0, b"LUKS\xba\xbe"),
        ("LVM", 512, b"LABELONE"),
        ("swap", 4086, b"SWAPSPACE2"),
    ];
    KNOWN.iter().find(|(_, at, mark)| head[*at..].starts_with(mark)).map(|x| x.0)
}
/// All of these are within that.
const DEEP_HEAD: usize = 0x1_0048;

/// Whether there is a table of partitions at the end of the first sector, and not just its mark.
pub(super) fn is_partition_table(head: &[u8]) -> bool {
    let entries = head[446..510].as_chunks::<16>().0;
    let number = |x: &[u8; 16], at: usize| u32::from_le_bytes(x[at..at + 4].try_into().unwrap());
    let is_used = |x: &&[u8; 16]| x[4] != 0;
    entries.iter().all(|x| x[0] & 0x7f == 0)
        && entries.iter().any(|x| x[4] != 0)
        && entries.iter().filter(is_used).all(|x| number(x, 8) != 0 && number(x, 12) != 0)
}
/// That of older Macs: the first partition is the table itself.
pub(super) fn is_apple_table(head: &[u8]) -> bool {
    head[512..].starts_with(b"PM") && matches!(head[2..4], [2 | 4 | 8 | 16, 0])
}
/// Two bytes would be there by chance now and then.
pub(super) fn is_ext(head: &[u8]) -> bool {
    let number = |at: usize| u32::from_le_bytes(head[1024 + at..][..4].try_into().unwrap());
    let (blocks_in_group, inodes_in_group) = (number(32), number(40));
    // the size of a block, and the revision
    number(24) <= 6 && number(76) <= 1 && blocks_in_group != 0 && inodes_in_group != 0
}
/// A program that starts, and sectors of a usual size.
pub(super) fn is_fat(head: &[u8]) -> bool {
    matches!(head[0], 0xeb | 0xe9) && head[510..512] == [0x55, 0xaa] && matches!(head[11..13], [0, 2 | 4 | 8 | 16])
}

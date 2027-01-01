#!/usr/bin/env python3
"""Makes the volumes in windows.furl. Needs Windows with Python, administrator rights, a furl.exe and an empty disk. Everything on that disk goes, so only
ever run it in a virtual PC:

    python windows.py DISK_NUMBER FOLDER FURL.EXE [CLUSTER...]          then: furl a -3 windows.furl FOLDER/*.img

A disk with sectors of 512 bytes gives three volumes, and one with sectors of 4096 bytes another one (python windows.py 3 FOLDER FURL.EXE 4096).

NAME.img is a volume that Windows itself has made, taken from a shadow copy, with everything on it that leaves something of its own there. Every line in a
file says to which one it belongs. In the end all files, and most of what NTFS keeps for itself, are moved around in small pieces, as if the volume had been
in use for years: then `$MFT` lies in more places than fit in one record. Of the log only the pages stay that say something.
"""
import ctypes, os, random, struct, subprocess, sys
from ctypes import wintypes as w

k = ctypes.WinDLL("kernel32", use_last_error=True)
nt = ctypes.WinDLL("ntdll")
k.CreateFileW.restype = w.HANDLE
k.CreateFileW.argtypes = w.LPCWSTR, w.DWORD, w.DWORD, ctypes.c_void_p, w.DWORD, w.DWORD, w.HANDLE
k.DeviceIoControl.argtypes = w.HANDLE, w.DWORD, ctypes.c_void_p, w.DWORD, ctypes.c_void_p, w.DWORD, ctypes.c_void_p, ctypes.c_void_p
k.CloseHandle.argtypes = (w.HANDLE,)
SET_COMPRESSION, SET_SPARSE, SET_ZERO, MOVE, PLACES, MAP = 0x9C040, 0x900C4, 0x980C8, 0x90074, 0x90073, 0x9006F
LETTER = "V"
TOP = LETTER + ":\\"


def control(path, code, data, answer=0, access=0xC0000000):
    h = k.CreateFileW(path, access, 7, None, 3, 0x02000000, None)
    if h == ctypes.c_void_p(-1).value:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        out, n = ctypes.create_string_buffer(answer), w.DWORD()
        if not k.DeviceIoControl(h, code, data, len(data), out, answer, ctypes.byref(n), None) and ctypes.get_last_error() != 234:
            raise ctypes.WinError(ctypes.get_last_error())
        return out.raw[:n.value]
    finally:
        k.CloseHandle(h)


def run(*a, ok=(0,)):
    p = subprocess.run(a, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
    if p.returncode not in ok:
        raise RuntimeError(f"{a}: {p.returncode} {p.stdout}")
    return p.stdout


def ps(script):
    return run("powershell.exe", "-NoProfile", "-Command", "$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; " + script)


def text(name, size):
    line = f"{name}:%07d\n"
    return "".join(line % i for i in range(size // len(line % 0) + 1)).encode()[:size]


def write(path, size):
    os.makedirs(os.path.dirname(TOP + path), exist_ok=True)
    with open(TOP + path, "wb") as f:
        f.write(text(path.replace("\\", "/"), size))


def attributes_of_others(path, name, value):
    """What OS/2 had, and what Windows uses for its own programs"""
    entry = struct.pack("<IBBH", 0, 0, len(name), len(value)) + name + b"\0" + value
    status = (ctypes.c_void_p * 2)()
    h = k.CreateFileW(path, 0x10, 7, None, 3, 0x02000000, None)
    assert h != ctypes.c_void_p(-1).value
    r = nt.NtSetEaFile(w.HANDLE(h), ctypes.byref(status), entry, len(entry))
    k.CloseHandle(h)
    assert r == 0, hex(r & 0xFFFFFFFF)


def places(path):
    """[(first cluster of the file, clusters, where)]"""
    d = control(path, PLACES, struct.pack("<q", 0), 1 << 20, 0x80)
    n, at = struct.unpack_from("<Iq", d.ljust(16, b"\0"), 0)[0], struct.unpack_from("<q", d, 8)[0]
    out = []
    for i in range(n):
        end, lcn = struct.unpack_from("<qq", d, 16 + 16 * i)
        out.append((at, end - at, lcn))
        at = end
    return out


def shuffle(names, rounds, r, cluster):
    """Moves pieces of them to other places, wherever something is free"""
    done = refused = 0
    drive = k.CreateFileW(rf"\\.\{LETTER}:", 0xC0000000, 3, None, 3, 0, None)
    assert drive != ctypes.c_void_p(-1).value
    for _ in range(rounds):
        name = r.choice(names)
        try:
            runs = [x for x in places(TOP + name) if x[2] >= 0]
        except OSError:
            continue
        if not runs:
            continue
        first, count, _ = r.choice(runs)
        d = control(rf"\\.\{LETTER}:", MAP, struct.pack("<q", 0), 1 << 20)
        total, bits = struct.unpack_from("<q", d, 8)[0], d[16:]
        # packed ones and those with holes go in units of 16 clusters, and the table of all files in the smallest that there are
        unit = 1 if cluster > 4096 else 2 if name.startswith("$MFT") else 16
        a = first // unit * unit
        size = unit
        for _ in range(60):
            to = r.randrange(total - size)
            if all(not bits[c >> 3] >> (c & 7) & 1 for c in range(to, to + size)):
                break
        else:
            continue
        h = k.CreateFileW(TOP + name, 0x80 | 0x100000, 7, None, 3, 0x02000000, None)
        if h == ctypes.c_void_p(-1).value:
            continue
        a = first + r.randrange(0, count, unit) if first % unit == 0 else a
        ask, n = struct.pack("<QqqI4x", h, a, to, size), w.DWORD()
        if k.DeviceIoControl(w.HANDLE(drive), MOVE, ask, len(ask), None, 0, ctypes.byref(n), None):
            done += 1
        else:
            refused += 1
        k.CloseHandle(h)
    k.CloseHandle(drive)
    print(f"   {done} pieces moved, {refused} refused")


def fill(r, many, cluster):
    for i in range(many):
        write(f"Many\\one of many files with longer names, number {i}.txt", 10 + 15 * (i % 60))
    for i in range(40):
        write(f"Docs\\letter {i}.txt", 1000 + 900 * i)
    write("Docs\\large.txt", 1_500_000)
    write("Docs\\empty.txt", 0)
    write("Windows\\System32\\notes.txt", 3000)
    # packed by NTFS, with holes, and both
    os.makedirs(TOP + "Packed")
    if cluster <= 4096:  # NTFS cannot pack files with larger ones
        control(TOP + "Packed", SET_COMPRESSION, struct.pack("<H", 1))
    for i in range(6):
        write(f"Packed\\lines {i}.txt", 200_000 + 40_000 * i)
    with open(TOP + "Packed\\noise.bin", "wb") as f:
        f.write(random.Random(5).randbytes(40_000))
    for name in ("holes.txt", "Packed\\holes.txt"):
        write(name, 1_600_000)
        control(TOP + name, SET_SPARSE, b"")
        for i in range(0, 24, 3):
            control(TOP + name, SET_ZERO, struct.pack("<qq", i << 16, (i + 2) << 16))
    with open(TOP + "much room.bin", "wb") as f:
        control(TOP + "much room.bin", SET_SPARSE, b"")
        f.seek(40 << 30)
        f.write(b"the end")
    # more than one content, many names, links
    for i in range(30):
        with open(TOP + f"Docs\\letter {i % 7}.txt:stream {i}", "wb") as f:
            f.write(text(f"stream {i}", 20 + 700 * i))
    os.makedirs(TOP + "Names")
    for i in range(60):
        os.link(TOP + "Docs\\letter 30.txt", TOP + f"Names\\another name for the same letter, number {i}.txt")
    run("cmd.exe", "/c", "mklink", "/j", TOP + "junction", TOP + "Docs")
    run("cmd.exe", "/c", "mklink", TOP + "link", "Docs\\letter 1.txt")
    attributes_of_others(TOP + "Docs\\letter 2.txt", b"FURL.SMALL", b"a little")
    attributes_of_others(TOP + "Docs\\letter 3.txt", b"FURL.LARGE", b"much " * 6000)
    for i in range(5):
        run("fsutil.exe", "objectid", "create", TOP + f"Docs\\letter {i}.txt")
    run("icacls.exe", TOP + "Docs\\letter 9.txt", "/deny", "*S-1-5-32-546:(W)")
    run("fsutil.exe", "usn", "createjournal", "m=1048576", "a=65536", LETTER + ":")
    run("fsutil.exe", "quota", "track", LETTER + ":")
    # some go, and others take their place
    for i in range(0, many, 3):
        os.remove(TOP + f"Many\\one of many files with longer names, number {i}.txt")
    for i in range(0, many, 9):
        write(f"Many\\a younger one, number {i}.txt", 700 + i % 400)
    write("pagefile.sys", 300_000)
    write("gone.txt", 900_000)
    os.remove(TOP + "gone.txt")


# what NTFS keeps for itself, more often what matters more
OWN = ["$MFT::$DATA"] * 40 + ["$MFT::$BITMAP", "$AttrDef", "$Secure:$SDS:$DATA", "$Secure:$SDS:$DATA", "$Secure:$SII:$INDEX_ALLOCATION",
       "$Secure:$SDH:$INDEX_ALLOCATION", "$UpCase", "$Extend\\$UsnJrnl:$J:$DATA", "$Extend\\$RmMetadata\\$TxfLog\\$Tops:$T:$DATA",
       "$Extend\\$RmMetadata\\$TxfLog\\$TxfLog.blf", "$Extend\\$RmMetadata\\$Repair", "$Extend\\$ObjId:$O:$INDEX_ALLOCATION",
       "Many:$I30:$INDEX_ALLOCATION", "Many:$I30:$INDEX_ALLOCATION", "Names:$I30:$INDEX_ALLOCATION", "Docs\\letter 3.txt::$EA"]


def volume_in(file):
    """The volume out of a file with the contents of a whole disk, without the pages of its log that say nothing any more"""
    with open(file, "rb") as f:
        disk = f.read()
    sector = 512 if disk[512:520] == b"EFI PART" else 4096
    entries = struct.unpack_from("<Q", disk, sector + 72)[0] * sector
    first, last = struct.unpack_from("<QQ", disk, entries + 32)
    data = bytearray(disk[first * sector:(last + 1) * sector])
    cluster = struct.unpack_from("<H", data, 11)[0] * (data[13] if data[13] <= 128 else 1 << 256 - data[13])
    table, size = struct.unpack_from("<Q", data, 48)[0] * cluster, struct.unpack_from("<b", data, 64)[0]
    size = size * cluster if size > 0 else 1 << -size
    # the record of the log, with the ends of its sectors back where they belong
    r = data[table + 2 * size:table + 3 * size]
    assert r[:4] == b"FILE" and struct.unpack_from("<I", r, 44)[0] == 2
    marks, n = struct.unpack_from("<HH", r, 4)
    for i in range(1, n):
        r[i * 512 - 2:i * 512] = r[marks + 2 * i:marks + 2 * i + 2]
    at = struct.unpack_from("<H", r, 20)[0]
    while struct.unpack_from("<I", r, at)[0] != 0x80:
        at += struct.unpack_from("<I", r, at + 4)[0]
    # where its bytes are on the volume, one place for each of them in steps of a sector
    code, place, places_of_log = at + struct.unpack_from("<H", r, at + 32)[0], 0, []
    while r[code]:
        a, b = r[code] & 15, r[code] >> 4
        count = int.from_bytes(r[code + 1:code + 1 + a], "little")
        place += int.from_bytes(r[code + 1 + a:code + 1 + a + b], "little", signed=True)
        places_of_log += range(place * cluster, (place + count) * cluster, 512)
        code += 1 + a + b
    log = b"".join(data[p:p + 512] for p in places_of_log)
    about = struct.unpack_from("<H", log, 24)[0]
    newest, bits = struct.unpack_from("<Q", log, about)[0], 64 - struct.unpack_from("<I", log, about + 16)[0]
    page = ((newest & (1 << bits) - 1) << 3) // 4096
    for i, p in enumerate(places_of_log):
        if i // 8 not in (0, 1, 2, 3, page, page + 1):
            data[p:p + 512] = b"\xff" * 512
    return data


def make(disk, folder, furl, cluster, megabytes, many, sector):
    r = random.Random(cluster)
    name = f"clusters of {cluster}, sectors of {sector}" + (", large records" if sector == 4096 else "")
    print(name, flush=True)
    ps(f"""$d = Get-Disk -Number {disk}; if ($d.IsBoot -or $d.IsSystem) {{ throw 'not that one' }}
if ($d.PartitionStyle -ne 'RAW') {{ Clear-Disk -Number {disk} -RemoveData -RemoveOEM -Confirm:$false }}
if ((Get-Disk -Number {disk}).PartitionStyle -eq 'RAW') {{ Initialize-Disk -Number {disk} -PartitionStyle GPT }}
New-Partition -DiskNumber {disk} -Size {megabytes}MB -DriveLetter {LETTER} | Format-Volume -FileSystem NTFS -AllocationUnitSize {cluster} -NewFileSystemLabel 'Furl test' -ShortFileNameSupport $true {'-UseLargeFRS' if sector == 4096 else ''} -Confirm:$false | Out-Null""")
    fill(r, many, cluster)
    names = [os.path.relpath(os.path.join(t, f), TOP) for t, _, fs in os.walk(TOP) for f in fs if "System Volume" not in t and "junction" not in t]
    shuffle([n for n in names if os.path.getsize(TOP + n) > 4 * cluster] * 2 + OWN * 3, 2500, r, cluster)
    print("   $MFT lies in", len(places(TOP + "$MFT")), "pieces")
    # Furl makes the shadow copy, and leaves out what is free
    archive, whole = os.path.join(folder, "one.furl"), os.path.join(folder, "one.disk")
    run(furl, "m", archive, LETTER + ":")
    run(furl, "restore", archive, whole, "--experimental", "-y")
    with open(os.path.join(folder, name + ".img"), "wb") as f:
        f.write(volume_in(whole))
    os.remove(archive)
    os.remove(whole)
    ps(f"Clear-Disk -Number {disk} -RemoveData -RemoveOEM -Confirm:$false")


if __name__ == "__main__":
    disk, folder, furl = int(sys.argv[1]), sys.argv[2], sys.argv[3]
    os.makedirs(folder, exist_ok=True)
    sector = int(ps(f"(Get-Disk -Number {disk}).LogicalSectorSize"))
    for c in map(int, sys.argv[4:] or ("512", "4096", "65536")):
        make(disk, folder, furl, c, {512: 24, 4096: 64, 65536: 160}[c], 500, sector)

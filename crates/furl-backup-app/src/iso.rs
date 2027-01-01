//! Writes a folder into an ISO file from which a PC can start. Windows does the work (IMAPI), as it does for people who burn a disc.
use std::fs::File;
use std::io::Write;
use std::path::Path;

use furl_engine::StopToken;
use windows::Win32::Foundation::VARIANT_FALSE;
use windows::Win32::Storage::Imapi::{
    BootOptions, EmulationNone, FsiFileSystemISO9660, FsiFileSystemJoliet, FsiFileSystemUDF, FsiFileSystems,
    IBootOptions, IFileSystemImage2, MsftFileSystemImage, PlatformEFI, PlatformId, PlatformX86,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch, STGM_READ,
};
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayDestroy, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_VARIANT};
use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;
use windows::core::{BSTR, HSTRING, Interface};

/// `windows`: its folder, where the small programs lie with which a disc begins.
pub fn write(folder: &Path, to: &Path, windows: &Path, share: &dyn Fn(f64), stop: &StopToken) -> Result<(), String> {
    let begun = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let done = write_in_com(folder, to, windows, share, stop);
    if begun.is_ok() {
        unsafe { CoUninitialize() };
    }
    done
}
fn write_in_com(folder: &Path, to: &Path, windows: &Path, share: &dyn Fn(f64), stop: &StopToken) -> Result<(), String> {
    let why = |e: windows::core::Error| format!("Windows couldn't make the ISO file: {}", e.message());
    let on_disc = |e: std::io::Error| format!("{}: {e}", to.display());
    let boot = windows.join(r"Boot\DVD");
    // The one for EFI lies in a folder for each language, and is the same in all of them. It comes in two kinds, and the other one waits five seconds for a key: whoever isn't quick enough only sees an error.
    let folders: Vec<_> =
        std::fs::read_dir(boot.join("EFI")).into_iter().flatten().flatten().map(|x| x.path()).collect();
    let mut of_efi =
        ["efisys_noprompt.bin", "efisys.bin"].into_iter().flat_map(|name| folders.iter().map(move |x| x.join(name)));
    let of_efi = of_efi.find(|x| x.is_file());
    let starts = [(PlatformX86, Some(boot.join(r"PCAT\etfsboot.com"))), (PlatformEFI, of_efi)];
    unsafe {
        let image: IFileSystemImage2 = CoCreateInstance(&MsftFileSystemImage, None, CLSCTX_ALL).map_err(why)?;
        image.SetFreeMediaBlocks(0).map_err(why)?; // as large as it has to be, and not as a CD
        let systems = FsiFileSystemISO9660.0 | FsiFileSystemJoliet.0 | FsiFileSystemUDF.0;
        image.SetFileSystemsToCreate(FsiFileSystems(systems)).map_err(why)?;
        image.SetVolumeName(&BSTR::from("FURL")).map_err(why)?;
        let mut all = Vec::new();
        for (platform, file) in starts {
            if let Some(file) = file.filter(|x| x.is_file()) {
                all.push(start_with(&file, platform).map_err(why)?);
            }
        }
        if all.is_empty() {
            return Err("This Windows doesn't have the files needed to start a PC from an ISO file.".into());
        }
        let array = SafeArrayCreateVector(VT_VARIANT, 0, all.len() as u32);
        let mut put = Ok(());
        for (i, x) in all.iter().enumerate() {
            put = put.and(SafeArrayPutElement(array, &(i as i32), (x as *const VARIANT).cast()));
        }
        let set = put.and_then(|()| image.SetBootImageOptionsArray(array));
        _ = SafeArrayDestroy(array);
        set.map_err(why)?;
        image
            .Root()
            .and_then(|root| root.AddTree(&BSTR::from(&*folder.to_string_lossy()), VARIANT_FALSE))
            .map_err(why)?;
        let result = image.CreateResultImage().map_err(why)?;
        let size = result.TotalBlocks().map_err(why)? as u64 * result.BlockSize().map_err(why)? as u64;
        let stream = result.ImageStream().map_err(why)?;
        let (mut file, mut piece, mut done) = (File::create(to).map_err(on_disc)?, vec![0u8; 1 << 20], 0u64);
        loop {
            if stop.stopped() {
                return Err("Cancelled.".into());
            }
            let mut n = 0;
            stream.Read(piece.as_mut_ptr().cast(), piece.len() as u32, Some(&mut n)).ok().map_err(why)?;
            if n == 0 {
                break;
            }
            file.write_all(&piece[..n as usize]).map_err(on_disc)?;
            done += u64::from(n);
            share(done as f64 / size.max(1) as f64);
        }
        if done != size {
            return Err("Windows ended the ISO file too early.".into());
        }
        file.sync_all().map_err(on_disc)
    }
}
unsafe fn start_with(file: &Path, platform: PlatformId) -> windows::core::Result<VARIANT> {
    unsafe {
        let options: IBootOptions = CoCreateInstance(&BootOptions, None, CLSCTX_ALL)?;
        let stream = SHCreateStreamOnFileEx(&HSTRING::from(file), STGM_READ.0, 0, false, None)?;
        options.SetManufacturer(&BSTR::from("Furl"))?;
        options.SetPlatformId(platform)?;
        options.AssignBootImage(&stream)?;
        // only after that: the one for EFI is as large as a floppy disk, and Windows then decides that it is one
        options.SetEmulation(EmulationNone)?;
        Ok(VARIANT::from(options.cast::<IDispatch>()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Furl reads what Windows has written. That a PC starts from it, only a virtual PC can show.
    #[test]
    fn what_is_in_it() {
        let room = std::env::temp_dir().join(format!("furl-iso-{}", std::process::id()));
        let (folder, iso) = (room.join("files"), room.join("new.iso"));
        std::fs::create_dir_all(folder.join("sources")).unwrap();
        let bytes: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 253) as u8).collect();
        std::fs::write(folder.join(r"sources\boot.wim"), &bytes).unwrap();
        std::fs::write(folder.join(crate::rescue::ABOUT), "{}").unwrap();
        let windows = std::env::var_os("SystemRoot").unwrap();
        let (last, stop) = (std::cell::Cell::new(0.0), StopToken::new());
        write(&folder, &iso, Path::new(&windows), &|x| last.set(x), &stop).unwrap();
        assert_eq!(last.get(), 1.0);
        let image = std::fs::read(&iso).unwrap();
        assert_eq!(&image[0x8801..0x8806], b"CD001", "a disc that a PC starts from says so in its second block");
        assert_eq!(&image[0x8807..0x881E], b"EL TORITO SPECIFICATION");
        // in the catalogue: one for a BIOS, and behind it one for EFI
        let at = u32::from_le_bytes(image[0x8847..0x884B].try_into().unwrap()) as usize * 2048;
        assert!(image[at] == 1 && image[at + 1] == 0 && image[at + 32] == 0x88);
        assert!(image[at + 64] == 0x91 && image[at + 65] == 0xEF, "{:?}", &image[at..at + 96]);
        // Neither may behave like a floppy disk, which Windows wants for images of that size. A virtual PC starts all the same, but Windows' own discs don't do that.
        let (bios, efi) = (&image[at + 32..at + 64], &image[at + 96..at + 128]);
        assert!(bios[..2] == [0x88, 0] && efi[..2] == [0x88, 0], "{bios:x?} {efi:x?}");
        assert!(image.windows(4096).step_by(2048).any(|x| x == &bytes[..4096]));
        stop.stop();
        assert!(write(&folder, &iso, Path::new(&windows), &|_| {}, &stop).is_err());
        std::fs::remove_dir_all(room).unwrap();
    }
}

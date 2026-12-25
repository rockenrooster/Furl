//! Writes pixels to PNG and ICO files.
use std::path::Path;

use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::*;
use windows::core::Result;

use super::device::Image;

/// Premultiplied to straight alpha, which is what files store. As bytes, rows from top to bottom.
fn straight(image: &Image) -> Vec<u8> {
    let pixel = |&p: &u32| {
        let a = p >> 24;
        if a == 0 || a == 255 {
            return p.to_le_bytes();
        }
        let part = |shift: u32| (((p >> shift & 255) * 255 + a / 2) / a).min(255) << shift;
        (a << 24 | part(16) | part(8) | part(0)).to_le_bytes()
    };
    image.pixels.iter().flat_map(pixel).collect()
}

/// COM must be running in this thread.
pub fn encode_png(image: &Image) -> Result<Vec<u8>> {
    unsafe {
        let stream = CreateStreamOnHGlobal(Default::default(), true)?;
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatPng, core::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, core::ptr::null_mut())?;
        let frame = frame.unwrap();
        frame.Initialize(None)?;
        frame.SetSize(image.width, image.height)?;
        let mut format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut format)?;
        if format != GUID_WICPixelFormat32bppBGRA {
            return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL));
        }
        let stride = image
            .width
            .checked_mul(4)
            .ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_INVALIDARG))?;
        let pixels = straight(image);
        frame.WritePixels(image.height, stride, &pixels)?;
        frame.Commit()?;
        encoder.Commit()?;
        let mut facts = STATSTG::default();
        stream.Stat(&mut facts, STATFLAG_NONAME)?;
        let size = u32::try_from(facts.cbSize)
            .map_err(|_| windows::core::Error::from_hresult(windows::Win32::Foundation::E_OUTOFMEMORY))?;
        let mut out = vec![0; size as usize];
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        stream.Read(out.as_mut_ptr().cast(), size, None).ok()?;
        Ok(out)
    }
}
pub fn save_png(image: &Image, path: &Path) -> Result<()> {
    Ok(std::fs::write(path, encode_png(image)?)?)
}

/// A device-independent bitmap as icons store it: bottom row first, double height, then an AND mask.
fn icon_bitmap(image: &Image) -> Vec<u8> {
    let (width, height) = (image.width as usize, image.height as usize);
    let mut out = Vec::new();
    for v in [40, image.width, image.height * 2, 32 << 16 | 1, 0, 0, 0, 0, 0, 0] {
        out.extend(v.to_le_bytes()); // BITMAPINFOHEADER
    }
    let pixels = straight(image);
    for row in pixels.chunks(width * 4).rev() {
        out.extend(row);
    }
    for y in (0..height).rev() {
        let mut mask = vec![0u8; width.div_ceil(32) * 4];
        for x in 0..width {
            if pixels[(y * width + x) * 4 + 3] == 0 {
                mask[x / 8] |= 0x80 >> (x % 8);
            }
        }
        out.extend(mask);
    }
    out
}
/// One icon file with every size given. 256 px is stored as PNG, the rest as plain bitmaps, which every version of Windows and
/// every resource compiler reads.
pub fn save_ico(sizes: &[Image], path: &Path) -> Result<()> {
    let mut payloads = Vec::new();
    for image in sizes {
        payloads.push(if image.width >= 256 { encode_png(image)? } else { icon_bitmap(image) });
    }
    let mut out: Vec<u8> = [0, 1, sizes.len() as u16].iter().flat_map(|v| v.to_le_bytes()).collect();
    let mut offset = 6 + 16 * sizes.len();
    for (image, payload) in sizes.iter().zip(&payloads) {
        out.extend([image.width as u8, image.height as u8, 0, 0, 1, 0, 32, 0]);
        out.extend((payload.len() as u32).to_le_bytes());
        out.extend((offset as u32).to_le_bytes());
        offset += payload.len();
    }
    out.extend(payloads.concat());
    Ok(std::fs::write(path, out)?)
}

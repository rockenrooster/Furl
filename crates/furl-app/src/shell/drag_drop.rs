//! OLE drag and drop, both ways.
use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::mem::ManuallyDrop;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::OnceLock;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::{MK_LBUTTON, MK_RBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::*;
use windows::core::*;
use windows_core::implement;

use crate::base::here::{Here, guarded};
use crate::gfx::device::Image;
use crate::ui::host::DragOut;

const HGLOBAL_KIND: u32 = TYMED_HGLOBAL.0 as u32;
const STREAM_KIND: u32 = TYMED_ISTREAM.0 as u32;
const FILES: FORMATETC = FORMATETC {
    cfFormat: CF_HDROP.0,
    ptd: std::ptr::null_mut(),
    dwAspect: DVASPECT_CONTENT.0,
    lindex: -1,
    tymed: HGLOBAL_KIND,
};
fn preferred_effect() -> u16 {
    static FORMAT: OnceLock<u16> = OnceLock::new();
    *FORMAT.get_or_init(|| unsafe { RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) as u16 })
}
fn failure<T>(code: HRESULT) -> Result<T> {
    Err(Error::from_hresult(code))
}
/// Movable memory with these bytes in it, as COM wants to have everything.
fn memory_with(bytes: &[u8]) -> Result<STGMEDIUM> {
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
        let ptr = GlobalLock(memory).cast::<u8>();
        if ptr.is_null() {
            _ = GlobalFree(Some(memory));
            return failure(E_OUTOFMEMORY);
        }
        ptr.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
        _ = GlobalUnlock(memory);
        Ok(in_memory(memory))
    }
}
fn in_memory(memory: HGLOBAL) -> STGMEDIUM {
    STGMEDIUM { tymed: HGLOBAL_KIND, u: STGMEDIUM_0 { hGlobal: memory }, pUnkForRelease: ManuallyDrop::new(None) }
}
fn file_list(paths: &[PathBuf]) -> Result<STGMEDIUM> {
    let header = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, fWide: TRUE, ..Default::default() };
    let header = unsafe { std::slice::from_raw_parts((&raw const header).cast::<u8>(), size_of::<DROPFILES>()) };
    let names = paths.iter().flat_map(|p| p.as_os_str().encode_wide().chain([0])).chain([0]);
    memory_with(&header.iter().copied().chain(names.flat_map(u16::to_le_bytes)).collect::<Vec<u8>>())
}

// ---- in

pub fn dropped_files(data: Option<&IDataObject>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Some(Ok(mut medium)) = data.map(|data| unsafe { data.GetData(&FILES) }) else { return out };
    unsafe {
        if medium.tymed == HGLOBAL_KIND && !medium.u.hGlobal.0.is_null() {
            let drop = HDROP(medium.u.hGlobal.0);
            for i in 0..DragQueryFileW(drop, u32::MAX, None) {
                let mut name = vec![0u16; DragQueryFileW(drop, i, None) as usize + 1];
                let length = DragQueryFileW(drop, i, Some(&mut name)) as usize;
                if length != 0 {
                    out.push(OsString::from_wide(&name[..length]).into());
                }
            }
        }
        ReleaseStgMedium(&mut medium);
    }
    out
}

pub struct DropCalls {
    /// Returns whether they may be dropped here.
    pub enter: Box<dyn Fn(Vec<PathBuf>) -> bool>,
    /// In screen pixels; often.
    pub over: Box<dyn Fn(POINT)>,
    pub leave: Box<dyn Fn()>,
    pub drop: Box<dyn Fn(Vec<PathBuf>)>,
}
struct Target {
    window: HWND,
    calls: DropCalls,
    helper: Option<IDropTargetHelper>,
    wanted: Cell<bool>,
}
/// Files dragged from elsewhere onto the window.
#[implement(IDropTarget, Agile = false)]
struct DropTarget(Here<Target>);
pub fn drop_target(window: HWND, calls: DropCalls) -> IDropTarget {
    let helper = unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) }.ok();
    DropTarget(Here::new(Target { window, calls, helper, wanted: Cell::new(false) })).into()
}
impl Target {
    /// What the pointer shows.
    fn effect(&self, out: *mut DROPEFFECT) -> DROPEFFECT {
        let effect = if self.wanted.get() { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
        if !out.is_null() {
            unsafe { out.write(effect) };
        }
        effect
    }
}
fn pixel(p: &POINTL) -> POINT {
    POINT { x: p.x, y: p.y }
}
impl IDropTarget_Impl for DropTarget_Impl {
    fn DragEnter(
        &self, data: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT,
    ) -> Result<()> {
        guarded(|| {
            let files = dropped_files(data.as_ref());
            self.0.wanted.set(!files.is_empty() && (self.0.calls.enter)(files));
            let effect = self.0.effect(effect);
            if let Some(helper) = &self.0.helper {
                _ = unsafe { helper.DragEnter(self.0.window, data.as_ref(), &pixel(at), effect) };
            }
            Ok(())
        })
    }
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        guarded(|| {
            let effect = self.0.effect(effect);
            if let Some(helper) = &self.0.helper {
                _ = unsafe { helper.DragOver(&pixel(at), effect) };
            }
            if self.0.wanted.get() {
                (self.0.calls.over)(pixel(at));
            }
            Ok(())
        })
    }
    fn DragLeave(&self) -> Result<()> {
        guarded(|| {
            if let Some(helper) = &self.0.helper {
                _ = unsafe { helper.DragLeave() };
            }
            self.0.wanted.set(false);
            (self.0.calls.leave)();
            Ok(())
        })
    }
    fn Drop(&self, data: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        guarded(|| {
            let effect = self.0.effect(effect);
            if let Some(helper) = &self.0.helper {
                _ = unsafe { helper.Drop(data.as_ref(), &pixel(at), effect) };
            }
            if self.0.wanted.replace(false) {
                (self.0.calls.drop)(dropped_files(data.as_ref()));
            } else {
                (self.0.calls.leave)();
            }
            Ok(())
        })
    }
}

// ---- out

struct Extra {
    format: FORMATETC,
    medium: STGMEDIUM,
}
impl Drop for Extra {
    fn drop(&mut self) {
        unsafe { ReleaseStgMedium(&mut self.medium) };
    }
}
type Extract = Box<dyn FnOnce() -> Option<PathBuf>>;
struct Dragged {
    names: Vec<String>,
    extract: Cell<Option<Extract>>,
    folder: RefCell<Option<PathBuf>>,
    /// Whatever the shell attaches: drag image, drop description...
    extras: RefCell<Vec<Extra>>,
    /// The button came up over a target.
    released: Rc<Cell<bool>>,
    in_background: Cell<bool>,
    busy: Cell<bool>,
}
/// Archive entries on their way to Explorer. Until the button is released only their names exist; the files are extracted when
/// the target asks for them after the drop, from a background thread of its own if it can.
#[implement(IDataObject, IDataObjectAsyncCapability, Agile = false)]
struct DragData(Here<Dragged>);
/// Second: to be set when the button is let go over a target.
pub fn drag_data(drag: DragOut) -> (IDataObject, Rc<Cell<bool>>) {
    let released = Rc::new(Cell::new(false));
    let dragged = Dragged {
        names: drag.names,
        extract: Cell::new(Some(drag.extract)),
        folder: RefCell::default(),
        extras: RefCell::default(),
        released: released.clone(),
        in_background: Cell::new(true),
        busy: Cell::default(),
    };
    (DragData(Here::new(dragged)).into(), released)
}
impl Dragged {
    fn files(&self) -> Result<STGMEDIUM> {
        let released = self.released.get();
        // With that it lets go of the archive, however long the target keeps this object.
        if let Some(extract) = released.then(|| self.extract.take()).flatten() {
            let folder = extract();
            *self.folder.borrow_mut() = folder;
        }
        let folder = self.folder.borrow().clone();
        if released && folder.is_none() {
            return failure(E_ABORT);
        }
        // Some targets look at the names while the drag is still going on; the files come later.
        let there = |path: &PathBuf| folder.is_none() || path.symlink_metadata().is_ok(); // damaged; the app has said so
        let base = folder.clone().unwrap_or_else(|| std::env::temp_dir().join("Furl\\dragging"));
        let paths = self.names.iter().map(|name| base.join(name.replace('/', "\\")));
        let paths: Vec<PathBuf> = paths.filter(there).collect();
        if paths.is_empty() { failure(E_ABORT) } else { file_list(&paths) }
    }
    fn extra(&self, wanted: &FORMATETC) -> Option<Result<STGMEDIUM>> {
        let extras = self.extras.borrow();
        let e = extras.iter().find(|e| {
            e.format.cfFormat == wanted.cfFormat
                && e.format.tymed & wanted.tymed != 0
                && matches!(e.medium.tymed, HGLOBAL_KIND | STREAM_KIND)
        })?;
        unsafe {
            if e.medium.tymed == HGLOBAL_KIND {
                let from = HANDLE(e.medium.u.hGlobal.0);
                let copy = OleDuplicateData(from, CLIPBOARD_FORMAT(wanted.cfFormat), GLOBAL_ALLOC_FLAGS(0));
                return Some(if copy.0.is_null() { failure(E_OUTOFMEMORY) } else { Ok(in_memory(HGLOBAL(copy.0))) });
            }
            let stream = e.medium.u.pstm.clone();
            let u = STGMEDIUM_0 { pstm: stream };
            Some(Ok(STGMEDIUM { tymed: STREAM_KIND, u, pUnkForRelease: ManuallyDrop::new(None) }))
        }
    }
}
impl IDataObject_Impl for DragData_Impl {
    fn GetData(&self, format: *const FORMATETC) -> Result<STGMEDIUM> {
        guarded(|| {
            if format.is_null() {
                return failure(E_INVALIDARG);
            }
            let format = unsafe { &*format };
            if format.tymed & HGLOBAL_KIND != 0 {
                if format.cfFormat == FILES.cfFormat {
                    return self.0.files();
                }
                if format.cfFormat == preferred_effect() {
                    return memory_with(&DROPEFFECT_COPY.0.to_le_bytes());
                }
            }
            self.0.extra(format).unwrap_or_else(|| failure(DV_E_FORMATETC))
        })
    }
    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> Result<()> {
        failure(DV_E_FORMATETC)
    }
    fn QueryGetData(&self, format: *const FORMATETC) -> HRESULT {
        guarded(|| {
            if format.is_null() {
                return Ok(E_INVALIDARG);
            }
            let format = unsafe { &*format };
            let own = format.cfFormat == FILES.cfFormat || format.cfFormat == preferred_effect();
            let same = |e: &Extra| e.format.cfFormat == format.cfFormat && e.format.tymed & format.tymed != 0;
            let known = own && format.tymed & HGLOBAL_KIND != 0 || self.0.extras.borrow().iter().any(same);
            Ok(if known { S_OK } else { DV_E_FORMATETC })
        })
        .unwrap_or_else(|e| e.code())
    }
    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, out: *mut FORMATETC) -> HRESULT {
        guarded(|| {
            if out.is_null() {
                return Ok(E_INVALIDARG);
            }
            unsafe { (*out).ptd = std::ptr::null_mut() };
            Ok(E_NOTIMPL)
        })
        .unwrap_or_else(|e| e.code())
    }
    fn SetData(&self, format: *const FORMATETC, medium: *const STGMEDIUM, release: BOOL) -> Result<()> {
        guarded(|| {
            if format.is_null() || medium.is_null() {
                return failure(E_INVALIDARG);
            }
            if !release.as_bool() {
                return failure(E_NOTIMPL); // the shell always hands its media over
            }
            let extra = unsafe { Extra { format: *format, medium: medium.read() } };
            let mut extras = self.0.extras.borrow_mut();
            let before = extras.iter().position(|e| e.format.cfFormat == extra.format.cfFormat);
            let old = before.map(|i| extras.swap_remove(i));
            extras.push(extra);
            drop(extras);
            drop(old);
            Ok(())
        })
    }
    fn EnumFormatEtc(&self, direction: u32) -> Result<IEnumFORMATETC> {
        guarded(|| {
            if direction != DATADIR_GET.0 as u32 {
                return failure(E_NOTIMPL);
            }
            unsafe { SHCreateStdEnumFmtEtc(&[FILES, FORMATETC { cfFormat: preferred_effect(), ..FILES }]) }
        })
    }
    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<IAdviseSink>) -> Result<u32> {
        failure(OLE_E_ADVISENOTSUPPORTED)
    }
    fn DUnadvise(&self, _: u32) -> Result<()> {
        failure(OLE_E_ADVISENOTSUPPORTED)
    }
    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        failure(OLE_E_ADVISENOTSUPPORTED)
    }
}
impl IDataObjectAsyncCapability_Impl for DragData_Impl {
    fn SetAsyncMode(&self, on: BOOL) -> Result<()> {
        guarded(|| {
            self.0.in_background.set(on.as_bool());
            Ok(())
        })
    }
    fn GetAsyncMode(&self) -> Result<BOOL> {
        guarded(|| Ok(self.0.in_background.get().into()))
    }
    fn StartOperation(&self, _: Ref<IBindCtx>) -> Result<()> {
        guarded(|| {
            self.0.busy.set(true);
            Ok(())
        })
    }
    fn InOperation(&self) -> Result<BOOL> {
        guarded(|| Ok(self.0.busy.get().into()))
    }
    fn EndOperation(&self, _: HRESULT, _: Ref<IBindCtx>, _: u32) -> Result<()> {
        guarded(|| {
            self.0.busy.set(false);
            // The target has its copies now. (Without this call nobody says when they are done; such leftovers are cleared by a
            // later run.)
            let folder = self.0.folder.borrow().clone();
            if let Some(folder) = folder {
                let clear = move || _ = std::fs::remove_dir_all(folder);
                _ = std::thread::Builder::new().name("furl clears up".into()).spawn(clear);
            }
            Ok(())
        })
    }
}

#[implement(IDropSource, Agile = false)]
struct DropSource(Here<Rc<Cell<bool>>>);
impl IDropSource_Impl for DropSource_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        guarded(|| {
            if escape.as_bool() || keys.contains(MK_RBUTTON) {
                return Ok(DRAGDROP_S_CANCEL);
            }
            if keys.contains(MK_LBUTTON) {
                return Ok(S_OK);
            }
            self.0.set(true);
            Ok(DRAGDROP_S_DROP)
        })
        .unwrap_or_else(|e| e.code())
    }
    fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// Hangs a picture on the pointer. `hot_spot`: where it is held.
fn attach_picture(data: &IDataObject, picture: &Image, hot_spot: POINT) -> Result<()> {
    let Some(pixel_count) = (picture.width as usize).checked_mul(picture.height as usize) else {
        return failure(E_INVALIDARG);
    };
    if picture.width == 0 || picture.height == 0 || picture.pixels.len() < pixel_count {
        return failure(E_INVALIDARG);
    }
    let (width, height) = (picture.width as i32, picture.height as i32);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let helper: IDragSourceHelper = CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER)?;
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        if bits.is_null() {
            _ = DeleteObject(bitmap.into());
            return failure(E_OUTOFMEMORY);
        }
        bits.cast::<u32>().copy_from_nonoverlapping(picture.pixels.as_ptr(), pixel_count);
        let image = SHDRAGIMAGE {
            sizeDragImage: SIZE { cx: width, cy: height },
            ptOffset: hot_spot,
            hbmpDragImage: bitmap,
            crColorKey: COLORREF(u32::MAX), // none
        };
        // On success the helper owns the bitmap.
        helper.InitializeFromBitmap(&image, data).inspect_err(|_| _ = DeleteObject(bitmap.into()))
    }
}
/// Runs the drag. Returns when the button is up again.
pub fn run_drag(drag: DragOut, picture: Option<&Image>, hot_spot: POINT) {
    let (data, released) = drag_data(drag);
    if let Some(picture) = picture {
        _ = attach_picture(&data, picture, hot_spot);
    }
    let source: IDropSource = DropSource(Here::new(released)).into();
    let mut effect = DROPEFFECT_NONE;
    _ = unsafe { DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect) };
}

//! Direct3D 11 and Direct2D devices, and the two things we draw to: a window (through DirectComposition, so that Mica can
//! show behind transparent pixels) and an offscreen bitmap. Windows' recovery environment has no DirectComposition. There every picture is copied into the window.
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, ReleaseDC, SetDIBitsToDevice,
};
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::System::Threading::WaitForSingleObjectEx;
use windows::core::{Interface, Result, w};

const PIXELS: D2D1_PIXEL_FORMAT =
    D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };
fn bitmap_properties(options: D2D1_BITMAP_OPTIONS) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: PIXELS,
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: options,
        ..Default::default()
    }
}

/// What goes when the graphics driver does.
pub struct Device {
    d3d: ID3D11Device,
    pub dc: ID2D1DeviceContext,
    /// A second context for recording command lists while the first one is busy drawing.
    pub recorder: ID2D1DeviceContext,
    /// Shared by everything that draws.
    pub brush: ID2D1SolidColorBrush,
}
/// What stays.
struct Lasting {
    factory: ID2D1Factory1,
    strokes: [ID2D1StrokeStyle; 4],
}

pub struct Gfx {
    software: bool,
    generation: Cell<u32>,
    lasting: Lasting,
    device: RefCell<Option<Rc<Device>>>,
    /// Another thread makes the first one, while there is enough else to do.
    ahead: Cell<Option<JoinHandle<Handed>>>,
}
/// Made by one thread and used by another from then on, never by both.
pub struct Handed(Result<ID3D11Device>);
unsafe impl Send for Handed {}
impl Gfx {
    /// `software`: the graphics card is not to be used.
    pub fn new(software: bool) -> Result<Self> {
        Self::beginning(software, software)
    }
    /// For a window that somebody waits for. The driver of a graphics card takes longer to load than all else at the start together, so the processor draws the first pictures (WARP), the same to the
    /// eye. `fetch_card()` is to follow as soon as there is something to see: animations would take too much of a processor that has other work.
    pub fn quick(software: bool) -> Result<Self> {
        Self::beginning(software, true)
    }
    fn beginning(software: bool, on_processor: bool) -> Result<Self> {
        let factory: ID2D1Factory1 = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }?;
        let cap = |round| if round { D2D1_CAP_STYLE_ROUND } else { D2D1_CAP_STYLE_FLAT };
        let stroke = |start, end| {
            let properties = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: cap(start),
                endCap: cap(end),
                dashCap: D2D1_CAP_STYLE_FLAT,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 10.0,
                dashStyle: D2D1_DASH_STYLE_SOLID,
                dashOffset: 0.0,
            };
            let plain: &ID2D1Factory = &factory;
            unsafe { plain.CreateStrokeStyle(&properties, None) }
        };
        let strokes = [stroke(false, false)?, stroke(true, false)?, stroke(false, true)?, stroke(true, true)?];
        let lasting = Lasting { factory, strokes };
        let ahead = std::thread::Builder::new().spawn(move || Handed(create_d3d(on_processor))).ok();
        Ok(Self { software, generation: Cell::new(0), lasting, device: RefCell::new(None), ahead: Cell::new(ahead) })
    }

    /// Creates whatever is missing. Cheap when the device is alive; called at the start of every frame.
    pub fn ensure(&self) -> Result<Rc<Device>> {
        if let Some(device) = &*self.device.borrow() {
            return Ok(device.clone());
        }
        // No usable graphics driver (or a remote session without one): WARP draws the same pixels on the CPU.
        let ahead = self.ahead.take().and_then(|thread| thread.join().ok()).and_then(|made| made.0.ok());
        let d3d = ahead
            .map_or_else(|| create_d3d(self.software), Ok)
            .or_else(|e| if self.software { Err(e) } else { create_d3d(true) })?;
        self.draw_with(d3d)
    }
    fn draw_with(&self, d3d: ID3D11Device) -> Result<Rc<Device>> {
        let device = unsafe {
            let device = self.lasting.factory.CreateDevice(&d3d.cast::<IDXGIDevice>()?)?;
            let dc = device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let recorder = device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let brush = dc.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
            // ClearType needs an opaque background, which a window with Mica behind it does not have.
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            Rc::new(Device { d3d, dc, recorder, brush })
        };
        self.generation.set(self.generation.get() + 1);
        *self.device.borrow_mut() = Some(device.clone());
        Ok(device)
    }
    /// Has another thread load the driver of the graphics card. What it says is for `use_card()`, in the thread of the window.
    pub fn fetch_card(&self, say: impl FnOnce(Handed) + Send + 'static) {
        if !self.software {
            _ = std::thread::Builder::new().spawn(move || say(Handed(create_d3d(false))));
        }
    }
    /// The next picture is the first one from the card. Without a usable one everything stays as it is.
    pub fn use_card(&self, made: Handed) {
        if let Ok(d3d) = made.0 {
            _ = self.draw_with(d3d);
        }
    }
    /// Forgets the device after it was lost. The next `ensure()` builds a new one with a new generation.
    pub fn drop_device(&self) {
        if let Some(device) = self.device.take() {
            unsafe { device.dc.SetTarget(None) };
        }
    }
    /// Another one for every new device.
    pub fn generation(&self) -> u32 {
        self.generation.get()
    }
    pub fn factory(&self) -> &ID2D1Factory1 {
        &self.lasting.factory
    }
    pub fn stroke(&self, round_start: bool, round_end: bool) -> &ID2D1StrokeStyle {
        &self.lasting.strokes[usize::from(round_start) | usize::from(round_end) << 1]
    }
}
fn create_d3d(software: bool) -> Result<ID3D11Device> {
    const LEVELS: [D3D_FEATURE_LEVEL; 4] =
        [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
    let kind = if software { D3D_DRIVER_TYPE_WARP } else { D3D_DRIVER_TYPE_HARDWARE };
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_SINGLETHREADED;
    let (mut device, none) = (None, HMODULE::default());
    unsafe {
        D3D11CreateDevice(None, kind, none, flags, Some(&LEVELS), D3D11_SDK_VERSION, Some(&mut device), None, None)?;
    }
    Ok(device.unwrap())
}

// ---- windows

/// Whether Windows puts windows together from their pictures here. The library is only loaded on demand, and without it the first call would end the program.
pub fn composes() -> bool {
    static ANSWER: OnceLock<bool> = OnceLock::new();
    *ANSWER.get_or_init(|| {
        // for the self-test, as no PC of ours is without it
        let is_wanted = !cfg!(feature = "dev") || std::env::var_os("FURL_WITHOUT_COMPOSITION").is_none();
        is_wanted && unsafe { LoadLibraryExW(w!("dcomp.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.is_ok()
    })
}
/// What Windows shows in the window. It does not depend on what draws: another device only gives it something else to show.
struct Shown {
    composition: IDCompositionDevice,
    visual: IDCompositionVisual,
    // the window shows it as long as this lives
    _target: IDCompositionTarget,
}
impl Shown {
    fn new(window: HWND) -> Result<Self> {
        unsafe {
            let composition: IDCompositionDevice = DCompositionCreateDevice(None)?;
            let (target, visual) = (composition.CreateTargetForHwnd(window, true)?, composition.CreateVisual()?);
            target.SetRoot(&visual)?;
            Ok(Self { composition, visual, _target: target })
        }
    }
    fn show(&self, swap: &IDXGISwapChain2) -> Result<()> {
        unsafe {
            self.visual.SetContent(swap)?;
            self.composition.Commit()
        }
    }
}
/// How a picture gets into the window where nobody puts windows together: it is drawn in memory, read back, and copied there with GDI.
///
/// Not with a swap chain, as one would expect: in the recovery environment of Windows 11, `dxgi.dll` damages its own stack after some minutes of that, and Windows ends the program (docs/RESEARCH.md).
struct Copied {
    target: ID2D1Bitmap1,
    readable: ID2D1Bitmap1,
    window: HWND,
    size: (u32, u32),
    generation: u32,
    /// Nothing else keeps an animation from drawing as often as the processor can.
    next: Cell<Option<Instant>>,
}
impl Copied {
    fn new(device: &Device, window: HWND, size: (u32, u32), generation: u32) -> Result<Self> {
        let all = D2D_SIZE_U { width: size.0, height: size.1 };
        let make = |how| unsafe { device.dc.CreateBitmap(all, None, 0, &bitmap_properties(how)) };
        let target = make(D2D1_BITMAP_OPTIONS_TARGET)?;
        let readable = make(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW)?;
        Ok(Self { target, readable, window, size, generation, next: Cell::new(None) })
    }
    fn wait(&self) {
        if let Some(left) = self.next.get().and_then(|x| x.checked_duration_since(Instant::now())) {
            std::thread::sleep(left);
        }
    }
    fn show(&self) -> Result<()> {
        self.next.set(Some(Instant::now() + Duration::from_millis(16)));
        unsafe {
            self.readable.CopyFromBitmap(None, &self.target, None)?;
            let mapped = self.readable.Map(D2D1_MAP_OPTIONS_READ)?;
            let about = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: (mapped.pitch / 4) as i32,
                    biHeight: -(self.size.1 as i32), // the top row comes first
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let to = GetDC(Some(self.window));
            let (wide, high) = self.size;
            SetDIBitsToDevice(to, 0, 0, wide, high, 0, 0, 0, high, mapped.bits.cast(), &about, DIB_RGB_COLORS);
            ReleaseDC(Some(self.window), to);
            self.readable.Unmap()
        }
    }
}
struct Surface {
    swap: IDXGISwapChain2,
    /// Signalled when the compositor has taken the last frame.
    taken: HANDLE,
    size: (u32, u32),
    generation: u32,
    target: Option<ID2D1Bitmap1>,
    /// Nothing of it has been shown yet.
    is_new: bool,
}
impl Drop for Surface {
    fn drop(&mut self) {
        _ = unsafe { CloseHandle(self.taken) };
    }
}
#[derive(Default)]
pub struct WindowSurface {
    shown: Option<Shown>,
    surface: Option<Surface>,
    /// Instead of both others, where nobody puts windows together.
    copied: Option<Copied>,
}
impl WindowSurface {
    /// Makes the surface match the window size and device, and returns what to draw to.
    pub fn prepare(&mut self, gfx: &Gfx, window: HWND, width: u32, height: u32) -> Result<ID2D1Bitmap1> {
        let size = (width.max(1), height.max(1));
        let device = gfx.ensure()?;
        if !composes() {
            let generation = gfx.generation.get();
            self.copied.take_if(|x| x.size != size || x.generation != generation);
            let copied = match &mut self.copied {
                Some(copied) => copied,
                none => none.insert(Copied::new(&device, window, size, generation)?),
            };
            return Ok(copied.target.clone());
        }
        if self.shown.is_none() {
            self.shown = Some(Shown::new(window)?);
        }
        // Of another device: its last picture can be seen until there is a new one.
        self.surface.take_if(|s| s.generation != gfx.generation.get());
        let s = match &mut self.surface {
            Some(s) => s,
            none => none.insert(Surface::new(&device, size, gfx.generation.get())?),
        };
        if let Some(target) = s.target.as_ref().filter(|_| s.size == size) {
            return Ok(target.clone());
        }
        unsafe {
            if s.size != size {
                device.dc.SetTarget(None);
                s.target = None;
                s.swap.ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_UNKNOWN, SWAP_CHAIN_FLAGS)?;
                s.size = size;
            }
            let buffer: IDXGISurface = s.swap.GetBuffer(0)?;
            let properties = bitmap_properties(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW);
            let target = device.dc.CreateBitmapFromDxgiSurface(&buffer, Some(&properties))?;
            Ok(s.target.insert(target).clone())
        }
    }
    /// Blocks until the last frame was taken by the compositor, so input is sampled as late as possible.
    pub fn wait(&self) {
        if let Some(s) = &self.surface {
            unsafe { WaitForSingleObjectEx(s.taken, 100, false) };
        }
        if let Some(copied) = &self.copied {
            copied.wait();
        }
    }
    /// `interval`: in monitor refreshes; 0 shows it at once.
    pub fn present(&mut self, gfx: &Gfx, interval: u32) -> Result<()> {
        unsafe { gfx.ensure()?.dc.SetTarget(None) };
        if let Some(copied) = &self.copied {
            return copied.show();
        }
        let (Some(shown), Some(s)) = (&self.shown, &mut self.surface) else { return Ok(()) };
        unsafe { s.swap.Present(interval, DXGI_PRESENT(0)) }.ok()?;
        if core::mem::take(&mut s.is_new) { shown.show(&s.swap) } else { Ok(()) }
    }
    /// The device is gone.
    pub fn forget(&mut self) {
        (self.surface, self.copied) = (None, None);
    }
    /// The window is.
    pub fn close(&mut self) {
        *self = Self::default();
    }
}
const SWAP_CHAIN_FLAGS: DXGI_SWAP_CHAIN_FLAG = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;
impl Surface {
    fn new(device: &Device, size: (u32, u32), generation: u32) -> Result<Self> {
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.0,
            Height: size.1,
            Format: PIXELS.format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: SWAP_CHAIN_FLAGS.0 as u32,
            ..Default::default()
        };
        unsafe {
            let dxgi: IDXGIDevice = device.d3d.cast()?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let swap: IDXGISwapChain2 = factory.CreateSwapChainForComposition(&device.d3d, &desc, None)?.cast()?;
            swap.SetMaximumFrameLatency(1)?;
            let taken = swap.GetFrameLatencyWaitableObject();
            Ok(Self { swap, taken, size, generation, target: None, is_new: true })
        }
    }
}

// ---- offscreen

/// Pixels as premultiplied BGRA, top row first.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}
/// Draws with `paint` into an offscreen bitmap.
pub fn draw_offscreen(gfx: &Gfx, width: u32, height: u32, dpi: f32, paint: impl FnOnce()) -> Result<ID2D1Bitmap1> {
    let device = gfx.ensure()?;
    let dc = &device.dc;
    unsafe {
        let size = D2D_SIZE_U { width, height };
        let target = dc.CreateBitmap(size, None, 0, &bitmap_properties(D2D1_BITMAP_OPTIONS_TARGET))?;
        dc.SetTarget(&target);
        dc.BeginDraw();
        dc.SetDpi(dpi, dpi);
        paint();
        let drawn = dc.EndDraw(None, None);
        dc.SetTarget(None);
        drawn.map(|()| target)
    }
}
/// The same, and reads the pixels back.
pub fn render_offscreen(gfx: &Gfx, width: u32, height: u32, dpi: f32, paint: impl FnOnce()) -> Result<Image> {
    let drawn = draw_offscreen(gfx, width, height, dpi, paint)?;
    unsafe {
        let readable = bitmap_properties(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW);
        let copy = gfx.ensure()?.dc.CreateBitmap(D2D_SIZE_U { width, height }, None, 0, &readable)?;
        copy.CopyFromBitmap(None, &drawn, None)?;
        let mapped = copy.Map(D2D1_MAP_OPTIONS_READ)?;
        let row = |y| core::slice::from_raw_parts(mapped.bits.add((y * mapped.pitch) as usize).cast(), width as usize);
        let pixels = (0..height).flat_map(row).copied().collect();
        copy.Unmap()?;
        Ok(Image { width, height, pixels })
    }
}

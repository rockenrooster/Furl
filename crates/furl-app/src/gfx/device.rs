//! Direct3D 11 and Direct2D devices, and the two things we draw to: a window (through DirectComposition, so that Mica can
//! show behind transparent pixels) and an offscreen bitmap.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::WaitForSingleObjectEx;
use windows::core::{Interface, Result};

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
}
impl Gfx {
    pub fn new(software: bool) -> Result<Self> {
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
        Ok(Self { software, generation: Cell::new(0), lasting, device: RefCell::new(None) })
    }

    /// Creates whatever is missing. Cheap when the device is alive; called at the start of every frame.
    pub fn ensure(&self) -> Result<Rc<Device>> {
        if let Some(device) = &*self.device.borrow() {
            return Ok(device.clone());
        }
        // No usable graphics driver (or a remote session without one): WARP draws the same pixels on the CPU.
        let d3d = create_d3d(self.software).or_else(|e| if self.software { Err(e) } else { create_d3d(true) })?;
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

struct Surface {
    swap: IDXGISwapChain2,
    /// Signalled when the compositor has taken the last frame.
    taken: HANDLE,
    // the window shows it as long as these live
    _composition: (IDCompositionDevice, IDCompositionTarget, IDCompositionVisual),
    size: (u32, u32),
    generation: u32,
    target: Option<ID2D1Bitmap1>,
}
impl Drop for Surface {
    fn drop(&mut self) {
        _ = unsafe { CloseHandle(self.taken) };
    }
}
#[derive(Default)]
pub struct WindowSurface(Option<Surface>);
impl WindowSurface {
    /// Makes the surface match the window size and device, and returns what to draw to.
    pub fn prepare(&mut self, gfx: &Gfx, window: HWND, width: u32, height: u32) -> Result<ID2D1Bitmap1> {
        let size = (width.max(1), height.max(1));
        let device = gfx.ensure()?;
        if self.0.as_ref().is_some_and(|s| s.generation != gfx.generation.get()) {
            self.0 = None;
        }
        let s = match &mut self.0 {
            Some(s) => s,
            none => none.insert(Surface::new(&device, window, size, gfx.generation.get())?),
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
        if let Some(s) = &self.0 {
            unsafe { WaitForSingleObjectEx(s.taken, 100, false) };
        }
    }
    /// `interval`: in monitor refreshes; 0 shows it at once.
    pub fn present(&self, gfx: &Gfx, interval: u32) -> Result<()> {
        unsafe { gfx.ensure()?.dc.SetTarget(None) };
        self.0.as_ref().map_or(Ok(()), |s| unsafe { s.swap.Present(interval, DXGI_PRESENT(0)) }.ok())
    }
    pub fn reset(&mut self) {
        self.0 = None;
    }
}
const SWAP_CHAIN_FLAGS: DXGI_SWAP_CHAIN_FLAG = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;
impl Surface {
    fn new(device: &Device, window: HWND, size: (u32, u32), generation: u32) -> Result<Self> {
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
            let composition: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let target = composition.CreateTargetForHwnd(window, true)?;
            let visual = composition.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            composition.Commit()?;
            let taken = swap.GetFrameLatencyWaitableObject();
            Ok(Self { swap, taken, _composition: (composition, target, visual), size, generation, target: None })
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
    if width == 0 || height == 0 {
        return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_INVALIDARG));
    }
    let device = gfx.ensure()?;
    let dc = &device.dc;
    struct DrawGuard<'a>(&'a ID2D1DeviceContext, bool);
    impl Drop for DrawGuard<'_> {
        fn drop(&mut self) {
            unsafe {
                if self.1 {
                    _ = self.0.EndDraw(None, None);
                }
                self.0.SetTarget(None);
            }
        }
    }
    unsafe {
        let size = D2D_SIZE_U { width, height };
        let target = dc.CreateBitmap(size, None, 0, &bitmap_properties(D2D1_BITMAP_OPTIONS_TARGET))?;
        dc.SetTarget(&target);
        dc.BeginDraw();
        let mut guard = DrawGuard(dc, true);
        dc.SetDpi(dpi, dpi);
        paint();
        guard.1 = false;
        let drawn = dc.EndDraw(None, None);
        drop(guard);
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
        if mapped.bits.is_null() {
            _ = copy.Unmap();
            return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_OUTOFMEMORY));
        }
        let pitch = mapped.pitch as usize;
        let row = |y: u32| core::slice::from_raw_parts(mapped.bits.add((y as usize) * pitch).cast(), width as usize);
        let pixels = (0..height).flat_map(row).copied().collect();
        copy.Unmap()?;
        Ok(Image { width, height, pixels })
    }
}

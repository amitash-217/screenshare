//! Screen capture of the primary monitor (Windows Graphics Capture) into the encoder.
//!
//! Frames arrive only when the screen changes, so, as on macOS, the last one is encoded again after `IDLE_REPEAT`
//! and at once when a keyframe was requested.
//! shortcut: colour conversion and scaling run on the CPU; move them to the GPU with the hardware encoder.
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::{Interface, BOOL};
use windows::Graphics::Capture::{Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, POINT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WINDOW_DISPLAY_AFFINITY};

use crate::convert::{bgra_to_nv12, fit, Bgra};
use crate::{Config, Encoder, Frame};

const IDLE_REPEAT: Duration = Duration::from_millis(250);

pub struct Settings { pub fps: u32, pub bitrate_bps: u32, pub max_width: u32, pub max_height: u32 }

impl Default for Settings {
    fn default() -> Self { Self { fps: 30, bitrate_bps: 4_000_000, max_width: 1920, max_height: 1080 } }
}

pub struct Capture { stop: Arc<AtomicBool>, thread: Option<std::thread::JoinHandle<()>> }

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() { let _ = t.join(); }
    }
}

impl Capture {
    /// `sink` receives the encoded frames until the returned value is dropped.
    pub fn start(s: Settings, sink: Sender<Frame>, force_idr: Arc<AtomicBool>) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = channel::<Result<(), String>>();
        let stopped = stop.clone();
        // Everything (Direct3D, the capture session, the encoder) lives on this one thread.
        let thread = std::thread::spawn(move || {
            let mut running = match Running::new(s) {
                Ok(r) => r,
                Err(e) => { let _ = ready_tx.send(Err(e)); return; }
            };
            let _ = ready_tx.send(Ok(()));
            if let Err(e) = running.run(&sink, &force_idr, &stopped) { eprintln!("screen capture stopped: {e}"); }
        });
        match ready_rx.recv().map_err(|_| "capture thread died".to_string())? {
            Ok(()) => Ok(Self { stop, thread: Some(thread) }),
            Err(e) => { let _ = thread.join(); Err(e) }
        }
    }
}

struct Running {
    fps: u32,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    /// Current size of the monitor, and the fixed size being encoded.
    size: SizeInt32,
    out: (u32, u32),
    encoder: Encoder,
    staging: Option<(ID3D11Texture2D, u32, u32)>,
}

fn text(what: &str) -> impl Fn(windows::core::Error) -> String + '_ { move |e| format!("{what}: {e}") }

impl Running {
    fn new(s: Settings) -> Result<Self, String> {
        // Creating the encoder first also initialises COM on this thread. Its size needs the monitor's, so: items below.
        unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) { return Err("this Windows version cannot capture the screen".into()); }
        let (mut device, mut context) = (None, None);
        unsafe {
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context)).map_err(text("graphics device"))?;
        }
        let (device, context) = (device.ok_or("no graphics device")?, context.ok_or("no graphics context")?);
        let dxgi: IDXGIDevice = device.cast().map_err(text("graphics device"))?;
        let winrt: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }.and_then(|d| d.cast()).map_err(text("graphics device"))?;
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(text("screen capture"))?;
        let monitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(monitor) }.map_err(text("screen capture"))?;
        let size = item.Size().map_err(text("screen size"))?;
        let out = fit(size.Width as u32, size.Height as u32, s.max_width, s.max_height);
        let encoder = Encoder::new(Config { width: out.0, height: out.1, fps: s.fps, bitrate_bps: s.bitrate_bps, idr_interval_s: 2 }).map_err(text("video encoder"))?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size).map_err(text("screen capture"))?;
        let session = pool.CreateCaptureSession(&item).map_err(text("screen capture"))?;
        let _ = session.SetIsBorderRequired(false); // Windows 11 only, and it may refuse; the yellow border then stays
        session.StartCapture().map_err(text("start screen capture"))?;
        Ok(Self { fps: s.fps, device, context, winrt, pool, session, size, out, encoder, staging: None })
    }

    fn run(&mut self, sink: &Sender<Frame>, force_idr: &AtomicBool, stop: &AtomicBool) -> Result<(), String> {
        // Our own window stays out of the picture, so the app's preview does not show itself over and over.
        exclude_own_windows(WDA_EXCLUDEFROMCAPTURE);
        let t0 = Instant::now();
        let step = Duration::from_secs(1) / self.fps;
        let (mut nv12, mut last, mut pts) = (Vec::new(), t0, -1i64);
        while !stop.load(Relaxed) {
            let began = Instant::now();
            let mut fresh = false;
            // Take the newest of the waiting frames.
            let mut newest = None;
            while let Ok(frame) = self.pool.TryGetNextFrame() { newest = Some(frame); }
            if let Some(frame) = newest { self.read(&frame, &mut nv12).map_err(text("read screen"))?; fresh = true; }
            let idle = last.elapsed();
            let wanted = force_idr.load(Relaxed);
            if !nv12.is_empty() && (fresh || idle >= IDLE_REPEAT || (wanted && idle >= Duration::from_millis(40))) {
                pts = (t0.elapsed().as_millis() as i64).max(pts + 1);
                last = Instant::now();
                for f in self.encoder.encode(&nv12, pts, force_idr.swap(false, Relaxed)).map_err(text("encode"))? {
                    if sink.send(f).is_err() { return Ok(()); }
                }
            }
            std::thread::sleep(step.saturating_sub(began.elapsed()));
        }
        Ok(())
    }

    /// Copy the captured texture to memory the CPU can read and convert it.
    fn read(&mut self, frame: &Direct3D11CaptureFrame, nv12: &mut Vec<u8>) -> windows::core::Result<()> {
        let surface: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        let texture: ID3D11Texture2D = unsafe { surface.GetInterface()? };
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        if !matches!(&self.staging, Some((_, w, h)) if (*w, *h) == (desc.Width, desc.Height)) {
            let copy = D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0, ..desc };
            let mut t = None;
            unsafe { self.device.CreateTexture2D(&copy, None, Some(&mut t))? };
            self.staging = t.map(|t| (t, desc.Width, desc.Height));
        }
        let Some((staging, width, height)) = &self.staging else { return Ok(()) };
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context.CopyResource(staging, &texture);
            self.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let data = std::slice::from_raw_parts(map.pData as *const u8, map.RowPitch as usize * *height as usize);
            bgra_to_nv12(&Bgra { data, width: *width as usize, height: *height as usize, stride: map.RowPitch as usize }, self.out.0 as usize, self.out.1 as usize, nv12);
            self.context.Unmap(staging, 0);
        }
        // A new resolution: the pool follows it from the next frame; the encoded size stays.
        let size = frame.ContentSize()?;
        if size != self.size {
            self.size = size;
            self.pool.Recreate(&self.winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
        }
        Ok(())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        exclude_own_windows(WDA_NONE);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

fn exclude_own_windows(affinity: WINDOW_DISPLAY_AFFINITY) {
    unsafe extern "system" fn each(window: HWND, affinity: LPARAM) -> BOOL {
        let mut process = 0;
        unsafe {
            GetWindowThreadProcessId(window, Some(&mut process));
            if process == GetCurrentProcessId() { let _ = SetWindowDisplayAffinity(window, WINDOW_DISPLAY_AFFINITY(affinity.0 as u32)); }
        }
        true.into()
    }
    unsafe { let _ = EnumWindows(Some(each), LPARAM(affinity.0 as isize)); }
}

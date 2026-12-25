//! H.264 decoding with the Microsoft decoder MFT: Annex B access units in (as the SFU forwards them), RGBA out.
//! shortcut: software decoding and a CPU colour conversion; add DXVA if a real PC cannot keep up.
use std::mem::ManuallyDrop;

use windows::core::Result;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};

/// An access unit delimiter. The decoder only knows a picture is complete when something follows it; the Mac encoder
/// does not send delimiters, so one is appended to every access unit.
const DELIMITER: [u8; 6] = [0, 0, 0, 1, 0x09, 0xf0];

/// One decoded picture, tightly packed RGBA.
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    pub pts_ms: i64,
}

/// Layout of the decoder's NV12 buffers: the coded picture is padded to multiples of 16, the visible part is smaller.
#[derive(Clone, Copy)]
struct Layout { width: usize, height: usize, stride: usize, coded_height: usize }

pub struct Decoder {
    mft: IMFTransform,
    layout: Option<Layout>,
}

unsafe fn layout_of(t: &IMFMediaType) -> Result<Layout> {
    let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
    let (coded_w, coded_h) = ((size >> 32) as usize, size as u32 as usize);
    let stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(coded_w, |s| s as usize);
    let mut area = MFVideoArea::default();
    let bytes = std::slice::from_raw_parts_mut((&mut area as *mut MFVideoArea).cast::<u8>(), std::mem::size_of::<MFVideoArea>());
    let (width, height) = match t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None) {
        Ok(()) => (area.Area.cx as usize, area.Area.cy as usize),
        Err(_) => (coded_w, coded_h),
    };
    Ok(Layout { width: width.min(coded_w), height: height.min(coded_h), stride, coded_height: coded_h })
}

/// BT.709 limited range NV12 to RGBA.
fn to_rgba(nv12: &[u8], l: Layout) -> Vec<u8> {
    let mut out = vec![255u8; l.width * l.height * 4];
    let uv = &nv12[l.stride * l.coded_height..];
    for (y, row) in out.chunks_exact_mut(l.width * 4).enumerate() {
        let luma = &nv12[y * l.stride..];
        let chroma = &uv[(y / 2) * l.stride..];
        for (x, px) in row.chunks_exact_mut(4).enumerate() {
            let c = (luma[x] as i32 - 16) * 298;
            let (d, e) = (chroma[x & !1] as i32 - 128, chroma[x | 1] as i32 - 128);
            px[0] = ((c + 459 * e + 128) >> 8).clamp(0, 255) as u8;
            px[1] = ((c - 55 * d - 136 * e + 128) >> 8).clamp(0, 255) as u8;
            px[2] = ((c + 541 * d + 128) >> 8).clamp(0, 255) as u8;
        }
    }
    out
}

impl Decoder {
    pub fn new() -> Result<Self> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED); // "already initialised" is fine
            MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
            let mft: IMFTransform = CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)?;
            // Without this the decoder holds pictures back to reorder them; our streams have no B frames.
            mft.GetAttributes()?.SetUINT32(&MF_LOW_LATENCY, 1)?;
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            mft.SetInputType(0, &input, 0)?;
            let mut d = Self { mft, layout: None };
            d.choose_output()?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            Ok(d)
        }
    }

    /// Pick the NV12 output type; again after every change of picture size.
    fn choose_output(&mut self) -> Result<()> {
        unsafe {
            for i in 0.. {
                let t = self.mft.GetOutputAvailableType(0, i)?; // errors when the list ends without NV12
                if t.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    self.mft.SetOutputType(0, &t, 0)?;
                    self.layout = layout_of(&t).ok(); // no size until the first SPS has been read
                    break;
                }
            }
        }
        Ok(())
    }

    /// Decode one access unit and return the pictures that are ready.
    pub fn decode(&mut self, data: &[u8], pts_ms: i64) -> Result<Vec<Picture>> {
        let data = &[&crate::sps::without_reordering(data)[..], &DELIMITER].concat()[..];
        unsafe {
            let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut p = std::ptr::null_mut();
            buffer.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(data.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(pts_ms * 10_000)?; // 100 ns units
            self.mft.ProcessInput(0, &sample, 0)?;
        }
        self.drain()
    }

    fn drain(&mut self) -> Result<Vec<Picture>> {
        let mut pictures = vec![];
        loop {
            unsafe {
                let info = self.mft.GetOutputStreamInfo(0)?;
                let sample = MFCreateSample()?;
                sample.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(1))?)?;
                let mut out = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(Some(sample)), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
                let mut status = 0;
                let result = self.mft.ProcessOutput(0, &mut out, &mut status);
                let sample = ManuallyDrop::take(&mut out[0].pSample);
                drop(ManuallyDrop::take(&mut out[0].pEvents));
                if let Err(e) = result {
                    if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT { return Ok(pictures); }
                    if e.code() == MF_E_TRANSFORM_STREAM_CHANGE { self.choose_output()?; continue; }
                    return Err(e);
                }
                let (Some(sample), Some(layout)) = (sample, self.layout) else { return Ok(pictures) };
                let buffer = sample.ConvertToContiguousBuffer()?;
                let (mut p, mut len) = (std::ptr::null_mut(), 0);
                buffer.Lock(&mut p, None, Some(&mut len))?;
                let nv12 = std::slice::from_raw_parts(p, len as usize);
                if nv12.len() >= layout.stride * layout.coded_height * 3 / 2 {
                    pictures.push(Picture { width: layout.width, height: layout.height, rgba: to_rgba(nv12, layout), pts_ms: sample.GetSampleTime()? / 10_000 });
                }
                buffer.Unlock()?;
            }
        }
    }
}

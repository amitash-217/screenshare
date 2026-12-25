//! H.264 with Media Foundation (decoding is in `decoder`). Encoding: NV12 in, Annex B access units out, SPS and PPS in front of every IDR.
//! This first version drives the synchronous Microsoft software encoder.
//! shortcut: no hardware encoder (asynchronous MFT) yet; add it once this one passes on a real Windows PC.
#![cfg(windows)]

mod decoder;
pub use decoder::{Decoder, Picture};

use std::mem::ManuallyDrop;

use windows::core::{Interface, Result, GUID};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::VARIANT;

pub struct Config {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_bps: u32,
    pub idr_interval_s: u32,
}

pub struct Frame {
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub pts_ms: i64,
}

pub struct Encoder {
    mft: IMFTransform,
    api: ICodecAPI,
    cfg: Config,
    /// SPS and PPS in Annex B form, for IDRs the encoder emits without them.
    header: Vec<u8>,
}

fn pair(hi: u32, lo: u32) -> u64 { (hi as u64) << 32 | lo as u64 }

unsafe fn video_type(subtype: &GUID, c: &Config) -> Result<IMFMediaType> {
    let t = MFCreateMediaType()?;
    t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
    t.SetUINT64(&MF_MT_FRAME_SIZE, pair(c.width, c.height))?;
    t.SetUINT64(&MF_MT_FRAME_RATE, pair(c.fps, 1))?;
    t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
    Ok(t)
}

/// Does this Annex B buffer contain a NAL unit of `kind`?
fn has_nal(d: &[u8], kind: u8) -> bool {
    d.windows(4).any(|w| w[0] == 0 && w[1] == 0 && w[2] == 1 && w[3] & 0x1f == kind)
}

impl Encoder {
    pub fn new(cfg: Config) -> Result<Self> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED); // "already initialised" is fine
            MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
            let mft: IMFTransform = CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER)?;
            let api: ICodecAPI = mft.cast()?;
            // Settings must be in place before the media types.
            api.SetValue(&CODECAPI_AVLowLatencyMode, &VARIANT::from(true))?;
            api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32))?;
            api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &VARIANT::from(cfg.bitrate_bps))?;
            api.SetValue(&CODECAPI_AVEncMPVGOPSize, &VARIANT::from(cfg.fps * cfg.idr_interval_s))?;
            api.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &VARIANT::from(0u32))?;

            let out = video_type(&MFVideoFormat_H264, &cfg)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, cfg.bitrate_bps)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_ConstrainedBase.0 as u32)?;
            mft.SetOutputType(0, &out, 0)?;
            mft.SetInputType(0, &video_type(&MFVideoFormat_NV12, &cfg)?, 0)?;

            let current = mft.GetOutputCurrentType(0)?;
            let mut header = vec![0u8; current.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).unwrap_or(0) as usize];
            if !header.is_empty() { current.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut header, None)?; }

            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            Ok(Self { mft, api, cfg, header })
        }
    }

    /// Encode one NV12 frame (`width * height * 3 / 2` bytes, no padding) and return whatever is ready.
    pub fn encode(&mut self, nv12: &[u8], pts_ms: i64, force_idr: bool) -> Result<Vec<Frame>> {
        assert_eq!(nv12.len(), (self.cfg.width * self.cfg.height * 3 / 2) as usize);
        unsafe {
            if force_idr { self.api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32))?; }
            let buffer = MFCreateMemoryBuffer(nv12.len() as u32)?;
            let mut p = std::ptr::null_mut();
            buffer.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(nv12.as_ptr(), p, nv12.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(nv12.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(pts_ms * 10_000)?; // 100 ns units
            sample.SetSampleDuration(10_000_000 / self.cfg.fps as i64)?;
            self.mft.ProcessInput(0, &sample, 0)?;
        }
        self.drain()
    }

    /// Flush the frames still inside the encoder.
    pub fn finish(&mut self) -> Result<Vec<Frame>> {
        unsafe { self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?; }
        self.drain()
    }

    fn drain(&mut self) -> Result<Vec<Frame>> {
        let mut frames = vec![];
        loop {
            unsafe {
                // The software encoder wants the caller to supply the output buffer.
                let info = self.mft.GetOutputStreamInfo(0)?;
                let sample = MFCreateSample()?;
                sample.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(self.cfg.width * self.cfg.height * 2))?)?;
                let mut out = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(Some(sample)), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
                let mut status = 0;
                let result = self.mft.ProcessOutput(0, &mut out, &mut status);
                let sample = ManuallyDrop::take(&mut out[0].pSample);
                drop(ManuallyDrop::take(&mut out[0].pEvents));
                if let Err(e) = result {
                    if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT { return Ok(frames); }
                    return Err(e);
                }
                let Some(sample) = sample else { return Ok(frames) };
                let buffer = sample.ConvertToContiguousBuffer()?;
                let (mut p, mut len) = (std::ptr::null_mut(), 0);
                buffer.Lock(&mut p, None, Some(&mut len))?;
                let mut data = std::slice::from_raw_parts(p, len as usize).to_vec();
                buffer.Unlock()?;
                let keyframe = has_nal(&data, 5);
                if keyframe && !has_nal(&data, 7) { data.splice(0..0, self.header.iter().copied()); }
                frames.push(Frame { data, keyframe, pts_ms: sample.GetSampleTime()? / 10_000 });
            }
        }
    }
}

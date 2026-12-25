//! VideoToolbox H.264 encoder for macOS. Takes NV12 pixel buffers, emits Annex B access units.
//! Settings follow the plan: Constrained Baseline level 4.2, no B-frames (no reordering), real-time,
//! hardware encoder required, IDR every 2 s and on request, SPS+PPS in front of every IDR.
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::mpsc::Sender;

use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_media::{
    kCMSampleAttachmentKey_NotSync, kCMTimeInvalid, kCMVideoCodecType_H264, CMSampleBuffer, CMTime,
    CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
};
use objc2_core_video::{
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, CVPixelBuffer, CVPixelBufferCreate,
    CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};
use objc2_video_toolbox::{
    kVTCompressionPropertyKey_AllowFrameReordering, kVTCompressionPropertyKey_AverageBitRate,
    kVTCompressionPropertyKey_ExpectedFrameRate,
    kVTCompressionPropertyKey_MaxKeyFrameInterval, kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
    kVTCompressionPropertyKey_ProfileLevel, kVTCompressionPropertyKey_RealTime,
    kVTEncodeFrameOptionKey_ForceKeyFrame, kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel,
    kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder,
    kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder, VTCompressionSession,
    VTEncodeInfoFlags, VTSessionSetProperty,
};

use super::EncodedFrame;

pub struct Config {
    pub width: i32,
    pub height: i32,
    pub fps: u32,
    pub bitrate_bps: u32,
    /// IDR interval in seconds (plan: 2).
    pub idr_interval_s: u32,
}

pub struct Encoder {
    session: CFRetained<VTCompressionSession>,
    sink: *mut Sender<EncodedFrame>,
    cfg: Config,
}

unsafe impl Send for Encoder {}

fn set(session: &VTCompressionSession, key: &CFString, value: &CFType) -> Result<(), String> {
    let st = unsafe { VTSessionSetProperty(session.as_ref(), key, Some(value)) };
    if st != 0 { Err(format!("VTSessionSetProperty {key:?}: OSStatus {st}")) } else { Ok(()) }
}

unsafe extern "C-unwind" fn on_frame(
    refcon: *mut c_void,
    _src: *mut c_void,
    status: i32,
    _flags: VTEncodeInfoFlags,
    sample: *mut CMSampleBuffer,
) {
    if status != 0 || sample.is_null() { return; }
    let tx = unsafe { &*(refcon as *const Sender<EncodedFrame>) };
    let sample = unsafe { &*sample };

    // Keyframe unless the first attachment dict says NotSync.
    let mut keyframe = true;
    if let Some(arr) = unsafe { sample.sample_attachments_array(false) } {
        if arr.count() > 0 {
            let dict = unsafe { &*(arr.value_at_index(0) as *const CFDictionary) };
            let key = unsafe { kCMSampleAttachmentKey_NotSync } as *const CFString as *const c_void;
            let v = unsafe { dict.value(key) };
            if !v.is_null() {
                let b = unsafe { &*(v as *const CFBoolean) };
                if b.as_bool() { keyframe = false; }
            }
        }
    }

    let mut out: Vec<u8> = Vec::new();
    let Some(fd) = (unsafe { sample.format_description() }) else { return };
    let mut nal_len_size: i32 = 4;
    if keyframe {
        let mut count = 0usize;
        let mut i = 0usize;
        loop {
            let (mut p, mut size) = (ptr::null::<u8>(), 0usize);
            let st = unsafe {
                CMVideoFormatDescriptionGetH264ParameterSetAtIndex(&fd, i, &mut p, &mut size, &mut count, &mut nal_len_size)
            };
            if st != 0 { return; }
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(unsafe { std::slice::from_raw_parts(p, size) });
            i += 1;
            if i >= count { break; }
        }
    } else {
        let (mut p, mut size, mut count) = (ptr::null::<u8>(), 0usize, 0usize);
        unsafe { CMVideoFormatDescriptionGetH264ParameterSetAtIndex(&fd, 0, &mut p, &mut size, &mut count, &mut nal_len_size) };
    }

    let Some(block) = (unsafe { sample.data_buffer() }) else { return };
    let (mut len_at, mut total) = (0usize, 0usize);
    let mut data: *mut std::ffi::c_char = ptr::null_mut();
    let st = unsafe { block.data_pointer(0, &mut len_at, &mut total, &mut data) };
    if st != 0 || data.is_null() { return; }
    let buf = unsafe { std::slice::from_raw_parts(data as *const u8, total) };
    let n = nal_len_size as usize;
    let mut i = 0;
    while i + n <= buf.len() {
        let mut l = 0usize;
        for b in &buf[i..i + n] { l = (l << 8) | *b as usize; }
        i += n;
        if i + l > buf.len() { return; }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&buf[i..i + l]);
        i += l;
    }
    let pts = unsafe { sample.presentation_time_stamp() };
    let pts_ms = if pts.timescale > 0 { pts.value * 1000 / pts.timescale as i64 } else { 0 };
    let _ = tx.send(EncodedFrame { data: out, keyframe, pts_ms });
}

impl Encoder {
    pub fn new(cfg: Config, sink: Sender<EncodedFrame>) -> Result<Self, String> {
        let sink = Box::into_raw(Box::new(sink));
        let spec = CFDictionary::<CFString, CFType>::from_slices(
            &[unsafe { kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder }, unsafe { kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder }],
            &[CFBoolean::new(true).as_ref(), CFBoolean::new(true).as_ref()],
        );
        let mut session: *mut VTCompressionSession = ptr::null_mut();
        let st = unsafe {
            VTCompressionSession::create(
                None, cfg.width, cfg.height, kCMVideoCodecType_H264,
                Some(spec.as_opaque()), None, None, Some(on_frame), sink as *mut c_void,
                NonNull::new(&mut session).unwrap(),
            )
        };
        if st != 0 || session.is_null() {
            drop(unsafe { Box::from_raw(sink) });
            return Err(format!("VTCompressionSessionCreate: OSStatus {st}"));
        }
        let session = unsafe { CFRetained::from_raw(NonNull::new(session).unwrap()) };
        let num = |v: i32| CFNumber::new_i32(v);
        set(&session, unsafe { kVTCompressionPropertyKey_RealTime }, CFBoolean::new(true).as_ref())?;
        set(&session, unsafe { kVTCompressionPropertyKey_ProfileLevel }, unsafe { kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel }.as_ref())?;
        set(&session, unsafe { kVTCompressionPropertyKey_AllowFrameReordering }, CFBoolean::new(false).as_ref())?;
        set(&session, unsafe { kVTCompressionPropertyKey_AverageBitRate }, num(cfg.bitrate_bps as i32).as_ref())?;
        set(&session, unsafe { kVTCompressionPropertyKey_ExpectedFrameRate }, num(cfg.fps as i32).as_ref())?;
        set(&session, unsafe { kVTCompressionPropertyKey_MaxKeyFrameInterval }, num((cfg.idr_interval_s * cfg.fps) as i32).as_ref())?;
        set(&session, unsafe { kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration }, num(cfg.idr_interval_s as i32).as_ref())?;
        let st = unsafe { session.prepare_to_encode_frames() };
        if st != 0 { return Err(format!("prepare_to_encode_frames: OSStatus {st}")); }
        Ok(Self { session, sink, cfg })
    }

    /// Encode one NV12 frame. `force_idr` makes this frame an IDR (answers a PLI).
    pub fn encode(&self, pixels: &CVPixelBuffer, pts_ms: i64, force_idr: bool) -> Result<(), String> {
        let pts = unsafe { CMTime::new(pts_ms, 1000) };
        let props = force_idr.then(|| {
            CFDictionary::<CFString, CFType>::from_slices(
                &[unsafe { kVTEncodeFrameOptionKey_ForceKeyFrame }],
                &[CFBoolean::new(true).as_ref()],
            )
        });
        let st = unsafe {
            self.session.encode_frame(
                pixels, pts, kCMTimeInvalid,
                props.as_ref().map(|p| p.as_opaque()), ptr::null_mut(), ptr::null_mut(),
            )
        };
        if st != 0 { Err(format!("encode_frame: OSStatus {st}")) } else { Ok(()) }
    }

    pub fn config(&self) -> &Config { &self.cfg }

    /// Wait until every submitted frame has been delivered to the sink.
    pub fn flush(&self) {
        unsafe { self.session.complete_frames(kCMTimeInvalid) };
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            self.session.complete_frames(kCMTimeInvalid);
            self.session.invalidate();
            drop(Box::from_raw(self.sink));
        }
    }
}

/// A moving test pattern in NV12, for tests and the CLI until screen capture exists (step 4).
pub fn test_frame(width: usize, height: usize, n: u32) -> CFRetained<CVPixelBuffer> {
    let mut pb: *mut CVPixelBuffer = ptr::null_mut();
    let st = unsafe {
        CVPixelBufferCreate(None, width, height, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, None, NonNull::new(&mut pb).unwrap())
    };
    assert_eq!(st, 0, "CVPixelBufferCreate");
    let pb = unsafe { CFRetained::from_raw(NonNull::new(pb).unwrap()) };
    unsafe {
        CVPixelBufferLockBaseAddress(&pb, CVPixelBufferLockFlags(0));
        let (yp, ys) = (CVPixelBufferGetBaseAddressOfPlane(&pb, 0) as *mut u8, CVPixelBufferGetBytesPerRowOfPlane(&pb, 0));
        let (cp, cs) = (CVPixelBufferGetBaseAddressOfPlane(&pb, 1) as *mut u8, CVPixelBufferGetBytesPerRowOfPlane(&pb, 1));
        let bx = (n as usize * 8) % width.saturating_sub(64).max(1);
        for y in 0..height {
            let row = std::slice::from_raw_parts_mut(yp.add(y * ys), width);
            for (x, px) in row.iter_mut().enumerate() {
                let in_box = x >= bx && x < bx + 64 && y >= height / 2 - 32 && y < height / 2 + 32;
                *px = if in_box { 235 } else { (16 + ((x + y + n as usize * 2) % 200)) as u8 };
            }
        }
        for y in 0..height / 2 {
            let row = std::slice::from_raw_parts_mut(cp.add(y * cs), width);
            for (i, px) in row.iter_mut().enumerate() { *px = if i % 2 == 0 { 100 + (n % 40) as u8 } else { 150 }; }
        }
        CVPixelBufferUnlockBaseAddress(&pb, CVPixelBufferLockFlags(0));
    }
    pb
}

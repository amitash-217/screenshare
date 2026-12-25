//! VideoToolbox H.264 decoder for macOS. Takes Annex B access units (as the SFU forwards them), gives BGRA frames.
//! The decompression session is created from the SPS and PPS of a keyframe and rebuilt when they change, which
//! happens when another member takes over the share with a different screen size.
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::mpsc::Sender;

use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_media::{
    kCMTimeInvalid, CMBlockBuffer, CMSampleBuffer, CMSampleTimingInfo, CMTime, CMVideoFormatDescription,
    CMVideoFormatDescriptionCreateFromH264ParameterSets, CMVideoFormatDescriptionGetDimensions,
};
use objc2_core_video::{
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA, CVImageBuffer, CVPixelBufferGetBaseAddress,
    CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};
use objc2_video_toolbox::{
    kVTDecompressionPropertyKey_RealTime, VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionOutputCallbackRecord,
    VTDecompressionSession, VTSessionSetProperty,
};

use super::split_nals;

/// One decoded picture, tightly packed BGRA.
pub struct DecodedFrame {
    pub width: usize,
    pub height: usize,
    pub bgra: Vec<u8>,
    pub pts_ms: i64,
}

struct Live {
    session: CFRetained<VTDecompressionSession>,
    format: CFRetained<CMVideoFormatDescription>,
    sps: Vec<u8>,
    pps: Vec<u8>,
}

pub struct Decoder {
    live: Option<Live>,
    sink: *mut Sender<DecodedFrame>,
}

unsafe impl Send for Decoder {}

unsafe extern "C-unwind" fn on_picture(
    refcon: *mut c_void, _frame_ref: *mut c_void, status: i32, _flags: VTDecodeInfoFlags,
    image: *mut CVImageBuffer, pts: CMTime, _dur: CMTime,
) {
    if status != 0 || image.is_null() { return; }
    let sink = unsafe { &*(refcon as *const Sender<DecodedFrame>) };
    let pb = unsafe { &*image };
    unsafe { CVPixelBufferLockBaseAddress(pb, CVPixelBufferLockFlags::ReadOnly) };
    let (w, h, stride) = (CVPixelBufferGetWidth(pb), CVPixelBufferGetHeight(pb), CVPixelBufferGetBytesPerRow(pb));
    let base = CVPixelBufferGetBaseAddress(pb) as *const u8;
    let mut bgra = Vec::with_capacity(w * h * 4);
    if !base.is_null() {
        for y in 0..h { bgra.extend_from_slice(unsafe { std::slice::from_raw_parts(base.add(y * stride), w * 4) }); }
    }
    unsafe { CVPixelBufferUnlockBaseAddress(pb, CVPixelBufferLockFlags::ReadOnly) };
    if !bgra.is_empty() {
        let _ = sink.send(DecodedFrame { width: w, height: h, bgra, pts_ms: if pts.timescale > 0 { pts.value * 1000 / pts.timescale as i64 } else { 0 } });
    }
}

impl Decoder {
    pub fn new(sink: Sender<DecodedFrame>) -> Self { Self { live: None, sink: Box::into_raw(Box::new(sink)) } }

    /// Size of the stream being decoded, once a keyframe has been seen.
    pub fn size(&self) -> Option<(i32, i32)> {
        self.live.as_ref().map(|l| { let d = unsafe { CMVideoFormatDescriptionGetDimensions(&l.format) }; (d.width, d.height) })
    }

    fn open(&mut self, sps: &[u8], pps: &[u8]) -> Result<(), String> {
        self.live = None; // finishes and releases the old session before the new one exists
        let ptrs = [NonNull::new(sps.as_ptr() as *mut u8).unwrap(), NonNull::new(pps.as_ptr() as *mut u8).unwrap()];
        let sizes = [sps.len(), pps.len()];
        let mut fd: *const CMVideoFormatDescription = ptr::null();
        let st = unsafe {
            CMVideoFormatDescriptionCreateFromH264ParameterSets(None, 2, NonNull::new(ptrs.as_ptr() as *mut _).unwrap(), NonNull::new(sizes.as_ptr() as *mut _).unwrap(), 4, NonNull::new(&mut fd).unwrap())
        };
        if st != 0 || fd.is_null() { return Err(format!("format description: OSStatus {st}")); }
        let format = unsafe { CFRetained::from_raw(NonNull::new(fd as *mut CMVideoFormatDescription).unwrap()) };
        let attrs = CFDictionary::<CFString, CFType>::from_slices(
            &[unsafe { kCVPixelBufferPixelFormatTypeKey }],
            &[CFNumber::new_i32(kCVPixelFormatType_32BGRA as i32).as_ref()],
        );
        let rec = VTDecompressionOutputCallbackRecord { decompressionOutputCallback: Some(on_picture), decompressionOutputRefCon: self.sink as *mut c_void };
        let mut session: *mut VTDecompressionSession = ptr::null_mut();
        let st = unsafe { VTDecompressionSession::create(None, &format, None, Some(attrs.as_opaque()), &rec, NonNull::new(&mut session).unwrap()) };
        if st != 0 || session.is_null() { return Err(format!("VTDecompressionSessionCreate: OSStatus {st}")); }
        let session = unsafe { CFRetained::from_raw(NonNull::new(session).unwrap()) };
        let st = unsafe { VTSessionSetProperty(session.as_ref(), kVTDecompressionPropertyKey_RealTime, Some(objc2_core_foundation::CFBoolean::new(true).as_ref())) };
        if st != 0 { return Err(format!("RealTime: OSStatus {st}")); }
        self.live = Some(Live { session, format, sps: sps.to_vec(), pps: pps.to_vec() });
        Ok(())
    }

    /// Decode one access unit. Before the first keyframe (no SPS and PPS yet) this returns an error and decodes nothing.
    /// The picture arrives on the sink before this returns (synchronous decode).
    pub fn decode(&mut self, au: &[u8], pts_ms: i64) -> Result<(), String> {
        let (mut sps, mut pps, mut avcc) = (None, None, Vec::with_capacity(au.len()));
        for nal in split_nals(au) {
            match nal.first().map(|h| h & 0x1f) {
                Some(7) => sps = Some(nal),
                Some(8) => pps = Some(nal),
                Some(1) | Some(5) => { avcc.extend_from_slice(&(nal.len() as u32).to_be_bytes()); avcc.extend_from_slice(nal); }
                _ => {}
            }
        }
        if let (Some(s), Some(p)) = (sps, pps) {
            if self.live.as_ref().map_or(true, |l| l.sps != s || l.pps != p) { self.open(s, p)?; }
        }
        let Some(live) = &self.live else { return Err("no keyframe yet".into()) };
        if avcc.is_empty() { return Ok(()); }

        let mut block: *mut CMBlockBuffer = ptr::null_mut();
        let st = unsafe { CMBlockBuffer::create_with_memory_block(None, ptr::null_mut(), avcc.len(), None, ptr::null(), 0, avcc.len(), 1 /* assure memory now */, NonNull::new(&mut block).unwrap()) };
        if st != 0 || block.is_null() { return Err(format!("block buffer: OSStatus {st}")); }
        let block = unsafe { CFRetained::from_raw(NonNull::new(block).unwrap()) };
        let st = unsafe { CMBlockBuffer::replace_data_bytes(NonNull::new(avcc.as_ptr() as *mut c_void).unwrap(), &block, 0, avcc.len()) };
        if st != 0 { return Err(format!("block copy: OSStatus {st}")); }

        let timing = CMSampleTimingInfo { duration: unsafe { kCMTimeInvalid }, presentationTimeStamp: unsafe { CMTime::new(pts_ms, 1000) }, decodeTimeStamp: unsafe { kCMTimeInvalid } };
        let size = avcc.len();
        let mut sample: *mut CMSampleBuffer = ptr::null_mut();
        let st = unsafe { CMSampleBuffer::create_ready(None, Some(&block), Some(&live.format), 1, 1, &timing, 1, &size, NonNull::new(&mut sample).unwrap()) };
        if st != 0 || sample.is_null() { return Err(format!("sample buffer: OSStatus {st}")); }
        let sample = unsafe { CFRetained::from_raw(NonNull::new(sample).unwrap()) };
        let st = unsafe { live.session.decode_frame(&sample, VTDecodeFrameFlags(0), ptr::null_mut(), ptr::null_mut()) };
        if st != 0 { return Err(format!("decode_frame: OSStatus {st}")); }
        Ok(())
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.live = None; // the session may still call back until it is released
        drop(unsafe { Box::from_raw(self.sink) });
    }
}

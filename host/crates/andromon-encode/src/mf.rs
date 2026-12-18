//! Media Foundation hardware H.264. COM objects stay on one private MTA worker thread.
#![allow(unsafe_code)]
use crate::pixels::{BgraConverter, write_nv12};
use crate::{EncodeError, packetizer::Packetizer};
use andromon_proto::video::VideoFrame;
use openh264::formats::{YUVBuffer, YUVSource};
use std::{
    mem::ManuallyDrop,
    ptr,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, FreeLibrary, HMODULE},
        Media::MediaFoundation as mf,
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
            LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Variant::VARIANT,
        },
    },
    core::{Error as WinError, GUID, Interface, Result as WinResult, w},
};

type Reply = Result<Option<VideoFrame>, EncodeError>;
struct Input {
    yuv: YUVBuffer,
    pts: u64,
    keyframe: bool,
}
pub(crate) struct HardwareEncoder {
    sender: Option<mpsc::SyncSender<Input>>,
    replies: mpsc::Receiver<(Reply, YUVBuffer)>,
    thread: Option<thread::JoinHandle<()>>,
    converter: BgraConverter,
    yuv: Option<YUVBuffer>,
    name: String,
    keyframe: bool,
}
impl HardwareEncoder {
    pub fn new(width: usize, height: usize, bitrate: u32, fps: u32) -> Result<Self, EncodeError> {
        if width == 0
            || height == 0
            || width > 8192
            || height > 8192
            || !width.is_multiple_of(2)
            || !height.is_multiple_of(2)
            || !(1..=120).contains(&fps)
        {
            return Err(EncodeError::InvalidInput);
        }
        let (sender, requests) = mpsc::sync_channel::<Input>(1);
        let (answers, replies) = mpsc::sync_channel(1);
        let (ready, start) = mpsc::sync_channel(1);
        let thread = thread::spawn(move || {
            let runtime = match MediaRuntime::new() {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = ready.send(Err(error.to_string()));
                    return;
                }
            };
            let mut core = match Core::new(width, height, bitrate, fps) {
                Ok(core) => core,
                Err(error) => {
                    let _ = ready.send(Err(error.to_string()));
                    return;
                }
            };
            let _ = ready.send(Ok(core.name.clone()));
            for input in requests {
                let frame = core
                    .encode(&input)
                    .map_err(|error| EncodeError::Codec(error.to_string()));
                if answers.send((frame, input.yuv)).is_err() {
                    break;
                }
            }
            drop(core);
            drop(runtime);
        });
        let name = start
            .recv_timeout(Duration::from_secs(10))
            .map_err(|error| EncodeError::Codec(error.to_string()))?
            .map_err(EncodeError::Codec)?;
        Ok(Self {
            sender: Some(sender),
            replies,
            thread: Some(thread),
            converter: BgraConverter::new(width, height),
            yuv: Some(YUVBuffer::new(width, height)),
            name,
            keyframe: true,
        })
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn request_keyframe(&mut self) {
        self.keyframe = true;
    }
    #[cfg(test)]
    pub fn stop_worker(&mut self) {
        self.sender.take();
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
    pub fn encode_bgra(&mut self, data: &[u8], stride: usize, pts: u64) -> Reply {
        let yuv = self
            .yuv
            .as_mut()
            .ok_or_else(|| EncodeError::Codec("hardware worker stopped".into()))?;
        self.converter.convert(data, stride, yuv)?;
        self.sender
            .as_ref()
            .ok_or_else(|| EncodeError::Codec("hardware worker stopped".into()))?
            .send(Input {
                yuv: self.yuv.take().ok_or(EncodeError::InvalidInput)?,
                pts,
                keyframe: std::mem::take(&mut self.keyframe),
            })
            .map_err(|error| EncodeError::Codec(error.to_string()))?;
        let (reply, yuv) = self
            .replies
            .recv_timeout(Duration::from_secs(3))
            .map_err(|error| EncodeError::Codec(error.to_string()))?;
        self.yuv = Some(yuv);
        reply
    }
}
impl Drop for HardwareEncoder {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct MediaRuntime {
    library: HMODULE,
}
impl MediaRuntime {
    fn new() -> WinResult<Self> {
        unsafe {
            let library = LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
            if let Err(error) = CoInitializeEx(None, COINIT_MULTITHREADED).ok() {
                let _ = FreeLibrary(library);
                return Err(error);
            }
            if let Err(error) = mf::MFStartup(mf::MF_VERSION, mf::MFSTARTUP_FULL) {
                CoUninitialize();
                let _ = FreeLibrary(library);
                return Err(error);
            }
            Ok(Self { library })
        }
    }
}
impl Drop for MediaRuntime {
    fn drop(&mut self) {
        unsafe {
            let _ = mf::MFShutdown();
            CoUninitialize();
            let _ = FreeLibrary(self.library);
        }
    }
}
fn fail(message: &str) -> WinError {
    WinError::new(E_FAIL, message)
}

struct Core {
    width: usize,
    height: usize,
    transform: mf::IMFTransform,
    events: mf::IMFMediaEventGenerator,
    _activation: Activation,
    codec: Option<mf::ICodecAPI>,
    name: String,
    fps: u32,
    input_id: u32,
    output_id: u32,
    credits: u32,
    output_ready: u32,
    packetizer: Packetizer,
}
struct Activation(mf::IMFActivate);
impl Drop for Activation {
    fn drop(&mut self) {
        // SAFETY: this activation and its transform are confined to the MTA thread.
        unsafe {
            let _ = self.0.ShutdownObject();
        }
    }
}
impl Core {
    fn new(width: usize, height: usize, bitrate: u32, fps: u32) -> WinResult<Self> {
        unsafe {
            let input = mf::MFT_REGISTER_TYPE_INFO {
                guidMajorType: mf::MFMediaType_Video,
                guidSubtype: mf::MFVideoFormat_NV12,
            };
            let output = mf::MFT_REGISTER_TYPE_INFO {
                guidMajorType: mf::MFMediaType_Video,
                guidSubtype: mf::MFVideoFormat_H264,
            };
            let mut array = ptr::null_mut();
            let mut count = 0;
            mf::MFTEnumEx(
                mf::MFT_CATEGORY_VIDEO_ENCODER,
                mf::MFT_ENUM_FLAG_HARDWARE | mf::MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&raw const input),
                Some(&raw const output),
                &raw mut array,
                &raw mut count,
            )?;
            let candidates = if count == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(array, count as usize)
                    .iter()
                    .filter_map(Clone::clone)
                    .collect::<Vec<_>>()
            };
            if !array.is_null() {
                for item in std::slice::from_raw_parts_mut(array, count as usize) {
                    *item = None;
                }
                CoTaskMemFree(Some(array.cast()));
            }
            let mut last = "no hardware H.264 MFT is registered".to_owned();
            for activation in candidates {
                match Self::activate(activation, width, height, bitrate, fps) {
                    Ok(core) => return Ok(core),
                    Err(error) => last = error.to_string(),
                }
            }
            Err(fail(&last))
        }
    }
    fn activate(
        activation: mf::IMFActivate,
        width: usize,
        height: usize,
        bitrate: u32,
        fps: u32,
    ) -> WinResult<Self> {
        unsafe {
            let mut text = [0u16; 512];
            activation.GetString(&mf::MFT_FRIENDLY_NAME_Attribute, &mut text, None)?;
            let name = String::from_utf16_lossy(
                &text[..text.iter().position(|&x| x == 0).unwrap_or(text.len())],
            );
            let activation = Activation(activation);
            let transform: mf::IMFTransform = activation.0.ActivateObject()?;
            let attrs = transform.GetAttributes()?;
            if attrs.GetUINT32(&mf::MF_TRANSFORM_ASYNC).unwrap_or(0) == 0 {
                return Err(fail("hardware MFT is not asynchronous"));
            }
            attrs.SetUINT32(&mf::MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            attrs.SetUINT32(&mf::MF_LOW_LATENCY, 1)?;
            let codec = transform.cast::<mf::ICodecAPI>().ok();
            if let Some(api) = &codec {
                for (key, value) in [
                    (&mf::CODECAPI_AVLowLatencyMode, VARIANT::from(true)),
                    (
                        &mf::CODECAPI_AVEncMPVDefaultBPictureCount,
                        VARIANT::from(0u32),
                    ),
                    (&mf::CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(bitrate)),
                    (
                        &mf::CODECAPI_AVEncCommonRateControlMode,
                        VARIANT::from(0u32),
                    ),
                ] {
                    if let Err(error) = api.SetValue(key, &raw const value) {
                        andromon_log::event!("andromon: optional codec property {key:?}: {error}");
                    }
                }
            }
            let (mut input_id, mut output_id) = ([0], [0]);
            if let Err(error) = transform.GetStreamIDs(&mut input_id, &mut output_id)
                && error.code() != windows::Win32::Foundation::E_NOTIMPL
            {
                return Err(error);
            }
            let out = media_type(width, height, fps, mf::MFVideoFormat_H264)?;
            out.SetUINT32(&mf::MF_MT_AVG_BITRATE, bitrate)?;
            out.SetUINT32(&mf::MF_MT_MPEG2_PROFILE, 66)?;
            transform.SetOutputType(output_id[0], &out, 0)?;
            let input = media_type(width, height, fps, mf::MFVideoFormat_NV12)?;
            input.SetUINT32(
                &mf::MF_MT_DEFAULT_STRIDE,
                u32::try_from(width).map_err(|_| fail("width"))?,
            )?;
            transform.SetInputType(input_id[0], &input, 0)?;
            let events = transform.cast()?;
            transform.ProcessMessage(mf::MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(mf::MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            let mut core = Self {
                width,
                height,
                transform,
                events,
                _activation: activation,
                codec,
                name,
                fps,
                input_id: input_id[0],
                output_id: output_id[0],
                credits: 0,
                output_ready: 0,
                packetizer: Packetizer::default(),
            };
            core.refresh_header()?;
            Ok(core)
        }
    }
    fn refresh_header(&mut self) -> WinResult<()> {
        unsafe {
            let kind = self.transform.GetOutputCurrentType(self.output_id)?;
            if let Ok(size) = kind.GetBlobSize(&mf::MF_MT_MPEG_SEQUENCE_HEADER) {
                if size > 65536 {
                    return Err(fail("codec header exceeds limit"));
                }
                let mut data = vec![0; size as usize];
                kind.GetBlob(&mf::MF_MT_MPEG_SEQUENCE_HEADER, &mut data, None)?;
                if !data.is_empty() {
                    self.packetizer
                        .header(&data)
                        .map_err(|error| fail(&error.to_string()))?;
                }
            }
            Ok(())
        }
    }
    fn poll_events(&mut self) -> WinResult<()> {
        unsafe {
            loop {
                match self.events.GetEvent(mf::MF_EVENT_FLAG_NO_WAIT) {
                    Ok(event) => {
                        event.GetStatus()?.ok()?;
                        let kind = event.GetType()?;
                        if kind == mf::METransformNeedInput.0.cast_unsigned() {
                            self.credits = self.credits.saturating_add(1);
                        } else if kind == mf::METransformHaveOutput.0.cast_unsigned() {
                            self.output_ready = self.output_ready.saturating_add(1);
                        } else if kind == mf::MEError.0.cast_unsigned() {
                            return Err(fail("hardware encoder reported MEError"));
                        }
                    }
                    Err(error) if error.code() == mf::MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                    Err(error) => return Err(error),
                }
            }
        }
    }
    fn encode(&mut self, input: &Input) -> WinResult<Option<VideoFrame>> {
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.credits == 0 {
            self.poll_events()?;
            if self.credits == 0 {
                if Instant::now() >= deadline {
                    return Err(fail("hardware encoder did not request input"));
                }
                thread::sleep(Duration::from_millis(1));
            }
        }
        if input.keyframe {
            let api = self
                .codec
                .as_ref()
                .ok_or_else(|| fail("hardware encoder cannot request IDR"))?;
            unsafe {
                let force = VARIANT::from(1u32);
                api.SetValue(&mf::CODECAPI_AVEncVideoForceKeyFrame, &raw const force)?;
            }
        }
        let sample = sample_from_yuv(&input.yuv)?;
        unsafe {
            sample
                .SetSampleTime(i64::try_from(input.pts / 100).map_err(|_| fail("PTS overflow"))?)?;
            sample.SetSampleDuration(10_000_000 / i64::from(self.fps))?;
            self.transform.ProcessInput(self.input_id, &sample, 0)?;
        }
        self.credits -= 1;
        loop {
            self.poll_events()?;
            if self.output_ready > 0 {
                self.output_ready -= 1;
                if let Some(frame) = self.output()? {
                    return Ok(Some(frame));
                }
            }
            if Instant::now() >= deadline {
                return Err(fail("hardware encoder output timed out"));
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
    fn output(&mut self) -> WinResult<Option<VideoFrame>> {
        unsafe {
            let info = self.transform.GetOutputStreamInfo(self.output_id)?;
            let sample = if info.dwFlags & mf::MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0.cast_unsigned()
                != 0
            {
                None
            } else {
                let size = info.cbSize.max(
                    u32::try_from(self.width * self.height * 2).map_err(|_| fail("output size"))?,
                );
                let sample = mf::MFCreateSample()?;
                let buffer =
                    mf::MFCreateAlignedMemoryBuffer(size, info.cbAlignment.saturating_sub(1))?;
                sample.AddBuffer(&buffer)?;
                Some(sample)
            };
            let mut out = Output(mf::MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: self.output_id,
                pSample: ManuallyDrop::new(sample),
                ..Default::default()
            });
            let mut status = 0;
            match self
                .transform
                .ProcessOutput(0, std::slice::from_mut(&mut out.0), &raw mut status)
            {
                Ok(()) => {}
                Err(error) if error.code() == mf::MF_E_TRANSFORM_STREAM_CHANGE => {
                    let kind = self.transform.GetOutputAvailableType(self.output_id, 0)?;
                    self.transform.SetOutputType(self.output_id, &kind, 0)?;
                    self.refresh_header()?;
                    self.output_ready += 1;
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
            let sample = out
                .0
                .pSample
                .as_ref()
                .ok_or_else(|| fail("hardware returned no sample"))?;
            let pts = sample.GetSampleTime()?;
            if pts < 0 {
                return Err(fail("negative video timestamp"));
            }
            let data = buffer_bytes(&sample.ConvertToContiguousBuffer()?)?;
            self.packetizer
                .frame(&data, u64::try_from(pts).map_err(|_| fail("PTS"))? * 100)
                .map_err(|error| fail(&error.to_string()))
        }
    }
}
impl Drop for Core {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(mf::MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = self
                .transform
                .ProcessMessage(mf::MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
    }
}
struct Output(mf::MFT_OUTPUT_DATA_BUFFER);
impl Drop for Output {
    fn drop(&mut self) {
        unsafe {
            ManuallyDrop::drop(&mut self.0.pSample);
            ManuallyDrop::drop(&mut self.0.pEvents);
        }
    }
}
fn media_type(width: usize, height: usize, fps: u32, subtype: GUID) -> WinResult<mf::IMFMediaType> {
    unsafe {
        let kind = mf::MFCreateMediaType()?;
        kind.SetGUID(&mf::MF_MT_MAJOR_TYPE, &mf::MFMediaType_Video)?;
        kind.SetGUID(&mf::MF_MT_SUBTYPE, &raw const subtype)?;
        kind.SetUINT64(
            &mf::MF_MT_FRAME_SIZE,
            (u64::try_from(width).map_err(|_| fail("width"))? << 32)
                | u64::try_from(height).map_err(|_| fail("height"))?,
        )?;
        kind.SetUINT64(&mf::MF_MT_FRAME_RATE, (u64::from(fps) << 32) | 1)?;
        kind.SetUINT64(&mf::MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
        kind.SetUINT32(&mf::MF_MT_INTERLACE_MODE, 2)?;
        Ok(kind)
    }
}
fn sample_from_yuv(yuv: &YUVBuffer) -> WinResult<mf::IMFSample> {
    unsafe {
        let length = u32::try_from(yuv.y().len() + yuv.u().len() + yuv.v().len())
            .map_err(|_| fail("input size"))?;
        let buffer = mf::MFCreateMemoryBuffer(length)?;
        let mut target = ptr::null_mut();
        buffer.Lock(&raw mut target, None, None)?;
        if target.is_null() {
            let _ = buffer.Unlock();
            return Err(fail("null input buffer"));
        }
        write_nv12(yuv, std::slice::from_raw_parts_mut(target, length as usize));
        buffer.Unlock()?;
        buffer.SetCurrentLength(length)?;
        let sample = mf::MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        Ok(sample)
    }
}
fn buffer_bytes(buffer: &mf::IMFMediaBuffer) -> WinResult<Vec<u8>> {
    unsafe {
        let mut data = ptr::null_mut();
        let mut length = 0;
        buffer.Lock(&raw mut data, None, Some(&raw mut length))?;
        if data.is_null() || length > 64 * 1024 * 1024 {
            let _ = buffer.Unlock();
            return Err(fail("invalid output buffer"));
        }
        let bytes = std::slice::from_raw_parts(data, length as usize).to_vec();
        buffer.Unlock()?;
        Ok(bytes)
    }
}

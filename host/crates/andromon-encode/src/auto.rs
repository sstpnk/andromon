//! Automatic hardware selection with explicit, observable software fallback.
use crate::{EncodeError, SoftwareEncoder, mf::HardwareEncoder};
use andromon_proto::video::VideoFrame;
use std::{
    collections::HashSet,
    sync::{Mutex, OnceLock},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EncoderPreference {
    #[default]
    Auto,
    Hardware,
    Software,
}
static FAILED_MODES: OnceLock<Mutex<HashSet<(usize, usize)>>> = OnceLock::new();
static PREFERENCE: OnceLock<EncoderPreference> = OnceLock::new();
/// Selects the encoder before the host starts any capture sessions.
pub fn set_preference(preference: EncoderPreference) {
    let _ = PREFERENCE.set(preference);
}

pub struct VideoEncoder {
    backend: Backend,
    preference: EncoderPreference,
    width: usize,
    height: usize,
    bitrate: u32,
    fps: u32,
}
enum Backend {
    Hardware(HardwareEncoder),
    Software(Box<SoftwareEncoder>),
}
impl VideoEncoder {
    /// Creates a hardware encoder when available, retaining software support for unsupported devices/modes.
    /// # Errors
    /// Returns an error when the requested backend or input settings are unavailable.
    pub fn new(width: usize, height: usize, bitrate: u32, fps: u32) -> Result<Self, EncodeError> {
        Self::with_preference(
            width,
            height,
            bitrate,
            fps,
            *PREFERENCE.get().unwrap_or(&EncoderPreference::Auto),
        )
    }
    /// Creates a specific backend, including strict hardware mode for diagnostics.
    /// # Errors
    /// Returns an error instead of silently using software in strict hardware mode.
    pub fn with_preference(
        width: usize,
        height: usize,
        bitrate: u32,
        fps: u32,
        preference: EncoderPreference,
    ) -> Result<Self, EncodeError> {
        let hardware = if preference == EncoderPreference::Software
            || preference == EncoderPreference::Auto
                && FAILED_MODES
                    .get_or_init(Mutex::default)
                    .lock()
                    .is_ok_and(|modes| modes.contains(&(width, height)))
        {
            None
        } else {
            match HardwareEncoder::new(width, height, bitrate, fps) {
                Ok(encoder) => Some(encoder),
                Err(error) if preference == EncoderPreference::Hardware => return Err(error),
                Err(error) => {
                    andromon_log::event!("andromon: hardware H.264 unavailable: {error}");
                    None
                }
            }
        };
        let backend = match hardware {
            Some(encoder) => Backend::Hardware(encoder),
            None => Backend::Software(Box::new(SoftwareEncoder::new(width, height, bitrate, fps)?)),
        };
        let result = Self {
            backend,
            preference,
            width,
            height,
            bitrate,
            fps,
        };
        andromon_log::event!("andromon: H.264 encoder {}", result.name());
        Ok(result)
    }
    #[must_use]
    pub fn name(&self) -> &str {
        match &self.backend {
            Backend::Hardware(encoder) => encoder.name(),
            Backend::Software(_) => "OpenH264 (software)",
        }
    }
    /// Encodes a captured BGRA frame; auto mode recovers hardware failures with a fresh software IDR.
    /// # Errors
    /// Returns an error when the input or selected encoder fails.
    pub fn encode_bgra(
        &mut self,
        data: &[u8],
        stride: usize,
        pts_ns: u64,
    ) -> Result<Option<VideoFrame>, EncodeError> {
        let result = match &mut self.backend {
            Backend::Hardware(encoder) => encoder.encode_bgra(data, stride, pts_ns),
            Backend::Software(encoder) => return encoder.encode_bgra(data, stride, pts_ns),
        };
        match result {
            Ok(frame) => Ok(frame),
            Err(error) if self.preference == EncoderPreference::Hardware => Err(error),
            Err(error) => {
                andromon_log::event!(
                    "andromon: hardware H.264 failed, switching to OpenH264: {error}"
                );
                if let Ok(mut modes) = FAILED_MODES.get_or_init(Mutex::default).lock() {
                    modes.insert((self.width, self.height));
                }
                self.backend = Backend::Software(Box::new(SoftwareEncoder::new(
                    self.width,
                    self.height,
                    self.bitrate,
                    self.fps,
                )?));
                match &mut self.backend {
                    Backend::Software(encoder) => encoder.encode_bgra(data, stride, pts_ns),
                    Backend::Hardware(_) => unreachable!(),
                }
            }
        }
    }
    pub fn request_keyframe(&mut self) {
        match &mut self.backend {
            Backend::Hardware(encoder) => encoder.request_keyframe(),
            Backend::Software(encoder) => encoder.request_keyframe(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openh264::formats::YUVSource;
    #[test]
    #[ignore = "requires hardware H.264 and deliberately stops its private worker"]
    fn hardware_failure_recovers_with_software_idr() {
        let mut encoder =
            VideoEncoder::with_preference(1280, 800, 4_000_000, 30, EncoderPreference::Auto)
                .unwrap();
        let pixels = vec![80u8; 1280 * 800 * 4];
        encoder
            .encode_bgra(&pixels, 1280 * 4, 1_000_000_000)
            .unwrap()
            .unwrap();
        match &mut encoder.backend {
            Backend::Hardware(worker) => worker.stop_worker(),
            Backend::Software(_) => panic!("hardware encoder required for fallback test"),
        }
        let video = encoder
            .encode_bgra(&pixels, 1280 * 4, 1_033_333_300)
            .unwrap()
            .unwrap();
        assert!(encoder.name().contains("software"));
        assert!(video.keyframe);
        let annex: Vec<_> = video
            .nal_units
            .iter()
            .flat_map(|nal| [0, 0, 0, 1].into_iter().chain(nal.iter().copied()))
            .collect();
        let mut decoder = openh264::decoder::Decoder::new().unwrap();
        assert_eq!(
            decoder.decode(&annex).unwrap().unwrap().dimensions(),
            (1280, 800)
        );
        let next = VideoEncoder::with_preference(1280, 800, 4_000_000, 30, EncoderPreference::Auto)
            .unwrap();
        assert!(
            next.name().contains("software"),
            "failed hardware mode must not be retried on capture restart"
        );
        println!("HARDWARE_FAILURE_SOFTWARE_IDR=passed");
    }
    #[test]
    #[ignore = "uses an installed hardware H.264 Media Foundation transform"]
    fn hardware_h264_encodes_and_decodes() {
        let mut encoder =
            VideoEncoder::with_preference(1280, 800, 4_000_000, 30, EncoderPreference::Hardware)
                .expect("hardware encoder");
        println!("HARDWARE_ENCODER={}", encoder.name());
        assert!(!encoder.name().contains("software"));
        let mut decoder = openh264::decoder::Decoder::new().unwrap();
        let mut pixels = vec![80u8; 1280 * 800 * 4];
        for index in 0..30u64 {
            pixels[usize::try_from(index).unwrap() * 4] = 255;
            if index == 15 {
                encoder.request_keyframe();
            }
            let video = encoder
                .encode_bgra(&pixels, 1280 * 4, 1_000_000_000 + index * 33_333_300)
                .expect("hardware encode")
                .expect("low latency frame");
            if index == 0 || index == 15 {
                assert!(video.keyframe, "IDR request not honored");
            }
            let annex: Vec<_> = video
                .nal_units
                .iter()
                .flat_map(|nal| [0, 0, 0, 1].into_iter().chain(nal.iter().copied()))
                .collect();
            let picture = decoder.decode(&annex).expect("decode").expect("picture");
            assert_eq!(picture.dimensions(), (1280, 800));
        }
        println!("HARDWARE_H264_DECODE_AND_IDR=passed");
    }
}

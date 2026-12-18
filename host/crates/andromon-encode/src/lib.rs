//! H.264 video encoding for the host.

mod auto;
mod mf;
mod packetizer;
mod pixels;
pub use auto::{EncoderPreference, VideoEncoder, set_preference};

use std::{error::Error, fmt};

use andromon_proto::video::{VideoFrame, VideoFrameError};
use openh264::{
    OpenH264API, Timestamp,
    encoder::{BitRate, Encoder, EncoderConfig, FrameRate, RateControlMode, UsageType},
    formats::YUVBuffer,
};

/// Software H.264 encoder for BGRA frames captured from Windows.
pub struct SoftwareEncoder {
    encoder: Encoder,
    converter: pixels::BgraConverter,
    yuv: YUVBuffer,
    sequence: u32,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

impl SoftwareEncoder {
    /// Creates a low-latency screen-content encoder.
    ///
    /// # Errors
    ///
    /// Returns an error for unsupported dimensions or if `OpenH264` cannot initialize.
    pub fn new(
        width: usize,
        height: usize,
        bitrate_bps: u32,
        fps: u32,
    ) -> Result<Self, EncodeError> {
        if width == 0
            || height == 0
            || width > 8192
            || height > 8192
            || !width.is_multiple_of(2)
            || !height.is_multiple_of(2)
            || bitrate_bps == 0
            || !(1..=120).contains(&fps)
        {
            return Err(EncodeError::InvalidInput);
        }
        let config = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bitrate_bps))
            .max_frame_rate(FrameRate::from_hz(f32::from(
                u16::try_from(fps).map_err(|_| EncodeError::InvalidInput)?,
            )))
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate);
        let encoder = Encoder::with_api_config(OpenH264API::from_source(), config)
            .map_err(|error| EncodeError::Codec(error.to_string()))?;
        Ok(Self {
            encoder,
            converter: pixels::BgraConverter::new(width, height),
            yuv: YUVBuffer::new(width, height),
            sequence: 0,
            sps: None,
            pps: None,
        })
    }

    /// Encodes one BGRA frame; `stride` includes any per-row padding.
    ///
    /// A frame may be skipped by `OpenH264`'s bitrate controller, yielding `None`.
    ///
    /// # Errors
    ///
    /// Returns an error if the buffer is malformed or encoding fails.
    pub fn encode_bgra(
        &mut self,
        data: &[u8],
        stride: usize,
        pts_ns: u64,
    ) -> Result<Option<VideoFrame>, EncodeError> {
        self.converter.convert(data, stride, &mut self.yuv)?;
        let bitstream = self
            .encoder
            .encode_at(&self.yuv, Timestamp::from_millis(pts_ns / 1_000_000))
            .map_err(|error| EncodeError::Codec(error.to_string()))?;
        let mut units = Vec::new();
        for layer_index in 0..bitstream.num_layers() {
            let layer = bitstream
                .layer(layer_index)
                .ok_or(EncodeError::InvalidBitstream)?;
            for index in 0..layer.nal_count() {
                let nal = layer.nal_unit(index).ok_or(EncodeError::InvalidBitstream)?;
                let nal = nal
                    .strip_prefix(&[0, 0, 0, 1])
                    .or_else(|| nal.strip_prefix(&[0, 0, 1]))
                    .ok_or(EncodeError::InvalidBitstream)?;
                if nal.is_empty() {
                    return Err(EncodeError::InvalidBitstream);
                }
                match nal[0] & 0x1f {
                    7 => self.sps = Some(nal.to_vec()),
                    8 => self.pps = Some(nal.to_vec()),
                    _ => units.push(nal.to_vec()),
                }
            }
        }
        if units.is_empty() {
            return Ok(None);
        }
        let idr = units.iter().position(|nal| nal[0] & 0x1f == 5);
        if let Some(position) = idr {
            let sps = self.sps.clone().ok_or(EncodeError::MissingParameterSets)?;
            let pps = self.pps.clone().ok_or(EncodeError::MissingParameterSets)?;
            units.splice(position..position, [sps, pps]);
        }
        let frame = VideoFrame {
            pts_ns,
            sequence: self.sequence,
            keyframe: idr.is_some(),
            nal_units: units,
        };
        frame.to_frame().map_err(EncodeError::Protocol)?;
        self.sequence = self.sequence.wrapping_add(1);
        Ok(Some(frame))
    }

    /// Requests an IDR for the next encoded frame.
    pub fn request_keyframe(&mut self) {
        self.encoder.force_intra_frame();
    }
}

/// H.264 initialization, input or output failure.
#[derive(Debug)]
pub enum EncodeError {
    InvalidInput,
    InvalidBitstream,
    MissingParameterSets,
    Codec(String),
    Protocol(VideoFrameError),
}

impl fmt::Display for EncodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput => {
                formatter.write_str("invalid BGRA dimensions, stride or encoder settings")
            }
            Self::InvalidBitstream => {
                formatter.write_str("encoder returned malformed H.264 output")
            }
            Self::MissingParameterSets => formatter.write_str("IDR frame is missing SPS or PPS"),
            Self::Codec(error) => write!(formatter, "H.264: {error}"),
            Self::Protocol(error) => write!(formatter, "video frame: {error}"),
        }
    }
}
impl Error for EncodeError {}

#[cfg(test)]
mod tests {
    use super::*;
    use openh264::formats::YUVSource;

    #[test]
    fn produces_a_decodable_idr_for_a_synthetic_bgra_frame() {
        let mut encoder = SoftwareEncoder::new(64, 64, 500_000, 30).expect("encoder");
        let pixels = vec![127_u8; 64 * 64 * 4];
        let frame = encoder
            .encode_bgra(&pixels, 64 * 4, 42)
            .expect("encode")
            .expect("frame");
        assert!(frame.keyframe);
        assert_eq!(frame.pts_ns, 42);
        let mut annex_b = Vec::new();
        for nal in &frame.nal_units {
            annex_b.extend_from_slice(&[0, 0, 0, 1]);
            annex_b.extend_from_slice(nal);
        }
        let mut decoder = openh264::decoder::Decoder::new().expect("decoder");
        let picture = decoder.decode(&annex_b).expect("decode").expect("picture");
        assert_eq!(picture.dimensions(), (64, 64));
    }
}

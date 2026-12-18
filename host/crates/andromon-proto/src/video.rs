//! Encoding of H.264 access units for the media channel.

use std::fmt;

use crate::{Channel, Frame, ProtocolError, TYPE_VIDEO_FRAME};

/// A single H.264 access unit with its session-relative timestamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFrame {
    /// Presentation timestamp in nanoseconds from the start of the session.
    pub pts_ns: u64,
    /// Sequence number assigned by the encoder pipeline.
    pub sequence: u32,
    /// Indicates that this access unit is a random-access frame.
    pub keyframe: bool,
    /// Ordered raw NAL units, without Annex B start codes or AVCC lengths.
    pub nal_units: Vec<Vec<u8>>,
}

impl VideoFrame {
    /// Encodes the access unit into the protocol's `VIDEO_FRAME` envelope.
    ///
    /// Each IDR must contain SPS and PPS immediately before its first IDR NAL.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty, oversized, malformed or incomplete unit.
    pub fn to_frame(&self) -> Result<Frame, VideoFrameError> {
        let count =
            u16::try_from(self.nal_units.len()).map_err(|_| VideoFrameError::InvalidNalCount)?;
        if count == 0 {
            return Err(VideoFrameError::InvalidNalCount);
        }
        let mut total_size = 15_usize;
        for nal in &self.nal_units {
            if nal.is_empty() || nal.starts_with(&[0, 0, 1]) || nal.starts_with(&[0, 0, 0, 1]) {
                return Err(VideoFrameError::InvalidNal);
            }
            total_size = total_size
                .checked_add(4)
                .and_then(|size| size.checked_add(nal.len()))
                .ok_or(VideoFrameError::TooLarge)?;
            if total_size >= Channel::Media.max_frame_len() {
                return Err(VideoFrameError::TooLarge);
            }
        }
        let idr = self.nal_units.iter().position(|nal| nal[0] & 0x1f == 5);
        let has_parameters = idr.is_some_and(|position| {
            position >= 2
                && self.nal_units[position - 2][0] & 0x1f == 7
                && self.nal_units[position - 1][0] & 0x1f == 8
        });
        if self.keyframe != idr.is_some() || (self.keyframe && !has_parameters) {
            return Err(VideoFrameError::InvalidKeyframe);
        }

        let mut payload = Vec::with_capacity(total_size);
        payload.extend_from_slice(&self.pts_ns.to_be_bytes());
        payload.extend_from_slice(&self.sequence.to_be_bytes());
        payload.push(u8::from(self.keyframe) | (u8::from(has_parameters) << 1));
        payload.extend_from_slice(&count.to_be_bytes());
        for nal in &self.nal_units {
            let len = u32::try_from(nal.len()).map_err(|_| VideoFrameError::TooLarge)?;
            payload.extend_from_slice(&len.to_be_bytes());
            payload.extend_from_slice(nal);
        }
        Frame::new(Channel::Media, TYPE_VIDEO_FRAME, payload).map_err(VideoFrameError::Protocol)
    }
}

/// An access unit could not be represented safely on the wire.
#[derive(Debug)]
pub enum VideoFrameError {
    /// At least one and at most 65535 NAL units are required.
    InvalidNalCount,
    /// A NAL unit was empty or still contained an Annex B start code.
    InvalidNal,
    /// Keyframe flag or SPS/PPS ordering does not match the NAL units.
    InvalidKeyframe,
    /// The frame exceeds the configured media-channel limit.
    TooLarge,
    /// Shared framing rejected the serialized payload.
    Protocol(ProtocolError),
}

impl fmt::Display for VideoFrameError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidNalCount => formatter.write_str("invalid H.264 NAL count"),
            Self::InvalidNal => formatter.write_str("empty or Annex B-prefixed H.264 NAL"),
            Self::InvalidKeyframe => {
                formatter.write_str("IDR requires matching keyframe flag and preceding SPS/PPS")
            }
            Self::TooLarge => {
                formatter.write_str("H.264 access unit exceeds the media frame limit")
            }
            Self::Protocol(error) => write!(formatter, "media framing: {error}"),
        }
    }
}

impl std::error::Error for VideoFrameError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyframe_encodes_timestamps_flags_and_avcc_lengths() {
        let frame = VideoFrame {
            pts_ns: 42,
            sequence: 7,
            keyframe: true,
            nal_units: vec![vec![0x67, 1], vec![0x68, 2], vec![0x65, 3]],
        };
        let encoded = frame.to_frame().expect("valid IDR");
        assert_eq!(encoded.message_type, TYPE_VIDEO_FRAME);
        assert_eq!(
            encoded.payload,
            [
                0, 0, 0, 0, 0, 0, 0, 42, 0, 0, 0, 7, 3, 0, 3, 0, 0, 0, 2, 0x67, 1, 0, 0, 0, 2,
                0x68, 2, 0, 0, 0, 2, 0x65, 3
            ]
        );
    }

    #[test]
    fn rejects_idr_without_parameter_sets() {
        let frame = VideoFrame {
            pts_ns: 0,
            sequence: 0,
            keyframe: true,
            nal_units: vec![vec![0x65, 3]],
        };
        assert!(matches!(
            frame.to_frame(),
            Err(VideoFrameError::InvalidKeyframe)
        ));
    }
}

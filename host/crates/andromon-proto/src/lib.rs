//! Platform-independent framing for the andromon wire protocol.
//!
//! The framing format is documented in `docs/protocol/PROTOCOL.md`. This crate
//! deliberately contains no socket or Windows-specific code so it can be tested
//! independently and mirrored by the Android `:core` module.

use std::fmt;

pub mod video;

/// Maximum `len` field accepted on the JSON control channel, in bytes.
pub const MAX_CONTROL_FRAME_LEN: usize = 64 * 1024;
/// Maximum `len` field accepted on the binary media channel, in bytes.
pub const MAX_MEDIA_FRAME_LEN: usize = 16 * 1024 * 1024;

/// Message type assigned to every JSON control message.
pub const TYPE_CONTROL_JSON: u8 = 0x01;
/// Message type for the JSON video parameter record on the media channel.
pub const TYPE_VIDEO_META: u8 = 0x10;
/// Message type for an encoded H.264 access unit on the media channel.
pub const TYPE_VIDEO_FRAME: u8 = 0x11;
/// Reserved message type for an AAC audio frame.
pub const TYPE_AUDIO_FRAME: u8 = 0x12;
/// Message type for a media-channel keyframe request.
pub const TYPE_KEYFRAME_REQUEST: u8 = 0x13;
/// Message type indicating that the last decoded frame remains current.
pub const TYPE_IDLE_MARK: u8 = 0x14;

/// The channel whose length limit must be enforced.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Channel {
    /// TCP control connection carrying UTF-8 JSON payloads.
    Control,
    /// TCP media connection carrying binary payloads.
    Media,
}

impl Channel {
    /// Returns the largest valid value of the on-wire `len` field.
    #[must_use]
    pub const fn max_frame_len(self) -> usize {
        match self {
            Self::Control => MAX_CONTROL_FRAME_LEN,
            Self::Media => MAX_MEDIA_FRAME_LEN,
        }
    }
}

/// A complete, decoded protocol frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    /// The one-byte message discriminator.
    pub message_type: u8,
    /// Bytes following the message discriminator.
    pub payload: Vec<u8>,
}

impl Frame {
    /// Creates a frame after checking the channel-specific size limit.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::FrameTooLarge`] when the payload would exceed
    /// the selected channel's limit.
    pub fn new(
        channel: Channel,
        message_type: u8,
        payload: Vec<u8>,
    ) -> Result<Self, ProtocolError> {
        validate_payload_len(channel, payload.len())?;
        Ok(Self {
            message_type,
            payload,
        })
    }

    /// Serializes the frame as `[len: u32 BE][type: u8][payload]`.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::FrameTooLarge`] when this frame does not fit
    /// the selected channel.
    pub fn encode(&self, channel: Channel) -> Result<Vec<u8>, ProtocolError> {
        validate_payload_len(channel, self.payload.len())?;
        let wire_len = self.payload.len() + 1;
        let wire_len = u32::try_from(wire_len).map_err(|_| ProtocolError::FrameTooLarge {
            declared: wire_len,
            maximum: u32::MAX as usize,
        })?;

        let mut encoded = Vec::with_capacity(4 + wire_len as usize);
        encoded.extend_from_slice(&wire_len.to_be_bytes());
        encoded.push(self.message_type);
        encoded.extend_from_slice(&self.payload);
        Ok(encoded)
    }
}

/// Incrementally decodes frames from a TCP byte stream.
///
/// Call [`FrameDecoder::push`] with each received chunk. A malformed length is
/// terminal for its connection; callers should close it after receiving an error.
#[derive(Debug)]
pub struct FrameDecoder {
    channel: Channel,
    buffer: Vec<u8>,
}

impl FrameDecoder {
    /// Creates an empty decoder for one protocol channel.
    #[must_use]
    pub const fn new(channel: Channel) -> Self {
        Self {
            channel,
            buffer: Vec::new(),
        }
    }

    /// Appends bytes and returns every complete frame now available.
    ///
    /// # Errors
    ///
    /// Returns an error as soon as a complete length prefix is malformed or
    /// exceeds the channel limit. The peer connection must then be closed.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<Frame>, ProtocolError> {
        self.buffer.extend_from_slice(chunk);
        let mut frames = Vec::new();

        loop {
            if self.buffer.len() < 4 {
                break;
            }

            let length_prefix: [u8; 4] = self.buffer[..4]
                .try_into()
                .map_err(|_| ProtocolError::LengthOverflow)?;
            let declared = u32::from_be_bytes(length_prefix);
            let declared = declared as usize;
            validate_declared_len(self.channel, declared)?;

            let total_len = 4usize
                .checked_add(declared)
                .ok_or(ProtocolError::LengthOverflow)?;
            if self.buffer.len() < total_len {
                break;
            }

            let message_type = self.buffer[4];
            let payload = self.buffer[5..total_len].to_vec();
            self.buffer.drain(..total_len);
            frames.push(Frame {
                message_type,
                payload,
            });
        }

        Ok(frames)
    }

    /// Number of incomplete bytes retained for the next TCP read.
    #[must_use]
    pub fn buffered_len(&self) -> usize {
        self.buffer.len()
    }
}

/// Framing failures that require the peer connection to be closed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProtocolError {
    /// `len` cannot omit the required message type byte.
    EmptyFrame,
    /// The peer declared a frame that exceeds the channel limit.
    FrameTooLarge { declared: usize, maximum: usize },
    /// An internal length calculation could not be represented as `usize`.
    LengthOverflow,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyFrame => formatter.write_str("protocol frame has no message type"),
            Self::FrameTooLarge { declared, maximum } => {
                write!(
                    formatter,
                    "protocol frame length {declared} exceeds maximum {maximum}"
                )
            }
            Self::LengthOverflow => formatter.write_str("protocol frame length overflow"),
        }
    }
}

impl std::error::Error for ProtocolError {}

fn validate_payload_len(channel: Channel, payload_len: usize) -> Result<(), ProtocolError> {
    let declared = payload_len
        .checked_add(1)
        .ok_or(ProtocolError::LengthOverflow)?;
    validate_declared_len(channel, declared)
}

fn validate_declared_len(channel: Channel, declared: usize) -> Result<(), ProtocolError> {
    if declared == 0 {
        return Err(ProtocolError::EmptyFrame);
    }

    let maximum = channel.max_frame_len();
    if declared > maximum {
        return Err(ProtocolError::FrameTooLarge { declared, maximum });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_a_frame_received_in_small_chunks() {
        let frame = Frame::new(
            Channel::Control,
            TYPE_CONTROL_JSON,
            br#"{"t":"ping","mid":1,"ts":42}"#.to_vec(),
        )
        .expect("valid control frame");
        let encoded = frame.encode(Channel::Control).expect("serializes");
        let mut decoder = FrameDecoder::new(Channel::Control);

        assert_eq!(
            decoder
                .push(&encoded[..3])
                .expect("partial header is valid"),
            Vec::<Frame>::new()
        );
        assert_eq!(decoder.buffered_len(), 3);
        assert_eq!(
            decoder.push(&encoded[3..8]).expect("partial body is valid"),
            Vec::<Frame>::new()
        );
        assert_eq!(
            decoder
                .push(&encoded[8..])
                .expect("complete frame is valid"),
            vec![frame]
        );
        assert_eq!(decoder.buffered_len(), 0);
    }

    #[test]
    fn decodes_multiple_frames_from_one_tcp_read() {
        let first = Frame::new(
            Channel::Control,
            TYPE_CONTROL_JSON,
            br#"{"t":"ping","mid":1}"#.to_vec(),
        )
        .expect("valid first frame");
        let second = Frame::new(
            Channel::Control,
            TYPE_CONTROL_JSON,
            br#"{"t":"pong","mid":2,"re":1}"#.to_vec(),
        )
        .expect("valid second frame");
        let mut bytes = first.encode(Channel::Control).expect("serializes");
        bytes.extend(second.encode(Channel::Control).expect("serializes"));

        let mut decoder = FrameDecoder::new(Channel::Control);
        assert_eq!(
            decoder.push(&bytes).expect("frames decode"),
            vec![first, second]
        );
    }

    #[test]
    fn rejects_an_empty_or_oversized_declared_frame_before_receiving_its_body() {
        let mut decoder = FrameDecoder::new(Channel::Control);
        assert_eq!(decoder.push(&[0, 0, 0, 0]), Err(ProtocolError::EmptyFrame));

        let oversized = 65_537_u32.to_be_bytes();
        let mut decoder = FrameDecoder::new(Channel::Control);
        assert_eq!(
            decoder.push(&oversized),
            Err(ProtocolError::FrameTooLarge {
                declared: MAX_CONTROL_FRAME_LEN + 1,
                maximum: MAX_CONTROL_FRAME_LEN,
            })
        );
    }

    #[test]
    fn channel_limits_are_independent() {
        let payload = vec![0; MAX_CONTROL_FRAME_LEN];
        assert!(matches!(
            Frame::new(Channel::Control, TYPE_CONTROL_JSON, payload.clone()),
            Err(ProtocolError::FrameTooLarge { .. })
        ));
        assert!(Frame::new(Channel::Media, TYPE_VIDEO_FRAME, payload).is_ok());
    }
}

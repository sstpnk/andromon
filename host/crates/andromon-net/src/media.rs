//! TCP media channel binding and bounded frame transmission.

use std::{
    io,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use andromon_proto::{
    Channel, Frame, MAX_MEDIA_FRAME_LEN, TYPE_CONTROL_JSON, TYPE_IDLE_MARK, TYPE_VIDEO_FRAME,
    TYPE_VIDEO_META,
};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

use crate::ConnectionStream;

const BIND_LIMIT: usize = 1024;
const BIND_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Decoder parameters sent before video frames and whenever the mode changes.
#[derive(Debug, Clone, Serialize)]
pub struct VideoMetadata {
    pub mirrored: bool,
    pub encoder: String,
    pub codec: String,
    pub profile: String,
    pub level: String,
    pub w: u32,
    pub h: u32,
    pub sar: String,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub sps_b64: String,
    pub pps_b64: String,
}

/// A media connection after its one-time session binding has been verified.
pub struct MediaConnection {
    stream: Box<dyn ConnectionStream>,
    udp_port: Option<u16>,
    udp: Option<crate::udp::UdpVideo>,
    epoch: u32,
    fallback: Option<Arc<AtomicBool>>,
}

/// A parsed media bind awaiting lookup in the host's active-session registry.
pub struct PendingMediaConnection {
    stream: Box<dyn ConnectionStream>,
    session_id: String,
    udp_port: Option<u16>,
}

impl PendingMediaConnection {
    /// Reads a bounded binding message without authorizing the socket yet.
    ///
    /// # Errors
    ///
    /// Returns an error when the peer sends an invalid or late binding.
    pub async fn read(mut stream: impl ConnectionStream + 'static) -> io::Result<Self> {
        let binding = timeout(BIND_TIMEOUT, read_binding(&mut stream))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "media bind timed out"))??;
        Ok(Self {
            stream: Box::new(stream),
            session_id: binding.session_id,
            udp_port: binding.udp_port.filter(|port| *port != 0),
        })
    }

    /// Returns the presented secret for exact lookup in the active-session registry.
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Authorizes the parsed connection for a matching session secret.
    ///
    /// # Errors
    ///
    /// Returns an error when the secret does not match the authorized session.
    pub fn authorize(self, expected: &str) -> io::Result<MediaConnection> {
        if !valid_session_id(expected)
            || !constant_time_equal(self.session_id.as_bytes(), expected.as_bytes())
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "media session mismatch",
            ));
        }
        Ok(MediaConnection {
            stream: self.stream,
            udp_port: self.udp_port,
            udp: None,
            epoch: 0,
            fallback: None,
        })
    }
}

impl MediaConnection {
    /// Negotiates an encrypted UDP path; unavailable UDP keeps TLS video working.
    /// # Errors
    /// Returns an error if the authenticated TLS channel can no longer be written.
    pub async fn negotiate_udp(
        &mut self,
        local: SocketAddr,
        peer: SocketAddr,
        fallback: Arc<AtomicBool>,
    ) -> io::Result<()> {
        self.fallback = Some(fallback);
        let Some(port) = self.udp_port else {
            return Ok(());
        };
        if let Ok(mut udp) =
            crate::udp::UdpVideo::new(local, SocketAddr::new(peer.ip(), port)).await
        {
            self.write_json(&udp.offer()?).await?;
            if udp.handshake().await.is_ok() {
                self.udp = Some(udp);
            }
        }
        self.announce_transport().await
    }

    async fn write_json(&mut self, message: &serde_json::Value) -> io::Result<()> {
        let frame = Frame::new(
            Channel::Media,
            TYPE_CONTROL_JSON,
            serde_json::to_vec(message).map_err(invalid_data)?,
        )
        .map_err(invalid_data)?;
        self.write_tls(&frame).await
    }

    async fn announce_transport(&mut self) -> io::Result<()> {
        self.write_json(&serde_json::json!({"t":"media_transport", "transport":if self.udp.is_some() { "udp" } else { "tcp" }})).await
    }
    /// Validates the first media frame against an already-authorized session id.
    ///
    /// `session_id` must be a cryptographically random session secret, not the
    /// public host or client identifier. The caller owns lifecycle and transport
    /// confidentiality; this handshake by itself is not encryption.
    ///
    /// # Errors
    ///
    /// Returns an error for a malformed, oversized, late or mismatched bind.
    pub async fn bind(
        stream: impl ConnectionStream + 'static,
        session_id: &str,
    ) -> io::Result<Self> {
        PendingMediaConnection::read(stream)
            .await?
            .authorize(session_id)
    }

    /// Writes one complete media frame, with a timeout to stop stalled clients.
    ///
    /// # Errors
    ///
    /// Returns an error if the frame is too large, the socket stalls or it closes.
    pub async fn send(&mut self, frame: &Frame) -> io::Result<()> {
        if self.udp.is_some()
            && self
                .fallback
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            self.udp = None;
            self.announce_transport().await?;
        }
        if let Some(udp) = self.udp.as_mut() {
            let result = match frame.message_type {
                TYPE_VIDEO_FRAME => Some(udp.video(self.epoch, &frame.payload).await),
                TYPE_IDLE_MARK => Some(udp.keepalive().await),
                _ => None,
            };
            if let Some(result) = result {
                if result.is_ok() {
                    if frame.message_type == TYPE_VIDEO_FRAME {
                        return Ok(());
                    }
                } else {
                    self.udp = None;
                    self.announce_transport().await?;
                }
            }
        }
        self.write_tls(frame).await
    }

    async fn write_tls(&mut self, frame: &Frame) -> io::Result<()> {
        let wire = frame.encode(Channel::Media).map_err(invalid_data)?;
        timeout(WRITE_TIMEOUT, self.stream.write_all(&wire))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "media write timed out"))?
    }

    /// Sends H.264 decoder parameters as the media channel's JSON metadata.
    ///
    /// # Errors
    ///
    /// Returns an error when parameters are invalid or the socket cannot write.
    pub async fn send_metadata(&mut self, metadata: &VideoMetadata) -> io::Result<()> {
        if metadata.codec != "h264"
            || metadata.w == 0
            || metadata.h == 0
            || metadata.fps == 0
            || metadata.bitrate_kbps == 0
            || metadata.sps_b64.is_empty()
            || metadata.pps_b64.is_empty()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid video metadata",
            ));
        }
        self.epoch = self
            .epoch
            .checked_add(1)
            .ok_or_else(|| io::Error::other("video epoch exhausted"))?;
        let mut json = serde_json::to_value(metadata).map_err(invalid_data)?;
        json["udp_epoch"] = self.epoch.into();
        let payload = serde_json::to_vec(&json).map_err(invalid_data)?;
        let frame = Frame::new(Channel::Media, TYPE_VIDEO_META, payload).map_err(invalid_data)?;
        self.send(&frame).await
    }

    /// Gracefully closes the write side, including a TLS close notification.
    ///
    /// # Errors
    ///
    /// Returns an error when the underlying connection cannot be shut down.
    pub async fn shutdown(&mut self) -> io::Result<()> {
        timeout(WRITE_TIMEOUT, self.stream.shutdown())
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "media shutdown timed out"))?
    }
}

#[derive(Deserialize)]
struct BindMessage {
    #[serde(rename = "t")]
    message_type: String,
    session_id: String,
    udp_port: Option<u16>,
}

async fn read_binding(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<BindMessage> {
    let length = usize::try_from(stream.read_u32().await?).map_err(invalid_data)?;
    if !(1..=BIND_LIMIT).contains(&length) || length > MAX_MEDIA_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid media bind length",
        ));
    }
    let message_type = stream.read_u8().await?;
    if message_type != TYPE_CONTROL_JSON {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid media bind type",
        ));
    }
    let mut payload = vec![0_u8; length - 1];
    stream.read_exact(&mut payload).await?;
    let binding: BindMessage = serde_json::from_slice(&payload).map_err(invalid_data)?;
    if binding.message_type != "media_bind" || !valid_session_id(&binding.session_id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid media bind",
        ));
    }
    Ok(binding)
}

fn valid_session_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn constant_time_equal(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0_u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

fn invalid_data(error: impl std::error::Error + Send + Sync + 'static) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use andromon_proto::{FrameDecoder, TYPE_IDLE_MARK};
    use tokio::net::{TcpListener, TcpStream};

    #[tokio::test]
    async fn blocked_udp_negotiation_preserves_tcp_video() {
        let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let secret = "ab".repeat(32);
        let expected = secret.clone();
        let server = tokio::spawn(async move {
            let (socket, peer) = listener.accept().await.unwrap();
            let local = socket.local_addr().unwrap();
            let mut media = MediaConnection::bind(socket, &expected).await.unwrap();
            media
                .negotiate_udp(local, peer, Arc::new(AtomicBool::new(false)))
                .await
                .unwrap();
            media
                .send(&Frame::new(Channel::Media, TYPE_IDLE_MARK, vec![]).unwrap())
                .await
                .unwrap();
        });
        let mut client = TcpStream::connect(address).await.unwrap();
        let binding = serde_json::json!({"t":"media_bind", "session_id":secret, "udp_port":udp.local_addr().unwrap().port()});
        let wire = Frame::new(
            Channel::Media,
            TYPE_CONTROL_JSON,
            serde_json::to_vec(&binding).unwrap(),
        )
        .unwrap()
        .encode(Channel::Media)
        .unwrap();
        client.write_all(&wire).await.unwrap();
        let mut decoder = FrameDecoder::new(Channel::Media);
        let mut frames = Vec::new();
        let mut bytes = [0; 4096];
        timeout(Duration::from_secs(3), async {
            while frames.len() < 3 {
                let length = client.read(&mut bytes).await.unwrap();
                assert!(length > 0);
                frames.extend(decoder.push(&bytes[..length]).unwrap());
            }
        })
        .await
        .unwrap();
        let offer: serde_json::Value = serde_json::from_slice(&frames[0].payload).unwrap();
        assert_eq!(offer["t"], "udp_offer");
        let chosen: serde_json::Value = serde_json::from_slice(&frames[1].payload).unwrap();
        assert_eq!(chosen["transport"], "tcp");
        assert_eq!(frames[2].message_type, TYPE_IDLE_MARK);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn binds_a_matching_session_then_delivers_a_framed_message() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let secret = "ab".repeat(32);
        let expected = secret.clone();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut media = MediaConnection::bind(socket, &expected).await.unwrap();
            media
                .send(&Frame::new(Channel::Media, TYPE_IDLE_MARK, vec![]).unwrap())
                .await
                .unwrap();
        });
        let mut client = TcpStream::connect(address).await.unwrap();
        let payload = format!("{{\"t\":\"media_bind\",\"session_id\":\"{secret}\"}}").into_bytes();
        let bind = Frame::new(Channel::Media, TYPE_CONTROL_JSON, payload)
            .unwrap()
            .encode(Channel::Media)
            .unwrap();
        client.write_all(&bind).await.unwrap();
        let mut buffer = [0_u8; 5];
        client.read_exact(&mut buffer).await.unwrap();
        let frames = FrameDecoder::new(Channel::Media).push(&buffer).unwrap();
        assert_eq!(
            frames,
            vec![Frame {
                message_type: TYPE_IDLE_MARK,
                payload: vec![]
            }]
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn rejects_a_bind_from_a_different_session() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            MediaConnection::bind(socket, &"ab".repeat(32))
                .await
                .err()
                .unwrap()
                .kind()
        });
        let mut client = TcpStream::connect(address).await.unwrap();
        let payload = format!(
            "{{\"t\":\"media_bind\",\"session_id\":\"{}\"}}",
            "cd".repeat(32)
        )
        .into_bytes();
        let bind = Frame::new(Channel::Media, TYPE_CONTROL_JSON, payload)
            .unwrap()
            .encode(Channel::Media)
            .unwrap();
        client.write_all(&bind).await.unwrap();
        assert_eq!(server.await.unwrap(), io::ErrorKind::PermissionDenied);
    }
}

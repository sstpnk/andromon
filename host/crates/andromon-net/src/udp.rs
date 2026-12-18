//! Session-local AES-GCM video datagrams; keys and endpoints are exchanged over TLS.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rand_core::{OsRng, RngCore};
use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use serde_json::{Value, json};
use std::{io, net::SocketAddr, time::Duration};
use tokio::{net::UdpSocket, time::timeout};

/// Kept below the path MTU, including IPv6/UDP overhead.
pub const CHUNK: usize = 1152;
/// Bound a single allocation on older tablets.
pub const MAX_FRAME: usize = 2 * 1024 * 1024;
const MAGIC: &[u8; 4] = b"AMU1";

pub struct UdpVideo {
    socket: UdpSocket,
    key: LessSafeKey,
    secret: [u8; 32],
    prefix: [u8; 4],
    counter: u64,
}

impl UdpVideo {
    pub async fn new(local: SocketAddr, peer: SocketAddr) -> io::Result<Self> {
        let socket = UdpSocket::bind(SocketAddr::new(local.ip(), 0)).await?;
        socket.connect(peer).await?;
        let mut secret = [0; 32];
        let mut prefix = [0; 4];
        OsRng.fill_bytes(&mut secret);
        OsRng.fill_bytes(&mut prefix);
        let key =
            LessSafeKey::new(UnboundKey::new(&aead::AES_256_GCM, &secret).map_err(crypto_error)?);
        Ok(Self {
            socket,
            key,
            secret,
            prefix,
            counter: 0,
        })
    }

    pub fn offer(&self) -> io::Result<Value> {
        Ok(
            json!({"t":"udp_offer", "version":1, "port":self.socket.local_addr()?.port(),
            "key_b64":STANDARD.encode(self.secret), "prefix_b64":STANDARD.encode(self.prefix)}),
        )
    }

    /// An authenticated reply proves the tablet can receive this UDP path.
    pub async fn handshake(&mut self) -> io::Result<()> {
        for _ in 0..3 {
            self.keepalive().await?;
            let mut buffer = [0; 128];
            if let Ok(Ok(length)) =
                timeout(Duration::from_millis(300), self.socket.recv(&mut buffer)).await
            {
                let bytes = &buffer[..length];
                if bytes.len() < 28 || &bytes[..4] != MAGIC || bytes[4..12] != [0; 8] {
                    continue;
                }
                let mut nonce = [0; 12];
                nonce[..4].copy_from_slice(&self.prefix);
                nonce[0] ^= 0x80; // The client direction has a disjoint nonce space.
                let mut body = bytes[12..].to_vec();
                if self
                    .key
                    .open_in_place(
                        Nonce::assume_unique_for_key(nonce),
                        Aad::from(&bytes[..12]),
                        &mut body,
                    )
                    .is_ok_and(|plain| plain == b"ACK")
                {
                    return Ok(());
                }
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "UDP path unavailable",
        ))
    }

    pub async fn keepalive(&mut self) -> io::Result<()> {
        self.send(b"\0").await
    }

    pub async fn video(&mut self, epoch: u32, payload: &[u8]) -> io::Result<()> {
        if !(15..=MAX_FRAME).contains(&payload.len()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "UDP video size limit",
            ));
        }
        let count = u16::try_from(payload.len().div_ceil(CHUNK)).map_err(io::Error::other)?;
        let size = u32::try_from(payload.len()).map_err(io::Error::other)?;
        for (index, chunk) in payload.chunks(CHUNK).enumerate() {
            let mut plain = Vec::with_capacity(17 + chunk.len());
            plain.push(1);
            plain.extend_from_slice(&epoch.to_be_bytes());
            plain.extend_from_slice(&payload[8..12]);
            plain.extend_from_slice(
                &u16::try_from(index)
                    .map_err(io::Error::other)?
                    .to_be_bytes(),
            );
            plain.extend_from_slice(&count.to_be_bytes());
            plain.extend_from_slice(&size.to_be_bytes());
            plain.extend_from_slice(chunk);
            self.send(&plain).await?;
        }
        Ok(())
    }

    async fn send(&mut self, plain: &[u8]) -> io::Result<()> {
        let counter = self.counter;
        self.counter = counter
            .checked_add(1)
            .ok_or_else(|| io::Error::other("UDP nonce exhausted"))?;
        let packet = seal(&self.key, self.prefix, counter, plain)?;
        self.socket.send(&packet).await?;
        Ok(())
    }
}

fn seal(key: &LessSafeKey, prefix: [u8; 4], counter: u64, plain: &[u8]) -> io::Result<Vec<u8>> {
    let mut nonce = [0; 12];
    nonce[..4].copy_from_slice(&prefix);
    nonce[4..].copy_from_slice(&counter.to_be_bytes());
    let mut header = Vec::from(MAGIC.as_slice());
    header.extend_from_slice(&counter.to_be_bytes());
    let mut body = plain.to_vec();
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(&header),
        &mut body,
    )
    .map_err(crypto_error)?;
    header.extend(body);
    Ok(header)
}

fn crypto_error(_: ring::error::Unspecified) -> io::Error {
    io::Error::other("UDP authentication failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_shared_android_aes_gcm_vectors() {
        let vector: Value =
            serde_json::from_str(include_str!("../../../../tools/udp-vectors.json")).unwrap();
        let bytes = |name| STANDARD.decode(vector[name].as_str().unwrap()).unwrap();
        let key = LessSafeKey::new(UnboundKey::new(&aead::AES_256_GCM, &bytes("key_b64")).unwrap());
        let prefix: [u8; 4] = bytes("prefix_b64").try_into().unwrap();
        assert_eq!(
            seal(&key, prefix, 1, &bytes("plain_b64")).unwrap(),
            bytes("wire_b64")
        );
        let mut ack_prefix = prefix;
        ack_prefix[0] ^= 0x80;
        assert_eq!(seal(&key, ack_prefix, 0, b"ACK").unwrap(), bytes("ack_b64"));
    }

    #[tokio::test]
    async fn authenticates_the_peer_and_fragments_with_unique_nonces() {
        let receiver = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut sender = UdpVideo::new(
            "127.0.0.1:0".parse().unwrap(),
            receiver.local_addr().unwrap(),
        )
        .await
        .unwrap();
        let secret = sender.secret;
        let prefix = sender.prefix;
        let client = tokio::spawn(async move {
            let key = LessSafeKey::new(UnboundKey::new(&aead::AES_256_GCM, &secret).unwrap());
            let mut buffer = [0; 1200];
            let (_, peer) = receiver.recv_from(&mut buffer).await.unwrap();
            let mut ack_prefix = prefix;
            ack_prefix[0] ^= 0x80;
            let ack = seal(&key, ack_prefix, 0, b"ACK").unwrap();
            receiver.send_to(&ack, peer).await.unwrap();
            let mut result = Vec::new();
            let mut previous = 0;
            for index in 0..3 {
                let (length, _) = receiver.recv_from(&mut buffer).await.unwrap();
                let packet = &buffer[..length];
                let counter = u64::from_be_bytes(packet[4..12].try_into().unwrap());
                assert!(counter > previous);
                previous = counter;
                let mut nonce = [0; 12];
                nonce[..4].copy_from_slice(&prefix);
                nonce[4..].copy_from_slice(&counter.to_be_bytes());
                let mut body = packet[12..].to_vec();
                let plain = key
                    .open_in_place(
                        Nonce::assume_unique_for_key(nonce),
                        Aad::from(&packet[..12]),
                        &mut body,
                    )
                    .unwrap();
                assert_eq!(u16::from_be_bytes(plain[9..11].try_into().unwrap()), index);
                assert_eq!(&plain[1..5], &7_u32.to_be_bytes());
                result.extend_from_slice(&plain[17..]);
            }
            result
        });
        sender.handshake().await.unwrap();
        let payload = vec![3; CHUNK * 2 + 19];
        sender.video(7, &payload).await.unwrap();
        assert_eq!(client.await.unwrap(), payload);
    }
}

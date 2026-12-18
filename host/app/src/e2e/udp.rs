use super::{Channel, HostRuntime, Peer, SocketAddr, TlsConnector, json};
use andromon_net::SessionFactory;
use andromon_proto::{TYPE_CONTROL_JSON, TYPE_VIDEO_FRAME, TYPE_VIDEO_META};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use openh264::formats::YUVSource;
use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use std::{sync::Arc, time::Duration};
use tokio::net::UdpSocket;

pub(super) async fn verify(
    runtime: &Arc<HostRuntime>,
    connector: &TlsConnector,
    address: SocketAddr,
) {
    let mut lease = runtime.start("udp-native-test").unwrap();
    let info = lease.info();
    lease.start_media().unwrap();
    let raw = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    raw.set_nonblocking(true).unwrap();
    socket2::SockRef::from(&raw)
        .set_recv_buffer_size(512 * 1024)
        .unwrap();
    let socket = UdpSocket::from_std(raw).unwrap();
    let mut media = Peer::connect(connector, address, Channel::Media).await;
    media.send(json!({"t":"media_bind", "session_id":info.session_id, "udp_port":socket.local_addr().unwrap().port()})).await;
    let offer = media.json().await;
    assert_eq!(offer["t"], "udp_offer");
    let secret = STANDARD.decode(offer["key_b64"].as_str().unwrap()).unwrap();
    let prefix: [u8; 4] = STANDARD
        .decode(offer["prefix_b64"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let key = LessSafeKey::new(UnboundKey::new(&aead::AES_256_GCM, &secret).unwrap());
    socket
        .connect(SocketAddr::new(
            address.ip(),
            offer["port"].as_u64().unwrap().try_into().unwrap(),
        ))
        .await
        .unwrap();
    let hello = packet(&socket, &key, prefix).await;
    assert_eq!(hello, [0]);
    let mut nonce = [0; 12];
    nonce[..4].copy_from_slice(&prefix);
    nonce[0] ^= 0x80;
    let mut ack = Vec::from(b"AMU1".as_slice());
    ack.extend_from_slice(&[0; 8]);
    let mut body = b"ACK".to_vec();
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(&ack),
        &mut body,
    )
    .unwrap();
    ack.extend(body);
    socket.send(&ack).await.unwrap();
    assert_eq!(media.json().await["transport"], "udp");
    let metadata = media.frame().await;
    assert_eq!(metadata.message_type, TYPE_VIDEO_META);
    let parameters: serde_json::Value = serde_json::from_slice(&metadata.payload).unwrap();
    assert!(parameters["udp_epoch"].as_u64().unwrap() > 0);
    let first = keyframe(&socket, &key, prefix, None).await;
    decode(&first, info.mode.w, info.mode.h);
    lease.keyframe().unwrap();
    let recovered = keyframe(&socket, &key, prefix, Some(lease.as_mut())).await;
    decode(&recovered, info.mode.w, info.mode.h);
    println!("UDP_H264_FRAGMENT_LOSS_RECOVERY=passed");
    lease.fallback_media();
    loop {
        let frame = media.frame().await;
        if frame.message_type == TYPE_CONTROL_JSON {
            let transport: serde_json::Value = serde_json::from_slice(&frame.payload).unwrap();
            assert_eq!(transport["transport"], "tcp");
            break;
        }
    }
    loop {
        let frame = media.frame().await;
        if frame.message_type == TYPE_VIDEO_FRAME && frame.payload[12] & 1 == 1 {
            decode(&frame.payload, info.mode.w, info.mode.h);
            break;
        }
    }
    assert_eq!(lease.info().session_id, info.session_id);
    println!("UDP_TCP_SAME_SESSION_FALLBACK=passed");
    drop(media);
    drop(lease);
}

fn decode(payload: &[u8], width: u32, height: u32) {
    let (_, annex_b) = crate::soak::annex_b(payload);
    let mut decoder = openh264::decoder::Decoder::new().unwrap();
    let picture = decoder.decode(&annex_b).unwrap().unwrap();
    assert_eq!(picture.dimensions(), (width as usize, height as usize));
}

async fn packet(socket: &UdpSocket, key: &LessSafeKey, prefix: [u8; 4]) -> Vec<u8> {
    let mut buffer = [0; 1200];
    let length = tokio::time::timeout(Duration::from_secs(5), socket.recv(&mut buffer))
        .await
        .unwrap()
        .unwrap();
    assert!(length >= 29);
    assert_eq!(&buffer[..4], b"AMU1");
    let mut nonce = [0; 12];
    nonce[..4].copy_from_slice(&prefix);
    nonce[4..].copy_from_slice(&buffer[4..12]);
    let mut body = buffer[12..length].to_vec();
    key.open_in_place(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(&buffer[..12]),
        &mut body,
    )
    .unwrap()
    .to_vec()
}

async fn keyframe(
    socket: &UdpSocket,
    key: &LessSafeKey,
    prefix: [u8; 4],
    mut discard: Option<&mut dyn andromon_net::SessionLease>,
) -> Vec<u8> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut sequence = u32::MAX;
        let mut data = Vec::new();
        let mut fragments = Vec::new();
        let mut count = 0;
        loop {
            let plain = packet(socket, key, prefix).await;
            if plain[0] != 1 {
                continue;
            }
            if let Some(lease) = discard.take() {
                lease.keyframe().unwrap();
                continue;
            }
            let id = u32::from_be_bytes(plain[5..9].try_into().unwrap());
            let index = usize::from(u16::from_be_bytes(plain[9..11].try_into().unwrap()));
            let total = usize::from(u16::from_be_bytes(plain[11..13].try_into().unwrap()));
            if id != sequence {
                sequence = id;
                data = vec![
                    0;
                    usize::try_from(u32::from_be_bytes(plain[13..17].try_into().unwrap()))
                        .unwrap()
                ];
                fragments = vec![false; total];
                count = 0;
            }
            if !fragments[index] {
                data[index * 1152..index * 1152 + plain.len() - 17].copy_from_slice(&plain[17..]);
                fragments[index] = true;
                count += 1;
            }
            if count == total && data[12] & 1 == 1 {
                return data;
            }
        }
    })
    .await
    .unwrap()
}

//! Opt-in moving-picture checks, confined to the virtual monitor owned by the test session.
#![allow(unsafe_code)]

use andromon_net::SessionMode;
use andromon_proto::{FrameDecoder, TYPE_VIDEO_FRAME};
use openh264::formats::YUVSource;
use std::{
    cell::Cell,
    io,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tokio::io::{AsyncRead, AsyncReadExt};
use windows::{
    Win32::{
        Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            BeginPaint, DC_BRUSH, EndPaint, FillRect, GetStockObject, HBRUSH, InvalidateRect,
            PAINTSTRUCT, SetDCBrushColor,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetMessageW, MSG,
            PostMessageW, PostQuitMessage, RegisterClassW, SetTimer, TranslateMessage, WM_CLOSE,
            WM_DESTROY, WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
            WS_POPUP, WS_VISIBLE,
        },
    },
    core::w,
};

thread_local! { static TICK: Cell<u32> = const { Cell::new(0) }; static BACKGROUND: Cell<u32> = const { Cell::new(0x0030_3030) }; }

pub(super) fn verify_encoder(payload: &[u8]) {
    let metadata: serde_json::Value = serde_json::from_slice(payload).unwrap();
    let encoder = metadata["encoder"].as_str().expect("actual encoder name");
    match std::env::var("ANDROMON_TEST_ENCODER").as_deref() {
        Ok("hardware") => assert!(!encoder.contains("software")),
        Ok("software") => assert!(encoder.contains("software")),
        _ => {}
    }
    println!("VIDEO_ENCODER={encoder}");
}

unsafe extern "system" fn pattern_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_TIMER => {
            TICK.with(|tick| tick.set(tick.get().wrapping_add(1)));
            // SAFETY: this is the pattern window owned by the current thread.
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            // SAFETY: BeginPaint/EndPaint are paired and all drawing stays inside the test window.
            unsafe {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &raw mut paint);
                let mut bounds = RECT::default();
                let _ = GetClientRect(hwnd, &raw mut bounds);
                let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
                SetDCBrushColor(dc, COLORREF(BACKGROUND.with(Cell::get)));
                FillRect(dc, &raw const bounds, brush);
                let tick = TICK.with(Cell::get);
                let available = (bounds.right - 220).max(1);
                let x =
                    i32::try_from(tick.wrapping_mul(13) % u32::try_from(available).unwrap_or(1))
                        .unwrap_or(0);
                let moving = RECT {
                    left: x,
                    top: 100,
                    right: x + 220,
                    bottom: bounds.bottom - 100,
                };
                SetDCBrushColor(dc, COLORREF(0x0040_e0ff));
                FillRect(dc, &raw const moving, brush);
                let _ = EndPaint(hwnd, &raw const paint);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: this quits only the pattern window's private message loop.
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        // SAFETY: all other messages retain their original parameters.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

pub(super) struct Pattern {
    handle: isize,
    thread: Option<thread::JoinHandle<io::Result<()>>>,
}

impl Pattern {
    pub(super) fn move_to_source(&self, device_name: &str) -> io::Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::{HWND_TOPMOST, SWP_NOACTIVATE, SetWindowPos};
        let monitor = andromon_display::enumerate_monitors()
            .map_err(io::Error::other)?
            .into_iter()
            .find(|monitor| monitor.device_name == device_name)
            .ok_or_else(|| io::Error::other("test capture source not found"))?;
        let bounds = monitor.rect;
        // SAFETY: this moves only our own non-activating pattern window within the selected test source.
        unsafe {
            SetWindowPos(
                HWND(self.handle as *mut _),
                Some(HWND_TOPMOST),
                bounds.left,
                bounds.top,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
                SWP_NOACTIVATE,
            )
        }
        .map_err(io::Error::other)
    }

    pub(super) fn start() -> io::Result<Self> {
        let name = andromon_capture::active_monitors()
            .map_err(io::Error::other)?
            .into_iter()
            .find(|monitor| monitor.friendly_name.contains("VDD by MTT"))
            .ok_or_else(|| io::Error::other("VDD not active"))?
            .device_name;
        Self::start_for(&name, 0x0030_3030)
    }

    pub(super) fn start_for(name: &str, background: u32) -> io::Result<Self> {
        let bounds = andromon_display::enumerate_monitors()
            .map_err(io::Error::other)?
            .into_iter()
            .find(|monitor| !monitor.primary && monitor.device_name == name)
            .ok_or_else(|| io::Error::other("VDD bounds unavailable"))?
            .rect;
        let (sender, receiver) = mpsc::channel();
        let worker = thread::spawn(move || {
            BACKGROUND.with(|value| value.set(background));
            // SAFETY: all window operations occur on this worker thread; it never activates its window.
            unsafe {
                let module = GetModuleHandleW(None).map_err(io::Error::other)?;
                let instance = HINSTANCE(module.0);
                let class = WNDCLASSW {
                    hInstance: instance,
                    lpfnWndProc: Some(pattern_proc),
                    lpszClassName: w!("AndromonCaptureTestPattern"),
                    ..Default::default()
                };
                if RegisterClassW(&raw const class) == 0
                    && windows::Win32::Foundation::GetLastError()
                        != windows::Win32::Foundation::ERROR_CLASS_ALREADY_EXISTS
                {
                    return Err(io::Error::last_os_error());
                }
                let window = CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                    w!("AndromonCaptureTestPattern"),
                    w!("Andromon capture test"),
                    WS_POPUP | WS_VISIBLE,
                    bounds.left,
                    bounds.top,
                    bounds.right - bounds.left,
                    bounds.bottom - bounds.top,
                    None,
                    None,
                    Some(instance),
                    None,
                )
                .map_err(io::Error::other)?;
                if SetTimer(Some(window), 1, 16, None) == 0 {
                    return Err(io::Error::last_os_error());
                }
                sender.send(window.0 as isize).map_err(io::Error::other)?;
                let mut message = MSG::default();
                loop {
                    let result = GetMessageW(&raw mut message, None, 0, 0).0;
                    if result == -1 {
                        return Err(io::Error::last_os_error());
                    }
                    if result == 0 {
                        break;
                    }
                    let _ = TranslateMessage(&raw const message);
                    DispatchMessageW(&raw const message);
                }
            }
            Ok(())
        });
        let handle = receiver
            .recv_timeout(Duration::from_secs(5))
            .map_err(io::Error::other)?;
        Ok(Self {
            handle,
            thread: Some(worker),
        })
    }
}

impl Drop for Pattern {
    fn drop(&mut self) {
        // SAFETY: the handle identifies the private test-pattern window owned by our worker.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(self.handle as *mut _)),
                WM_CLOSE,
                WPARAM(0),
                LPARAM(0),
            );
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(super) fn annex_b(payload: &[u8]) -> (u64, Vec<u8>) {
    assert!(payload.len() >= 15);
    let pts = u64::from_be_bytes(payload[..8].try_into().unwrap());
    let count = u16::from_be_bytes(payload[13..15].try_into().unwrap());
    let mut position = 15;
    let mut result = Vec::new();
    for _ in 0..count {
        let length =
            u32::from_be_bytes(payload[position..position + 4].try_into().unwrap()) as usize;
        position += 4;
        result.extend_from_slice(&[0, 0, 0, 1]);
        result.extend_from_slice(&payload[position..position + length]);
        position += length;
    }
    assert_eq!(position, payload.len());
    (pts, result)
}

pub async fn verify_stream(
    client: &mut (impl AsyncRead + Unpin),
    framing: &mut FrameDecoder,
    video: &mut openh264::decoder::Decoder,
    epoch: Instant,
    mode: &SessionMode,
    seconds: u64,
) {
    let _pattern = Pattern::start().expect("start moving picture on VDD");
    let started = Instant::now();
    let mut report_at = started + Duration::from_secs(10);
    let mut frames = 0_u32;
    let mut latencies = Vec::new();
    let mut buffer = vec![0_u8; 65536];
    while started.elapsed() < Duration::from_secs(seconds) {
        let received = tokio::time::timeout(Duration::from_secs(3), client.read(&mut buffer))
            .await
            .expect("video stalled")
            .unwrap();
        assert!(received > 0, "video ended during soak test");
        for frame in framing.push(&buffer[..received]).unwrap() {
            assert_eq!(frame.message_type, TYPE_VIDEO_FRAME);
            let (pts, bytes) = annex_b(&frame.payload);
            let picture = video
                .decode(&bytes)
                .unwrap()
                .expect("video frame did not decode");
            assert_eq!(picture.dimensions(), (mode.w as usize, mode.h as usize));
            frames += 1;
            if started.elapsed() >= Duration::from_secs(3) {
                latencies.push(
                    Instant::now()
                        .saturating_duration_since(epoch + Duration::from_nanos(pts))
                        .as_secs_f64()
                        * 1000.0,
                );
            }
        }
        if Instant::now() >= report_at {
            println!(
                "STREAM_PROGRESS seconds={:.0} frames={frames} fps={:.2}",
                started.elapsed().as_secs_f64(),
                f64::from(frames) / started.elapsed().as_secs_f64()
            );
            report_at += Duration::from_secs(10);
        }
    }
    let fps = f64::from(frames) / started.elapsed().as_secs_f64();
    latencies.sort_by(f64::total_cmp);
    let p95 = latencies
        .get(latencies.len() * 95 / 100)
        .copied()
        .unwrap_or(0.0);
    println!(
        "STREAM_RESULT seconds={seconds} frames={frames} fps={fps:.2} callback_to_decode_p95_ms={p95:.2}"
    );
    assert!(
        fps >= 27.0,
        "moving-picture throughput below 27 FPS: {fps:.2}"
    );
    assert!(
        p95 <= 100.0,
        "callback-to-decode latency above 100 ms: {p95:.2}"
    );
}

pub async fn select_mode(
    session: &mut dyn andromon_net::SessionLease,
    client: &mut (impl AsyncRead + Unpin),
    framing: &mut FrameDecoder,
    video: &mut openh264::decoder::Decoder,
    width: u32,
    height: u32,
) -> SessionMode {
    if session.info().mode.w == width && session.info().mode.h == height {
        return session.info().mode;
    }
    let mode = session.change_mode(width, height, 60).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut buffer = vec![0; 65536];
        loop {
            let count = client.read(&mut buffer).await.unwrap();
            assert!(count > 0);
            for frame in framing.push(&buffer[..count]).unwrap() {
                if frame.message_type == TYPE_VIDEO_FRAME {
                    let (_, bytes) = annex_b(&frame.payload);
                    if video.decode(&bytes).unwrap().is_some_and(|picture| {
                        picture.dimensions() == (width as usize, height as usize)
                    }) {
                        return;
                    }
                }
            }
        }
    })
    .await
    .expect("new mode did not decode");
    mode
}

pub async fn first_frames(
    client: &mut (impl AsyncRead + Unpin),
    framing: &mut FrameDecoder,
) -> Vec<andromon_proto::Frame> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut frames = Vec::new();
        let mut buffer = vec![0; 65536];
        while frames.len() < 2 {
            let count = client.read(&mut buffer).await.unwrap();
            assert!(count > 0, "media stream closed before first frame");
            frames.extend(framing.push(&buffer[..count]).unwrap());
        }
        frames
    })
    .await
    .expect("first video frame timeout")
}

#![allow(unsafe_code)]
use super::{Peer, json};
use andromon_proto::{TYPE_VIDEO_FRAME, TYPE_VIDEO_META};
use openh264::formats::YUVSource;
use std::{io, time::Duration};
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, GetDisplayConfigBufferSizes,
    QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig, SDC_APPLY, SDC_TOPOLOGY_CLONE,
    SDC_USE_SUPPLIED_DISPLAY_CONFIG, SetDisplayConfig,
};

struct SavedLayout {
    paths: Vec<DISPLAYCONFIG_PATH_INFO>,
    modes: Vec<DISPLAYCONFIG_MODE_INFO>,
    restored: bool,
}
impl SavedLayout {
    fn capture() -> Self {
        let (mut npaths, mut nmodes) = (0, 0);
        // SAFETY: output counts and subsequent buffers are valid for these calls.
        unsafe {
            assert_eq!(
                GetDisplayConfigBufferSizes(
                    QDC_ONLY_ACTIVE_PATHS,
                    &raw mut npaths,
                    &raw mut nmodes
                )
                .0,
                0
            );
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); npaths as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nmodes as usize];
            assert_eq!(
                QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &raw mut npaths,
                    paths.as_mut_ptr(),
                    &raw mut nmodes,
                    modes.as_mut_ptr(),
                    None
                )
                .0,
                0
            );
            paths.truncate(npaths as usize);
            modes.truncate(nmodes as usize);
            Self {
                paths,
                modes,
                restored: false,
            }
        }
    }
    fn restore(&mut self) -> io::Result<()> {
        // SAFETY: this reapplies the complete active snapshot without persisting it.
        let result = unsafe {
            SetDisplayConfig(
                Some(&self.paths),
                Some(&self.modes),
                SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
            )
        };
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
        self.restored = true;
        Ok(())
    }
}
impl Drop for SavedLayout {
    fn drop(&mut self) {
        if !self.restored
            && let Err(error) = self.restore()
        {
            eprintln!("could not restore clone-test display snapshot: {error}");
        }
    }
}

pub(super) async fn verify(control: &mut Peer, media: &mut Peer, pattern: &crate::soak::Pattern) {
    let paths = andromon_display::display_paths().unwrap();
    let active: Vec<_> = paths.iter().filter(|path| path.active).collect();
    assert_eq!(
        active.len(),
        2,
        "clone test requires exactly the physical monitor and our VDD"
    );
    assert_eq!(
        active
            .iter()
            .filter(|path| andromon_display::is_managed_monitor(
                &path.target_device_path,
                &path.target_name
            ))
            .count(),
        1
    );
    let target = active
        .iter()
        .find(|p| andromon_display::is_managed_monitor(&p.target_device_path, &p.target_name))
        .unwrap()
        .target_device_path
        .clone();
    let mut saved = SavedLayout::capture();
    // SAFETY: the guard above confines this opt-in test to one physical display and our session VDD.
    let result = unsafe { SetDisplayConfig(None, None, SDC_APPLY | SDC_TOPOLOGY_CLONE) };
    assert_eq!(
        result, 0,
        "Windows could not switch our two-display test to Duplicate"
    );
    let source = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Ok(source) = andromon_display::session_source_for(&target)
                && source.mirrored
            {
                break source;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("clone source not resolved");
    println!("WINDOWS_CLONE_SOURCE={}", source.device_name);
    pattern.move_to_source(&source.device_name).unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let frame = media.frame().await;
            if frame.message_type == TYPE_VIDEO_META {
                let metadata: serde_json::Value = serde_json::from_slice(&frame.payload).unwrap();
                if metadata["mirrored"] == true {
                    break;
                }
            }
        }
    })
    .await
    .expect("media did not follow Windows clone topology");
    control.send(json!({"t":"cmd","name":"keyframe"})).await;
    let visible = tokio::time::timeout(Duration::from_secs(10), async {
        for _ in 0..120 {
            let frame = media.frame().await;
            if frame.message_type == TYPE_VIDEO_FRAME && frame.payload[12] & 1 == 1 {
                let (_, bytes) = crate::soak::annex_b(&frame.payload);
                let mut decoder = openh264::decoder::Decoder::new().unwrap();
                let picture = decoder.decode(&bytes).unwrap().unwrap();
                let bright = picture.y().iter().filter(|&&value| value > 100).count();
                if bright > picture.dimensions().0 * picture.dimensions().1 / 100 {
                    return true;
                }
            }
        }
        false
    })
    .await
    .expect("clone pattern video timed out");
    assert!(
        visible,
        "clone video stayed black instead of showing the owned test pattern"
    );
    control
        .send(json!({"t":"mode_request","w":1280,"h":800,"refresh":60}))
        .await;
    assert_eq!(
        control.json().await["err"],
        "E_MODE",
        "clone must not resize the physical source"
    );
    saved.restore().unwrap();
    tokio::time::sleep(Duration::from_millis(700)).await;
    let extended = andromon_display::session_source_for(&target).unwrap();
    assert!(!extended.mirrored);
    pattern.move_to_source(&extended.device_name).unwrap();
    media.expect_video_mode(1920, 1080).await;
    println!("WINDOWS_CLONE_VIDEO_AND_RETURN_TO_EXTEND=passed");
}

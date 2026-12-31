//! Windows display path inventory and scoped VDD activation.
#![allow(unsafe_code)]

use std::{io, mem::size_of};
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_0,
    DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_PIXELFORMAT_32BPP,
    DISPLAYCONFIG_SOURCE_MODE, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ALL_PATHS, QueryDisplayConfig, SDC_APPLY,
    SDC_USE_SUPPLIED_DISPLAY_CONFIG, SDC_VALIDATE, SetDisplayConfig,
};
use windows::Win32::Foundation::POINTL;

/// Serializes topology snapshots and writes across the host and its worker.
/// Without this, an unused-target cleanup can replay a snapshot from before a
/// concurrent resolution change and undo that change.
struct TopologyLock(windows::Win32::Foundation::HANDLE);
impl TopologyLock {
    fn acquire() -> io::Result<Self> {
        use windows::Win32::{
            Foundation::{CloseHandle, WAIT_ABANDONED, WAIT_OBJECT_0},
            System::Threading::{CreateMutexW, WaitForSingleObject},
        };
        // SAFETY: this is a process-shared named mutex with a bounded wait.
        unsafe {
            let handle = CreateMutexW(
                None,
                false,
                windows::core::w!("Local\\AndromonDisplayTopology"),
            )
            .map_err(io::Error::other)?;
            let result = WaitForSingleObject(handle, 2000);
            if result == WAIT_OBJECT_0 || result == WAIT_ABANDONED {
                return Ok(Self(handle));
            }
            let _ = CloseHandle(handle);
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "display topology is busy",
            ))
        }
    }
}
impl Drop for TopologyLock {
    fn drop(&mut self) {
        // SAFETY: this thread acquired and exclusively owns this mutex handle.
        unsafe {
            let _ = windows::Win32::System::Threading::ReleaseMutex(self.0);
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// A GDI capture source selected from the active VDD path, including a confirmed clone source.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionSource {
    pub device_name: String,
    pub mirrored: bool,
}

fn target_device(path: &DISPLAYCONFIG_PATH_INFO) -> io::Result<DISPLAYCONFIG_TARGET_DEVICE_NAME> {
    let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
    target.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
    target.header.size =
        u32::try_from(size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>()).map_err(io::Error::other)?;
    target.header.adapterId = path.targetInfo.adapterId;
    target.header.id = path.targetInfo.id;
    // SAFETY: the header starts a correctly sized target-name request.
    let result = unsafe { DisplayConfigGetDeviceInfo(&raw mut target.header) };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result));
    }
    Ok(target)
}

fn source_shape(
    path: &DISPLAYCONFIG_PATH_INFO,
    modes: &[DISPLAYCONFIG_MODE_INFO],
) -> Option<(i32, i32, u32, u32)> {
    let mode = modes.iter().find(|mode| {
        mode.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
            && mode.id == path.sourceInfo.id
            && mode.adapterId.HighPart == path.sourceInfo.adapterId.HighPart
            && mode.adapterId.LowPart == path.sourceInfo.adapterId.LowPart
    })?;
    // SAFETY: the mode's discriminator above identifies sourceMode.
    let source = unsafe { mode.Anonymous.sourceMode };
    Some((
        source.position.x,
        source.position.y,
        source.width,
        source.height,
    ))
}

/// Resolves only an active VDD target. Physical content is selected only when Windows clones that target.
///
/// # Errors
/// Returns an error when the VDD is inactive, ambiguous or its source cannot be queried.
pub fn session_source() -> io::Result<SessionSource> {
    session_source_matching(None)
}

/// Resolves the capture source of one exact virtual target, including Windows cloning.
///
/// # Errors
/// Returns an error when the requested target is inactive or ambiguous.
pub fn session_source_for(target: &str) -> io::Result<SessionSource> {
    session_source_matching(Some(target))
}

fn session_source_matching(target: Option<&str>) -> io::Result<SessionSource> {
    use windows::Win32::Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    };
    let (paths, modes) = query_raw()?;
    let active: Vec<_> = paths.iter().filter(|path| path.flags & 1 != 0).collect();
    let mut virtual_path = None;
    for path in &active {
        let monitor = target_device(path)?;
        let device = wide_string(&monitor.monitorDevicePath);
        if is_managed_monitor(&device, &wide_string(&monitor.monitorFriendlyDeviceName))
            && target.is_none_or(|target| device.eq_ignore_ascii_case(target))
            && virtual_path.replace(*path).is_some()
        {
            return Err(io::Error::other("ambiguous active VDD targets"));
        }
    }
    let virtual_path = virtual_path.ok_or_else(|| io::Error::other("VDD target is not active"))?;
    let shape = source_shape(virtual_path, &modes)
        .ok_or_else(|| io::Error::other("VDD source mode unavailable"))?;
    let clone = active.iter().find(|path| {
        key(path).target != key(virtual_path).target
            && (key(path).source == key(virtual_path).source
                || source_shape(path, &modes) == Some(shape))
    });
    let source = clone.copied().unwrap_or(virtual_path);
    let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
    name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
    name.header.size =
        u32::try_from(size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>()).map_err(io::Error::other)?;
    name.header.adapterId = source.sourceInfo.adapterId;
    name.header.id = source.sourceInfo.id;
    // SAFETY: the header starts a correctly sized source-name request.
    let result = unsafe { DisplayConfigGetDeviceInfo(&raw mut name.header) };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result));
    }
    Ok(SessionSource {
        device_name: wide_string(&name.viewGdiDeviceName),
        mirrored: clone.is_some(),
    })
}

/// A possible source-to-monitor path reported by Windows.
#[derive(Debug)]
pub struct DisplayPath {
    pub source_adapter: (i32, u32),
    pub source_id: u32,
    pub target_adapter: (i32, u32),
    pub target_id: u32,
    pub active: bool,
    pub available: bool,
    pub target_name: String,
    pub target_device_path: String,
}

/// Recognizes the legacy VDD or a `SudoVDA` monitor explicitly named by Andromon.
#[must_use]
pub fn is_managed_monitor(device_path: &str, name: &str) -> bool {
    let path = device_path.to_ascii_uppercase();
    path.contains("DISPLAY#MTT1337#")
        || (path.contains("DISPLAY#SMKD1CE#") && name.trim().eq_ignore_ascii_case("Andromon"))
}

fn wide_string(value: &[u16]) -> String {
    String::from_utf16_lossy(&value[..value.iter().position(|&c| c == 0).unwrap_or(value.len())])
}

fn query_raw() -> io::Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
    for _ in 0..4 {
        let (mut npaths, mut nmodes) = (0, 0);
        // SAFETY: counts and arrays are valid for the duration of both calls.
        let status =
            unsafe { GetDisplayConfigBufferSizes(QDC_ALL_PATHS, &raw mut npaths, &raw mut nmodes) };
        if status.0 != 0 {
            return Err(io::Error::from_raw_os_error(status.0.cast_signed()));
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); npaths as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nmodes as usize];
        // SAFETY: Windows received arrays sized using the preceding query.
        let status = unsafe {
            QueryDisplayConfig(
                QDC_ALL_PATHS,
                &raw mut npaths,
                paths.as_mut_ptr(),
                &raw mut nmodes,
                modes.as_mut_ptr(),
                None,
            )
        };
        if status.0 == 122 {
            continue;
        }
        if status.0 != 0 {
            return Err(io::Error::from_raw_os_error(status.0.cast_signed()));
        }
        paths.truncate(npaths as usize);
        modes.truncate(nmodes as usize);
        return Ok((paths, modes));
    }
    Err(io::Error::other(
        "display configuration changed repeatedly during query",
    ))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PathKey {
    source: (i32, u32, u32),
    target: (i32, u32, u32),
}

fn key(path: &DISPLAYCONFIG_PATH_INFO) -> PathKey {
    PathKey {
        source: (
            path.sourceInfo.adapterId.HighPart,
            path.sourceInfo.adapterId.LowPart,
            path.sourceInfo.id,
        ),
        target: (
            path.targetInfo.adapterId.HighPart,
            path.targetInfo.adapterId.LowPart,
            path.targetInfo.id,
        ),
    }
}

fn ensure_forced_paths_preserved(paths: &[DISPLAYCONFIG_PATH_INFO]) -> io::Result<()> {
    for path in paths
        .iter()
        .filter(|path| path.targetInfo.statusFlags & 8 != 0)
    {
        if !paths
            .iter()
            .any(|active| active.flags & 1 != 0 && key(active).target == key(path).target)
        {
            return Err(io::Error::other(
                "inactive path-persistent monitor cannot be safely preserved",
            ));
        }
    }
    Ok(())
}

fn apply_paths(
    paths: &[DISPLAYCONFIG_PATH_INFO],
    modes: &[DISPLAYCONFIG_MODE_INFO],
) -> io::Result<()> {
    apply_paths_persisted(paths, modes, false)
}

fn apply_paths_persisted(
    paths: &[DISPLAYCONFIG_PATH_INFO],
    modes: &[DISPLAYCONFIG_MODE_INFO],
    persist: bool,
) -> io::Result<()> {
    // SAFETY: slices contain a complete path and mode snapshot; validation has no side effects.
    let status = unsafe {
        SetDisplayConfig(
            Some(paths),
            Some(modes),
            SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status));
    }
    // SAFETY: the same validated paths are applied without saving to the database.
    let status = unsafe {
        SetDisplayConfig(
            Some(paths),
            Some(modes),
            SDC_APPLY
                | SDC_USE_SUPPLIED_DISPLAY_CONFIG
                | if persist {
                    windows::Win32::Devices::Display::SDC_SAVE_TO_DATABASE
                } else {
                    windows::Win32::Devices::Display::SET_DISPLAY_CONFIG_FLAGS(0)
                },
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status));
    }
    Ok(())
}

/// Disables unused VDD targets while preserving every active physical path and mode.
/// The retained layout is persisted so a restart does not resurrect stale clones.
/// Callers must serialize this with display-lease creation and removal.
///
/// # Errors
/// Fails without applying changes if no physical display can be preserved or
/// Windows rejects the scoped layout.
pub fn reconcile_vdd_targets(leased: &[String]) -> io::Result<usize> {
    let _topology = TopologyLock::acquire()?;
    let (paths, modes) = query_raw()?;
    let mut retained = Vec::new();
    let mut removed = std::collections::BTreeSet::new();
    let mut physical = 0;
    for path in paths.iter().filter(|path| path.flags & 1 != 0) {
        let device = wide_string(&target_device(path)?.monitorDevicePath);
        let virtual_target = device.to_ascii_uppercase().contains("DISPLAY#MTT1337#");
        if virtual_target
            && !leased
                .iter()
                .any(|target| target.eq_ignore_ascii_case(&device))
        {
            removed.insert(device);
        } else {
            if !virtual_target {
                physical += 1;
            }
            retained.push(*path);
        }
    }
    if removed.is_empty() {
        return Ok(0);
    }
    if physical == 0 {
        return Err(io::Error::other(
            "refusing to clean VDD without an active physical display",
        ));
    }
    let modes = compact_modes(&mut retained, &modes)?;
    // SAFETY: this is a complete snapshot containing the unchanged physical paths
    // and all leased virtual targets. Validation is performed before application.
    unsafe {
        let result = SetDisplayConfig(
            Some(&retained),
            Some(&modes),
            SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
        );
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
        let result = SetDisplayConfig(
            Some(&retained),
            Some(&modes),
            SDC_APPLY
                | SDC_USE_SUPPLIED_DISPLAY_CONFIG
                | windows::Win32::Devices::Display::SDC_SAVE_TO_DATABASE,
        );
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
    }
    Ok(removed.len())
}

/// Serializes a hotplug operation and restores the paths that already existed.
pub(super) struct HotplugTopology {
    _lock: TopologyLock,
    paths: Vec<DISPLAYCONFIG_PATH_INFO>,
    modes: Vec<DISPLAYCONFIG_MODE_INFO>,
}
impl HotplugTopology {
    pub(super) fn capture(exclude: &str) -> io::Result<Self> {
        let lock = TopologyLock::acquire()?;
        let (paths, modes) = query_raw()?;
        let mut retained = Vec::new();
        for path in paths.into_iter().filter(|p| p.flags & 1 != 0) {
            let device = wide_string(&target_device(&path)?.monitorDevicePath);
            if !device.eq_ignore_ascii_case(exclude) {
                retained.push(path);
            }
        }
        if retained.is_empty() {
            return Err(io::Error::other("no desktop path to preserve"));
        }
        let modes = compact_modes(&mut retained, &modes)?;
        Ok(Self {
            _lock: lock,
            paths: retained,
            modes,
        })
    }
    pub(super) fn restore(&self) -> io::Result<()> {
        use std::{
            thread,
            time::{Duration, Instant},
        };
        apply_paths_persisted(&self.paths, &self.modes, true)?;
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut stable = Instant::now();
        loop {
            let (current, modes) = query_raw()?;
            let active: Vec<_> = current.iter().filter(|p| p.flags & 1 != 0).collect();
            let matches = active.len() == self.paths.len()
                && self.paths.iter().all(|saved| {
                    active.iter().any(|path| {
                        key(path) == key(saved)
                            && source_shape(path, &modes) == source_shape(saved, &self.modes)
                            && path.targetInfo.rotation == saved.targetInfo.rotation
                            && path.targetInfo.refreshRate.Numerator
                                == saved.targetInfo.refreshRate.Numerator
                            && path.targetInfo.refreshRate.Denominator
                                == saved.targetInfo.refreshRate.Denominator
                    })
                });
            if !matches {
                apply_paths_persisted(&self.paths, &self.modes, true)?;
                stable = Instant::now();
            } else if stable.elapsed() >= Duration::from_millis(250) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other(
                    "desktop did not stabilize after monitor hotplug",
                ));
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
}

/// Owns a VDD path activated by this process. An existing active path is never removed.
pub struct ActiveVdd {
    target: String,
    owned: Option<String>,
}

/// Checks the session's supported desktop dimensions without modifying Windows.
///
/// # Errors
/// Rejects invalid dimensions, refresh rates or excessive pixel counts.
pub fn validate_session_mode(width: u32, height: u32, refresh: u32) -> io::Result<()> {
    if !(600..=4096).contains(&width)
        || !(600..=4096).contains(&height)
        || !width.is_multiple_of(2)
        || !height.is_multiple_of(2)
        || !(30..=120).contains(&refresh)
        || u64::from(width) * u64::from(height) > 8_294_400
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsupported display dimensions or refresh",
        ));
    }
    Ok(())
}

fn activation_candidate<'a>(paths: &'a [DisplayPath], device: &str) -> io::Result<&'a DisplayPath> {
    let candidates: Vec<_> = paths
        .iter()
        .filter(|p| {
            p.available
                && p.target_device_path.eq_ignore_ascii_case(device)
                && is_managed_monitor(&p.target_device_path, &p.target_name)
        })
        .collect();
    if let Some(active) = candidates.iter().find(|p| p.active) {
        return Ok(active);
    }
    candidates
        .into_iter()
        .filter(|candidate| {
            !paths.iter().any(|p| {
                p.active
                    && p.source_adapter == candidate.source_adapter
                    && p.source_id == candidate.source_id
            })
        })
        .min_by_key(|p| (p.source_adapter != p.target_adapter, p.source_id))
        .ok_or_else(|| io::Error::other("no free VDD source for target"))
}

impl ActiveVdd {
    fn owned_key(&self, paths: &[DISPLAYCONFIG_PATH_INFO]) -> io::Result<Option<PathKey>> {
        let Some(device) = &self.owned else {
            return Ok(None);
        };
        let mut found = None;
        for path in paths.iter().filter(|path| path.flags & 1 != 0) {
            if wide_string(&target_device(path)?.monitorDevicePath).eq_ignore_ascii_case(device) {
                if found.is_some() {
                    return Err(io::Error::other("ambiguous owned display identity"));
                }
                found = Some(key(path));
            }
        }
        Ok(found)
    }

    /// Validates a mode change without changing any monitor.
    ///
    /// # Errors
    /// Fails for a display not owned by this session or an unsupported mode.
    pub fn validate_mode(&self, width: u32, height: u32, refresh: u32) -> io::Result<()> {
        let _topology = TopologyLock::acquire()?;
        let (paths, modes) = self.mode_snapshot(width, height, refresh)?;
        // SAFETY: the complete snapshot is validated without applying it.
        let status = unsafe {
            SetDisplayConfig(
                Some(&paths),
                Some(&modes),
                SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status));
        }
        Ok(())
    }

    /// Changes only this session's virtual display, preserving other paths.
    ///
    /// # Errors
    /// Fails when Windows cannot validate or apply the requested mode.
    pub fn set_mode(&mut self, width: u32, height: u32, refresh: u32) -> io::Result<()> {
        let _topology = TopologyLock::acquire()?;
        let (paths, modes) = self.mode_snapshot(width, height, refresh)?;
        apply_paths_persisted(
            &paths,
            &modes,
            self.target
                .to_ascii_uppercase()
                .contains("DISPLAY#SMKD1CE#"),
        )
    }

    fn mode_snapshot(
        &self,
        width: u32,
        height: u32,
        refresh: u32,
    ) -> io::Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
        validate_session_mode(width, height, refresh)?;
        let (paths, mut modes) = query_raw()?;
        let owned = self
            .owned_key(&paths)?
            .ok_or_else(|| io::Error::other("an existing user display cannot be reconfigured"))?;
        ensure_forced_paths_preserved(&paths)?;
        let mut active: Vec<_> = paths.into_iter().filter(|p| p.flags & 1 != 0).collect();
        if let Some(owned_path) = active.iter().find(|path| key(path) == owned) {
            let shape = source_shape(owned_path, &modes);
            if active.iter().any(|other| {
                key(other).target != owned.target
                    && (key(other).source == owned.source
                        || shape.is_some() && source_shape(other, &modes) == shape)
            }) {
                return Err(io::Error::other(
                    "a cloned source cannot be resized independently",
                ));
            }
        }
        let path = active
            .iter_mut()
            .find(|p| key(p) == owned)
            .ok_or_else(|| io::Error::other("session display is no longer active"))?;
        if path.flags & 8 != 0 {
            return Err(io::Error::other(
                "virtual-mode-aware paths are not supported",
            ));
        }
        // SAFETY: QueryDisplayConfig without virtual-mode awareness uses modeInfoIdx.
        let index = unsafe { path.sourceInfo.Anonymous.modeInfoIdx } as usize;
        let mode = modes
            .get_mut(index)
            .filter(|mode| {
                mode.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
                    && mode.id == path.sourceInfo.id
                    && mode.adapterId.HighPart == path.sourceInfo.adapterId.HighPart
                    && mode.adapterId.LowPart == path.sourceInfo.adapterId.LowPart
            })
            .ok_or_else(|| io::Error::other("session source mode is unavailable"))?;
        mode.Anonymous.sourceMode.width = width.max(height);
        mode.Anonymous.sourceMode.height = width.min(height);
        // VDD's CreateTargetMode uses unblanked timings. Supplying the target explicitly
        // avoids Windows selecting an unsupported native portrait timing for a rotated source.
        let target_index = unsafe { path.targetInfo.Anonymous.modeInfoIdx } as usize;
        let target = modes
            .get_mut(target_index)
            .filter(|mode| {
                mode.infoType
                    == windows::Win32::Devices::Display::DISPLAYCONFIG_MODE_INFO_TYPE_TARGET
                    && mode.id == path.targetInfo.id
                    && mode.adapterId.HighPart == path.targetInfo.adapterId.HighPart
                    && mode.adapterId.LowPart == path.targetInfo.adapterId.LowPart
            })
            .ok_or_else(|| io::Error::other("session target mode is unavailable"))?;
        let (target_width, target_height) = if width < height {
            (height, width)
        } else {
            (width, height)
        };
        // SAFETY: the mode's infoType identifies its targetMode union member.
        let signal = unsafe { &mut target.Anonymous.targetMode.targetVideoSignalInfo };
        signal.activeSize.cx = target_width;
        signal.activeSize.cy = target_height;
        signal.totalSize = signal.activeSize;
        signal.vSyncFreq.Numerator = refresh;
        signal.vSyncFreq.Denominator = 1;
        signal.hSyncFreq.Numerator = refresh * target_height;
        signal.hSyncFreq.Denominator = 1;
        signal.pixelRate = u64::from(refresh) * u64::from(target_width) * u64::from(target_height);
        signal.scanLineOrdering =
            windows::Win32::Devices::Display::DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
        path.targetInfo.refreshRate.Numerator = refresh;
        path.targetInfo.refreshRate.Denominator = 1;
        path.targetInfo.rotation = if width < height {
            windows::Win32::Devices::Display::DISPLAYCONFIG_ROTATION_ROTATE90
        } else {
            windows::Win32::Devices::Display::DISPLAYCONFIG_ROTATION_IDENTITY
        };
        path.targetInfo.scanLineOrdering =
            windows::Win32::Devices::Display::DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
        let modes = compact_modes(&mut active, &modes)?;
        Ok((active, modes))
    }

    /// Activate a uniquely identified VDD path while preserving existing paths and modes.
    ///
    /// # Errors
    /// Returns an error if the path is ambiguous or Windows cannot safely apply it.
    pub fn activate() -> io::Result<Self> {
        let target = display_paths()?
            .into_iter()
            .find(|path| {
                path.available
                    && path
                        .target_device_path
                        .to_ascii_uppercase()
                        .contains("DISPLAY#MTT1337#")
            })
            .ok_or_else(|| io::Error::other("VDD monitor is not available"))?;
        Self::activate_for(&target.target_device_path)
    }

    /// Activates one exact VDD target, leaving other sessions' targets intact.
    ///
    /// # Errors
    /// Fails for a missing, non-VDD or ambiguous target or a rejected Windows layout.
    pub fn activate_for(device: &str) -> io::Result<Self> {
        Self::activate_inner(device, false)
    }

    /// Claims a `SudoVDA` target just created by this session, even if Windows
    /// automatically activated its remembered layout before the worker started.
    ///
    /// # Errors
    /// Fails for a missing or foreign target or a rejected Windows layout.
    pub fn activate_created_for(device: &str) -> io::Result<Self> {
        let display = Self::activate_inner(device, true)?;
        let _topology = TopologyLock::acquire()?;
        let (paths, modes) = query_raw()?;
        let mut active: Vec<_> = paths.into_iter().filter(|p| p.flags & 1 != 0).collect();
        let modes = compact_modes(&mut active, &modes)?;
        apply_paths_persisted(&active, &modes, true)?;
        Ok(display)
    }

    fn activate_inner(device: &str, created: bool) -> io::Result<Self> {
        let _topology = TopologyLock::acquire()?;
        let inventory = display_paths()?;
        let target = activation_candidate(&inventory, device)?;
        if created && !device.to_ascii_uppercase().contains("DISPLAY#SMKD1CE#") {
            return Err(io::Error::other(
                "only a newly created SudoVDA target can be claimed",
            ));
        }
        if target.active {
            return Ok(Self {
                target: device.to_owned(),
                owned: created.then(|| device.to_owned()),
            });
        }
        let expected = PathKey {
            source: (
                target.source_adapter.0,
                target.source_adapter.1,
                target.source_id,
            ),
            target: (
                target.target_adapter.0,
                target.target_adapter.1,
                target.target_id,
            ),
        };
        let (paths, mut modes) = query_raw()?;
        // Windows may auto-activate a newly arrived monitor between inventory
        // and this snapshot. Never replay the earlier inactive path over it.
        if paths
            .iter()
            .any(|p| p.flags & 1 != 0 && key(p).target == expected.target)
        {
            return Ok(Self {
                target: device.to_owned(),
                owned: created.then(|| device.to_owned()),
            });
        }
        ensure_forced_paths_preserved(&paths)?;
        let mut vdd = *paths
            .iter()
            .find(|p| {
                key(p) == expected && p.flags & 1 == 0 && p.targetInfo.targetAvailable.as_bool()
            })
            .ok_or_else(|| io::Error::other("VDD path changed during activation"))?;
        let mut active: Vec<_> = paths.iter().copied().filter(|p| p.flags & 1 != 0).collect();
        if active.is_empty() {
            return Err(io::Error::other("no active display path"));
        }
        vdd.flags |= 1;
        if vdd.flags & 8 == 0 {
            let monitors = crate::enumerate_monitors().map_err(io::Error::other)?;
            if let Some(rightmost) = monitors.iter().max_by_key(|monitor| monitor.rect.right) {
                let index = u32::try_from(modes.len()).map_err(io::Error::other)?;
                modes.push(DISPLAYCONFIG_MODE_INFO {
                    infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
                    id: vdd.sourceInfo.id,
                    adapterId: vdd.sourceInfo.adapterId,
                    Anonymous: DISPLAYCONFIG_MODE_INFO_0 {
                        sourceMode: DISPLAYCONFIG_SOURCE_MODE {
                            width: 1920,
                            height: 1080,
                            pixelFormat: DISPLAYCONFIG_PIXELFORMAT_32BPP,
                            position: POINTL {
                                x: rightmost.rect.right,
                                y: rightmost.rect.top,
                            },
                        },
                    },
                });
                vdd.sourceInfo.Anonymous.modeInfoIdx = index;
                let mut preferred = active.clone();
                preferred.push(vdd);
                // SAFETY: validation does not modify any screen or persist settings.
                let valid = unsafe {
                    SetDisplayConfig(
                        Some(&preferred),
                        Some(&modes),
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                    )
                };
                if valid != 0 {
                    vdd.sourceInfo.Anonymous.modeInfoIdx = u32::MAX;
                    modes.pop();
                }
            }
        }
        active.push(vdd);
        apply_paths(&active, &modes)?;
        Ok(Self {
            target: device.to_owned(),
            owned: Some(target.target_device_path.clone()),
        })
    }

    /// Returns the stable target identity used by capture and input.
    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }
}

fn compact_modes(
    paths: &mut [DISPLAYCONFIG_PATH_INFO],
    modes: &[DISPLAYCONFIG_MODE_INFO],
) -> io::Result<Vec<DISPLAYCONFIG_MODE_INFO>> {
    let mut compact = Vec::new();
    let mut indexes = std::collections::BTreeMap::new();
    for path in paths {
        if path.flags & 8 != 0 {
            return Err(io::Error::other(
                "virtual-mode-aware paths are not supported",
            ));
        }
        // SAFETY: these non-virtual-aware paths use the full modeInfoIdx fields.
        let mut pair = unsafe {
            [
                path.sourceInfo.Anonymous.modeInfoIdx,
                path.targetInfo.Anonymous.modeInfoIdx,
            ]
        };
        for index in &mut pair {
            if *index == u32::MAX {
                continue;
            }
            if let Some(mapped) = indexes.get(index) {
                *index = *mapped;
                continue;
            }
            let mode = *modes
                .get(*index as usize)
                .ok_or_else(|| io::Error::other("invalid display mode index"))?;
            let mapped = u32::try_from(compact.len()).map_err(io::Error::other)?;
            indexes.insert(*index, mapped);
            compact.push(mode);
            *index = mapped;
        }
        path.sourceInfo.Anonymous.modeInfoIdx = pair[0];
        path.targetInfo.Anonymous.modeInfoIdx = pair[1];
    }
    Ok(compact)
}

impl Drop for ActiveVdd {
    fn drop(&mut self) {
        if self.owned.is_none() {
            return;
        }
        let result = (|| {
            let _topology = TopologyLock::acquire()?;
            let (paths, modes) = query_raw()?;
            let Some(owned) = self.owned_key(&paths)? else {
                return Ok(());
            };
            ensure_forced_paths_preserved(&paths)?;
            let owned_path = paths
                .iter()
                .find(|p| p.flags & 1 != 0 && key(p).target == owned.target);
            let Some(owned_path) = owned_path else {
                return Ok(());
            };
            if owned_path.targetInfo.statusFlags & 8 != 0 {
                return Err(io::Error::other("VDD path is now path-persistent"));
            }
            let active: Vec<_> = paths
                .iter()
                .copied()
                .filter(|p| p.flags & 1 != 0 && key(p).target != owned.target)
                .collect();
            if active.is_empty() {
                return Err(io::Error::other("refusing to remove the last display"));
            }
            apply_paths_persisted(
                &active,
                &modes,
                self.target
                    .to_ascii_uppercase()
                    .contains("DISPLAY#SMKD1CE#"),
            )
        })();
        if let Err(error) = result {
            andromon_log::event!("andromon: could not detach virtual display: {error}");
        }
    }
}

/// Queries all possible paths without modifying the display configuration.
///
/// # Errors
/// Returns a Windows error when the display configuration cannot be read.
pub fn display_paths() -> io::Result<Vec<DisplayPath>> {
    for _ in 0..4 {
        let (mut path_count, mut mode_count) = (0, 0);
        // SAFETY: both output pointers refer to writable integers.
        let result = unsafe {
            GetDisplayConfigBufferSizes(QDC_ALL_PATHS, &raw mut path_count, &raw mut mode_count)
        };
        if result.0 != 0 {
            return Err(io::Error::from_raw_os_error(result.0.cast_signed()));
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        // SAFETY: vectors contain the capacity reported by the immediately preceding call.
        let result = unsafe {
            QueryDisplayConfig(
                QDC_ALL_PATHS,
                &raw mut path_count,
                paths.as_mut_ptr(),
                &raw mut mode_count,
                modes.as_mut_ptr(),
                None,
            )
        };
        if result.0 == 122 {
            continue;
        }
        if result.0 != 0 {
            return Err(io::Error::from_raw_os_error(result.0.cast_signed()));
        }
        paths.truncate(path_count as usize);
        return paths
            .into_iter()
            .map(|path| {
                let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
                target.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
                target.header.size = u32::try_from(size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>())
                    .map_err(|error| io::Error::other(error.to_string()))?;
                target.header.adapterId = path.targetInfo.adapterId;
                target.header.id = path.targetInfo.id;
                // SAFETY: the header starts a correctly sized target-name request.
                let status = unsafe { DisplayConfigGetDeviceInfo(&raw mut target.header) };
                if status != 0 {
                    return Err(io::Error::from_raw_os_error(status));
                }
                Ok(DisplayPath {
                    source_adapter: (
                        path.sourceInfo.adapterId.HighPart,
                        path.sourceInfo.adapterId.LowPart,
                    ),
                    source_id: path.sourceInfo.id,
                    target_adapter: (
                        path.targetInfo.adapterId.HighPart,
                        path.targetInfo.adapterId.LowPart,
                    ),
                    target_id: path.targetInfo.id,
                    active: path.flags & 1 != 0,
                    available: path.targetInfo.targetAvailable.as_bool(),
                    target_name: wide_string(&target.monitorFriendlyDeviceName),
                    target_device_path: wide_string(&target.monitorDevicePath),
                })
            })
            .collect();
    }
    Err(io::Error::other(
        "display configuration changed repeatedly during query",
    ))
}

#[cfg(test)]
mod tests {
    use windows::Win32::Devices::Display::{
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, GetDisplayConfigBufferSizes,
        QDC_ALL_PATHS, QueryDisplayConfig, SDC_USE_SUPPLIED_DISPLAY_CONFIG, SDC_VALIDATE,
        SetDisplayConfig,
    };

    #[test]
    #[ignore = "requires an interactive Windows graphics session"]
    fn prints_display_paths() {
        for path in super::display_paths().expect("query display paths") {
            println!("{path:?}");
        }
    }

    #[test]
    #[ignore = "temporarily activates and then detaches the installed VDD monitor"]
    fn activates_and_releases_vdd_while_preserving_other_paths() {
        let before: Vec<_> = super::display_paths()
            .expect("query paths")
            .into_iter()
            .filter(|p| p.active)
            .map(|p| (p.source_adapter, p.source_id, p.target_adapter, p.target_id))
            .collect();
        let guard = super::ActiveVdd::activate().expect("activate VDD");
        let during = super::display_paths().expect("query active VDD");
        assert!(during.iter().any(|p| {
            p.active
                && p.target_device_path
                    .to_ascii_uppercase()
                    .contains("DISPLAY#MTT1337#")
        }));
        for id in &before {
            assert!(during.iter().any(|p| p.active
                && (p.source_adapter, p.source_id, p.target_adapter, p.target_id) == *id));
        }
        drop(guard);
        let after: Vec<_> = super::display_paths()
            .expect("query restored paths")
            .into_iter()
            .filter(|p| p.active)
            .map(|p| (p.source_adapter, p.source_id, p.target_adapter, p.target_id))
            .collect();
        assert_eq!(before, after, "original active paths should be restored");
    }

    #[test]
    #[ignore = "repairs unused VDD targets; requires the host and its workers to be stopped"]
    fn reconcile_unused_vdd_preserves_physical_layout() {
        let before = crate::enumerate_monitors().unwrap();
        let (paths, modes) = super::query_raw().unwrap();
        let physical: Vec<_> = paths
            .iter()
            .filter(|path| path.flags & 1 != 0)
            .filter(|path| {
                !super::wide_string(&super::target_device(path).unwrap().monitorDevicePath)
                    .to_ascii_uppercase()
                    .contains("DISPLAY#MTT1337#")
            })
            .map(|path| (super::key(path), super::source_shape(path, &modes)))
            .collect();
        assert_ne!(physical.len(), 0);
        let removed = super::reconcile_vdd_targets(&[]).unwrap();
        let (after_paths, after_modes) = super::query_raw().unwrap();
        let after: Vec<_> = after_paths
            .iter()
            .filter(|path| path.flags & 1 != 0)
            .map(|path| (super::key(path), super::source_shape(path, &after_modes)))
            .collect();
        assert_eq!(
            physical, after,
            "physical path, resolution, position or clone state changed"
        );
        assert_eq!(super::reconcile_vdd_targets(&[]).unwrap(), 0);
        assert_ne!(crate::enumerate_monitors().unwrap().len(), 0);
        println!(
            "VDD_UNUSED_TARGETS_REMOVED={removed} PHYSICAL_LAYOUT_PRESERVED=true BEFORE_SOURCES={}",
            before.len()
        );
    }

    #[test]
    #[ignore = "cleanup for an interrupted local VDD test"]
    fn detach_test_vdd_after_interrupted_probe() {
        let paths = super::display_paths().expect("query paths");
        let active: Vec<_> = paths
            .iter()
            .filter(|p| {
                p.active
                    && p.target_device_path
                        .to_ascii_uppercase()
                        .contains("DISPLAY#MTT1337#")
            })
            .collect();
        if active.is_empty() {
            return;
        }
        for p in active {
            let guard = super::ActiveVdd {
                target: p.target_device_path.clone(),
                owned: Some(p.target_device_path.clone()),
            };
            drop(guard);
        }
        assert!(
            !super::display_paths()
                .expect("query paths")
                .iter()
                .any(|p| p.active
                    && p.target_device_path
                        .to_ascii_uppercase()
                        .contains("DISPLAY#MTT1337#"))
        );
    }

    #[test]
    #[ignore = "requires an installed VDD and interactive Windows session; validates only"]
    fn validates_adding_the_vdd_path_without_applying_it() {
        let paths = super::display_paths().expect("query paths");
        let vdd: Vec<_> = paths
            .iter()
            .filter(|path| {
                path.available
                    && !path.active
                    && path
                        .target_device_path
                        .to_ascii_uppercase()
                        .contains("DISPLAY#MTT1337#")
            })
            .collect();
        assert_eq!(vdd.len(), 1, "expected one available inactive VDD path");
        let (mut npaths, mut nmodes) = (0, 0);
        // SAFETY: all pointers refer to owned, properly sized buffers.
        assert_eq!(
            unsafe { GetDisplayConfigBufferSizes(QDC_ALL_PATHS, &raw mut npaths, &raw mut nmodes) }
                .0,
            0
        );
        let mut raw = vec![DISPLAYCONFIG_PATH_INFO::default(); npaths as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nmodes as usize];
        // SAFETY: buffers use the sizes Windows just reported.
        assert_eq!(
            unsafe {
                QueryDisplayConfig(
                    QDC_ALL_PATHS,
                    &raw mut npaths,
                    raw.as_mut_ptr(),
                    &raw mut nmodes,
                    modes.as_mut_ptr(),
                    None,
                )
            }
            .0,
            0
        );
        raw.truncate(npaths as usize);
        modes.truncate(nmodes as usize);
        let target = vdd[0];
        let mut add = *raw
            .iter()
            .find(|p| {
                p.sourceInfo.adapterId.HighPart == target.source_adapter.0
                    && p.sourceInfo.adapterId.LowPart == target.source_adapter.1
                    && p.sourceInfo.id == target.source_id
                    && p.targetInfo.adapterId.HighPart == target.target_adapter.0
                    && p.targetInfo.adapterId.LowPart == target.target_adapter.1
                    && p.targetInfo.id == target.target_id
            })
            .expect("VDD path remains present");
        raw.retain(|p| p.flags & 1 != 0);
        add.flags |= 1;
        raw.push(add);
        // SAFETY: SDC_VALIDATE explicitly tests the supplied paths without applying them.
        let result = unsafe {
            SetDisplayConfig(
                Some(&raw),
                Some(&modes),
                SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
            )
        };
        println!("validate_result={result}");
        assert_eq!(result, 0, "Windows could not validate the proposed path");
    }

    #[test]
    #[ignore = "validates a 1080p VDD path without changing the desktop"]
    fn validates_1080p_vdd_without_applying_it() {
        use windows::Win32::{
            Devices::Display::{
                DISPLAYCONFIG_MODE_INFO_0, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
                DISPLAYCONFIG_PIXELFORMAT_32BPP, DISPLAYCONFIG_SOURCE_MODE,
            },
            Foundation::POINTL,
        };
        let inventory = super::display_paths().unwrap();
        let vdd: Vec<_> = inventory
            .iter()
            .filter(|p| {
                p.available
                    && !p.active
                    && p.target_device_path
                        .to_ascii_uppercase()
                        .contains("DISPLAY#MTT1337#")
            })
            .collect();
        assert_eq!(vdd.len(), 1);
        let candidate = vdd[0];
        let (paths, mut modes) = super::query_raw().unwrap();
        let mut path = *paths
            .iter()
            .find(|p| {
                super::key(p).source
                    == (
                        candidate.source_adapter.0,
                        candidate.source_adapter.1,
                        candidate.source_id,
                    )
                    && super::key(p).target
                        == (
                            candidate.target_adapter.0,
                            candidate.target_adapter.1,
                            candidate.target_id,
                        )
            })
            .unwrap();
        assert_eq!(
            path.flags & 8,
            0,
            "virtual-aware paths need different mode indices"
        );
        let right = crate::enumerate_monitors()
            .unwrap()
            .iter()
            .map(|m| m.rect.right)
            .max()
            .unwrap();
        let index = u32::try_from(modes.len()).unwrap();
        modes.push(DISPLAYCONFIG_MODE_INFO {
            infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
            id: path.sourceInfo.id,
            adapterId: path.sourceInfo.adapterId,
            Anonymous: DISPLAYCONFIG_MODE_INFO_0 {
                sourceMode: DISPLAYCONFIG_SOURCE_MODE {
                    width: 1920,
                    height: 1080,
                    pixelFormat: DISPLAYCONFIG_PIXELFORMAT_32BPP,
                    position: POINTL { x: right, y: 0 },
                },
            },
        });
        path.sourceInfo.Anonymous.modeInfoIdx = index;
        path.flags |= 1;
        let mut active: Vec<_> = paths.into_iter().filter(|p| p.flags & 1 != 0).collect();
        active.push(path);
        // SAFETY: this validates the supplied configuration without applying it.
        let result = unsafe {
            SetDisplayConfig(
                Some(&active),
                Some(&modes),
                SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
            )
        };
        println!("validate_1080p={result}");
        assert_eq!(result, 0);
    }
}

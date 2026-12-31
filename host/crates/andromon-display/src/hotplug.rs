//! Per-monitor `SudoVDA` IOCTL transport. No adapter restarts or count changes.
#![allow(unsafe_code)]

use std::{
    io,
    mem::size_of,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Devices::DeviceAndDriverInstallation::{
            DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
            SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList,
            SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
        },
        Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0},
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::{
            IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED},
            Threading::{CreateEventW, WaitForSingleObject},
        },
    },
    core::{GUID, PCWSTR},
};

static INTERFACE: GUID = GUID::from_u128(0xe5bcc234_1e0c_418a_a0d4_ef8b7501414d);
const ADD: u32 = 0x0022_2000;
const REMOVE: u32 = 0x0022_2004;
const PING: u32 = 0x0022_2220;
const VERSION: u32 = 0x0022_23fc;
const TIMEOUT: Duration = Duration::from_secs(2);

struct Device(HANDLE);
// SAFETY: kernel handles support concurrent overlapped requests; every request
// has its own event, buffer and OVERLAPPED. The last Arc closes the handle.
unsafe impl Send for Device {}
unsafe impl Sync for Device {}
impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

trait Control: Send + Sync {
    fn request(&self, code: u32, input: &[u8], output: &mut [u8]) -> io::Result<usize>;
}

impl Device {
    fn open() -> io::Result<Self> {
        // SAFETY: the interface GUID is fixed and structures use Windows sizes.
        unsafe {
            let set = SetupDiGetClassDevsW(
                Some(&raw const INTERFACE),
                PCWSTR::null(),
                None,
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            )
            .map_err(io::Error::other)?;
            let result = (|| {
                let mut interface = SP_DEVICE_INTERFACE_DATA {
                    cbSize: u32::try_from(size_of::<SP_DEVICE_INTERFACE_DATA>())
                        .map_err(io::Error::other)?,
                    ..Default::default()
                };
                SetupDiEnumDeviceInterfaces(set, None, &raw const INTERFACE, 0, &raw mut interface)
                    .map_err(io::Error::other)?;
                let mut required = 0;
                let _ = SetupDiGetDeviceInterfaceDetailW(
                    set,
                    &raw const interface,
                    None,
                    0,
                    Some(&raw mut required),
                    None,
                );
                if !(8..=65536).contains(&required) {
                    return Err(io::Error::other("invalid SudoVDA interface length"));
                }
                // u64 storage provides the native structure's required alignment.
                let mut storage = vec![0_u64; (required as usize).div_ceil(8)];
                let detail = storage
                    .as_mut_ptr()
                    .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
                (*detail).cbSize = u32::try_from(size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>())
                    .map_err(io::Error::other)?;
                SetupDiGetDeviceInterfaceDetailW(
                    set,
                    &raw const interface,
                    Some(detail),
                    required,
                    None,
                    None,
                )
                .map_err(io::Error::other)?;
                let path = PCWSTR((*detail).DevicePath.as_ptr());
                CreateFileW(
                    path,
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    None,
                )
                .map(Self)
                .map_err(io::Error::other)
            })();
            let _ = SetupDiDestroyDeviceInfoList(set);
            result
        }
    }
}
impl Control for Device {
    fn request(&self, code: u32, input: &[u8], output: &mut [u8]) -> io::Result<usize> {
        // SAFETY: owned event, buffer and operation stay alive through cancellation.
        unsafe {
            let event =
                Device(CreateEventW(None, true, false, PCWSTR::null()).map_err(io::Error::other)?);
            let mut operation = OVERLAPPED {
                hEvent: event.0,
                ..Default::default()
            };
            let mut transferred = 0;
            let started = DeviceIoControl(
                self.0,
                code,
                (!input.is_empty()).then_some(input.as_ptr().cast()),
                u32::try_from(input.len()).map_err(io::Error::other)?,
                (!output.is_empty()).then_some(output.as_mut_ptr().cast()),
                u32::try_from(output.len()).map_err(io::Error::other)?,
                Some(&raw mut transferred),
                Some(&raw mut operation),
            );
            if let Err(error) = started {
                if error.code().0.cast_unsigned() != 0x8007_03e5 {
                    return Err(io::Error::other(error));
                }
                if WaitForSingleObject(
                    event.0,
                    u32::try_from(TIMEOUT.as_millis()).map_err(io::Error::other)?,
                ) != WAIT_OBJECT_0
                {
                    let _ = CancelIoEx(self.0, Some(&raw const operation));
                    let _ = GetOverlappedResult(
                        self.0,
                        &raw const operation,
                        &raw mut transferred,
                        true,
                    );
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "SudoVDA request timed out",
                    ));
                }
                GetOverlappedResult(self.0, &raw const operation, &raw mut transferred, false)
                    .map_err(io::Error::other)?;
            }
            if transferred as usize > output.len() {
                return Err(io::Error::other("invalid SudoVDA response size"));
            }
            Ok(transferred as usize)
        }
    }
}

/// One host-owned connection, with an independent keepalive for crash cleanup.
pub struct HotplugDriver {
    device: Arc<dyn Control>,
    stop: Mutex<Option<mpsc::Sender<()>>>,
    watchdog: Mutex<Option<thread::JoinHandle<()>>>,
    manage_topology: bool,
}
impl HotplugDriver {
    /// Checks the control protocol without starting a keepalive or adding a monitor.
    #[must_use]
    pub fn is_available() -> bool {
        let Ok(device) = Device::open() else {
            return false;
        };
        let mut version = [0; 4];
        matches!(device.request(VERSION, &[], &mut version), Ok(4))
            && version[0] == 0
            && version[1] >= 2
    }
    /// Opens and validates the control interface without creating a monitor.
    ///
    /// # Errors
    /// Returns device, protocol, transport or keepalive-thread creation errors.
    pub fn connect() -> io::Result<Arc<Self>> {
        let device: Arc<dyn Control> = Arc::new(Device::open()?);
        let mut version = [0; 4];
        if device.request(VERSION, &[], &mut version)? != 4 || version[0] != 0 || version[1] < 2 {
            return Err(io::Error::other("incompatible SudoVDA protocol"));
        }
        let (stop, receiver) = mpsc::channel();
        let ping_device = Arc::clone(&device);
        let watchdog = thread::Builder::new()
            .name("andromon-vdd-keepalive".into())
            .spawn(move || {
                while matches!(
                    receiver.recv_timeout(Duration::from_millis(500)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    if let Err(error) = ping_device.request(PING, &[], &mut []) {
                        andromon_log::event!("andromon: VDD keepalive failed: {error}");
                    }
                }
            })?;
        Ok(Arc::new(Self {
            device,
            stop: Mutex::new(Some(stop)),
            watchdog: Mutex::new(Some(watchdog)),
            manage_topology: true,
        }))
    }

    /// Adds exactly one monitor and resolves only the adapter/target returned by its IOCTL.
    ///
    /// # Errors
    /// Returns invalid mode, driver response or monitor-arrival errors. A failed
    /// arrival removes the monitor allocated by this operation.
    pub fn add(
        self: &Arc<Self>,
        identity: GUID,
        width: u32,
        height: u32,
        refresh: u32,
    ) -> io::Result<HotplugMonitor> {
        let topology = crate::topology::HotplugTopology::capture("")?;
        let result = self.add_with_lookup(identity, width, height, refresh, wait_for_target);
        if let Err(error) = topology.restore() {
            drop(result);
            let _ = topology.restore();
            return Err(error);
        }
        result
    }
    fn add_with_lookup(
        self: &Arc<Self>,
        identity: GUID,
        width: u32,
        height: u32,
        refresh: u32,
        lookup: impl FnOnce((i32, u32), u32) -> io::Result<String>,
    ) -> io::Result<HotplugMonitor> {
        let params = add_parameters(identity, width, height, refresh)?;
        // Also roll back timeouts or malformed acknowledgements: the driver may
        // already have created the object even when the response is rejected.
        let mut monitor = HotplugMonitor {
            driver: Arc::clone(self),
            identity,
            target: String::new(),
        };
        let mut output = [0; 12];
        if self.device.request(ADD, &params, &mut output)? != output.len() {
            return Err(io::Error::other("incomplete VDD monitor response"));
        }
        let adapter_low = u32::from_le_bytes(output[0..4].try_into().map_err(io::Error::other)?);
        let adapter_high = i32::from_le_bytes(output[4..8].try_into().map_err(io::Error::other)?);
        let target_id = u32::from_le_bytes(output[8..12].try_into().map_err(io::Error::other)?);
        monitor.target = lookup((adapter_high, adapter_low), target_id)?;
        Ok(monitor)
    }
}
fn wait_for_target(adapter: (i32, u32), target_id: u32) -> io::Result<String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(paths) = crate::display_paths()
            && let Some(path) = paths.into_iter().find(|p| {
                p.available
                    && p.target_adapter == adapter
                    && p.target_id == target_id
                    && crate::is_managed_monitor(&p.target_device_path, &p.target_name)
            })
        {
            return Ok(path.target_device_path);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "new VDD monitor did not arrive",
            ));
        }
        thread::sleep(Duration::from_millis(25));
    }
}
impl Drop for HotplugDriver {
    fn drop(&mut self) {
        if let Ok(stop) = self.stop.get_mut()
            && let Some(stop) = stop.take()
        {
            let _ = stop.send(());
        }
        if let Ok(worker) = self.watchdog.get_mut()
            && let Some(worker) = worker.take()
        {
            let _ = worker.join();
        }
    }
}

/// Removing this lease never changes any other monitor or adapter.
pub struct HotplugMonitor {
    driver: Arc<HotplugDriver>,
    identity: GUID,
    target: String,
}
impl HotplugMonitor {
    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }

    /// Recreates only this monitor with a new preferred mode.
    ///
    /// # Errors
    /// Returns removal, arrival or driver errors; other GUIDs are never removed.
    pub fn replace_mode(self, width: u32, height: u32, refresh: u32) -> io::Result<Self> {
        crate::validate_session_mode(width, height, refresh)?;
        let driver = Arc::clone(&self.driver);
        let identity = self.identity;
        let previous = self.target.clone();
        drop(self);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let present = crate::display_paths()?
                .iter()
                .any(|p| p.available && p.target_device_path.eq_ignore_ascii_case(&previous));
            if !present {
                break;
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "previous monitor did not depart",
                ));
            }
            thread::sleep(Duration::from_millis(25));
        }
        driver.add(identity, width.max(height), width.min(height), refresh)
    }
}
impl Drop for HotplugMonitor {
    fn drop(&mut self) {
        let topology = self
            .driver
            .manage_topology
            .then(|| crate::topology::HotplugTopology::capture(&self.target))
            .transpose();
        if let Err(error) = self
            .driver
            .device
            .request(REMOVE, &guid_bytes(self.identity), &mut [])
        {
            andromon_log::event!("andromon: VDD monitor removal failed: {error}");
        }
        match topology {
            Ok(Some(topology)) => {
                if let Err(error) = topology.restore() {
                    andromon_log::event!("andromon: peer display restoration failed: {error}");
                }
            }
            Err(error) => andromon_log::event!("andromon: peer display snapshot failed: {error}"),
            Ok(None) => {}
        }
    }
}

fn guid_bytes(guid: GUID) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes[..4].copy_from_slice(&guid.data1.to_le_bytes());
    bytes[4..6].copy_from_slice(&guid.data2.to_le_bytes());
    bytes[6..8].copy_from_slice(&guid.data3.to_le_bytes());
    bytes[8..].copy_from_slice(&guid.data4);
    bytes
}
fn add_parameters(identity: GUID, width: u32, height: u32, refresh: u32) -> io::Result<[u8; 56]> {
    if !(64..=8192).contains(&width)
        || !(64..=8192).contains(&height)
        || u64::from(width) * u64::from(height) > 33_554_432
        || !(1..=240).contains(&refresh)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsupported virtual monitor mode",
        ));
    }
    let mut result = [0; 56];
    result[..4].copy_from_slice(&width.to_le_bytes());
    result[4..8].copy_from_slice(&height.to_le_bytes());
    result[8..12].copy_from_slice(&refresh.to_le_bytes());
    result[12..28].copy_from_slice(&guid_bytes(identity));
    result[28..36].copy_from_slice(b"Andromon");
    result[42..50].copy_from_slice(b"Andromon");
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ioctl_abi_matches_driver_header() {
        assert_eq!(ADD, (0x22 << 16) | (0x800 << 2));
        assert_eq!(REMOVE, (0x22 << 16) | (0x801 << 2));
        assert_eq!(PING, (0x22 << 16) | (0x888 << 2));
        assert_eq!(VERSION, (0x22 << 16) | (0x8ff << 2));
        let id = GUID::from_u128(0x12345678_90ab_cdef_1122_334455667788);
        let params = add_parameters(id, 1280, 800, 60).unwrap();
        assert_eq!(
            &params[12..28],
            &[
                0x78, 0x56, 0x34, 0x12, 0xab, 0x90, 0xef, 0xcd, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66,
                0x77, 0x88
            ]
        );
        assert_eq!(params[41], 0);
        assert_eq!(params[55], 0);
        assert!(add_parameters(id, 0, 800, 60).is_err());
        assert!(add_parameters(id, 8192, 8192, 60).is_err());
    }

    #[derive(Default)]
    struct Fake {
        monitors: Mutex<std::collections::BTreeSet<[u8; 16]>>,
        bad_ack: std::sync::atomic::AtomicBool,
    }
    impl Control for Fake {
        fn request(&self, code: u32, input: &[u8], output: &mut [u8]) -> io::Result<usize> {
            let mut active = self.monitors.lock().unwrap();
            match code {
                ADD => {
                    active.insert(input[12..28].try_into().unwrap());
                    output.fill(0);
                    Ok(if self.bad_ack.load(std::sync::atomic::Ordering::Relaxed) {
                        0
                    } else {
                        12
                    })
                }
                REMOVE => {
                    let id: [u8; 16] = input.try_into().unwrap();
                    active.remove(&id);
                    Ok(0)
                }
                _ => panic!("unexpected driver request"),
            }
        }
    }
    fn fake_driver(fake: Arc<Fake>) -> Arc<HotplugDriver> {
        Arc::new(HotplugDriver {
            device: fake,
            stop: Mutex::new(None),
            watchdog: Mutex::new(None),
            manage_topology: false,
        })
    }
    #[test]
    fn removing_one_monitor_preserves_another_and_returns_to_zero() {
        let transport = Arc::new(Fake::default());
        let driver = fake_driver(Arc::clone(&transport));
        assert!(transport.monitors.lock().unwrap().is_empty());
        let a = driver
            .add_with_lookup(GUID::from_u128(1), 1280, 800, 60, |_, _| Ok("a".into()))
            .unwrap();
        let b = driver
            .add_with_lookup(GUID::from_u128(2), 1280, 800, 60, |_, _| Ok("b".into()))
            .unwrap();
        assert_eq!(transport.monitors.lock().unwrap().len(), 2);
        drop(a);
        assert_eq!(
            *transport.monitors.lock().unwrap(),
            std::collections::BTreeSet::from([guid_bytes(GUID::from_u128(2))])
        );
        assert_eq!(b.target(), "b");
        drop(b);
        assert!(transport.monitors.lock().unwrap().is_empty());
    }
    #[test]
    fn malformed_ack_and_failed_arrival_roll_back_only_the_new_monitor() {
        let transport = Arc::new(Fake::default());
        let driver = fake_driver(Arc::clone(&transport));
        let existing = driver
            .add_with_lookup(GUID::from_u128(1), 1280, 800, 60, |_, _| {
                Ok("existing".into())
            })
            .unwrap();
        transport
            .bad_ack
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(
            driver
                .add_with_lookup(GUID::from_u128(2), 1280, 800, 60, |_, _| Ok("bad".into()))
                .is_err()
        );
        transport
            .bad_ack
            .store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(
            driver
                .add_with_lookup(GUID::from_u128(3), 1280, 800, 60, |_, _| Err(
                    io::Error::other("not found")
                ))
                .is_err()
        );
        assert_eq!(
            *transport.monitors.lock().unwrap(),
            std::collections::BTreeSet::from([guid_bytes(GUID::from_u128(1))])
        );
        drop(existing);
        assert!(transport.monitors.lock().unwrap().is_empty());
    }

    #[test]
    fn managed_monitor_detection_does_not_claim_foreign_sudovda_displays() {
        assert!(crate::is_managed_monitor(
            r"\\?\DISPLAY#SMKD1CE#owned",
            "Andromon"
        ));
        assert!(!crate::is_managed_monitor(
            r"\\?\DISPLAY#SMKD1CE#foreign",
            "Apollo"
        ));
        assert!(!crate::is_managed_monitor(
            r"\\?\DISPLAY#HPN1234#physical",
            "Andromon"
        ));
    }

    #[test]
    #[ignore = "requires approved SudoVDA installation, closed host and no existing Andromon displays; temporarily adds two monitors"]
    fn native_zero_one_two_one_zero_preserves_other_targets() {
        let owned = || {
            crate::display_paths()
                .unwrap()
                .into_iter()
                .filter(|p| {
                    p.available && crate::is_managed_monitor(&p.target_device_path, &p.target_name)
                })
                .map(|p| p.target_device_path)
                .collect::<std::collections::BTreeSet<_>>()
        };
        assert!(
            owned().is_empty(),
            "close the host and migrate the old reserved VDD before this test"
        );
        let before = crate::enumerate_monitors().unwrap();
        let driver = HotplugDriver::connect().unwrap();
        assert!(
            owned().is_empty(),
            "opening the driver must not create a screen"
        );
        let a = driver
            .add(
                GUID::from_u128(0xa6d00000_0000_0000_0000_000000000001),
                1280,
                800,
                60,
            )
            .unwrap();
        let mut a_screen = crate::ActiveVdd::activate_created_for(a.target()).unwrap();
        a_screen.set_mode(1280, 800, 60).unwrap();
        assert_eq!(owned().len(), 1);
        let b = driver
            .add(
                GUID::from_u128(0xa6d00000_0000_0000_0000_000000000002),
                1280,
                800,
                60,
            )
            .unwrap();
        let b_screen = crate::ActiveVdd::activate_created_for(b.target()).unwrap();
        assert_eq!(owned().len(), 2);
        let b_target = b.target().to_owned();
        drop(a_screen);
        drop(a);
        let deadline = Instant::now() + Duration::from_secs(5);
        while owned().len() != 1 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(
            owned(),
            std::collections::BTreeSet::from([b_target.clone()])
        );
        assert!(
            crate::session_source_for(&b_target).is_ok(),
            "the other capture source must stay available"
        );
        drop(b_screen);
        drop(b);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !owned().is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(25));
        }
        assert!(owned().is_empty());
        // CCD departure precedes the GDI monitor inventory notification.
        let deadline = Instant::now() + Duration::from_secs(5);
        while crate::enumerate_monitors().unwrap() != before && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(crate::enumerate_monitors().unwrap(), before);
        println!("HOTPLUG_0_1_2_1_0_AND_OTHER_TARGET_PRESERVED=passed");
    }
}

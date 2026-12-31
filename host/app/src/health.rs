//! Live, read-only host readiness. Saved USB setup is never treated as a live adapter.
#![allow(unsafe_code)]

use std::{io, net::Ipv4Addr};
use windows::Win32::{
    Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR},
    NetworkManagement::{
        IpHelper::{
            GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
            GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
        },
        Ndis::IfOperStatusUp,
    },
    Networking::WinSock::{AF_INET, SOCKADDR_IN},
};

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub on_demand: bool,
    pub driver_available: bool,
    pub driver_installed: bool,
    pub active_displays: usize,
    pub available_displays: usize,
    pub usb: Vec<Ipv4Addr>,
    pub lan: Vec<Ipv4Addr>,
    pub network_error: Option<String>,
}

pub fn addresses() -> io::Result<(Vec<Ipv4Addr>, Vec<Ipv4Addr>)> {
    // Use aligned storage because the API returns linked structures in the buffer.
    let mut buffer = vec![0_u64; 2048];
    for _ in 0..3 {
        let mut size = u32::try_from(buffer.len() * 8).map_err(io::Error::other)?;
        let head = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: head has eight-byte alignment and size writable bytes. The buffer
        // stays alive while every API-provided pointer is traversed below.
        unsafe {
            let result = GetAdaptersAddresses(
                u32::from(AF_INET.0),
                GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
                None,
                Some(head),
                &raw mut size,
            );
            if result == ERROR_BUFFER_OVERFLOW.0 {
                buffer.resize(
                    usize::try_from(size).map_err(io::Error::other)?.div_ceil(8),
                    0,
                );
                continue;
            }
            if result != NO_ERROR.0 {
                return Err(io::Error::from_raw_os_error(result.cast_signed()));
            }
            let mut usb = Vec::new();
            let mut lan = Vec::new();
            let mut adapter = head;
            while let Some(item) = adapter.as_ref() {
                adapter = item.Next;
                if item.OperStatus != IfOperStatusUp {
                    continue;
                }
                let description = item
                    .Description
                    .to_string()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let is_usb = description.contains("rndis")
                    || description.contains("remote ndis")
                    || description.contains("usb ethernet")
                    || description.contains("usb ncm");
                // Skip VPN, Hyper-V, Bluetooth and other software interfaces.
                if !is_usb
                    && (item.IfType != 6 && item.IfType != 71
                        || ["virtual", "hyper-v", "wintun", "vpn", "bluetooth", "tap-"]
                            .iter()
                            .any(|v| description.contains(v)))
                {
                    continue;
                }
                let mut unicast = item.FirstUnicastAddress;
                while let Some(value) = unicast.as_ref() {
                    unicast = value.Next;
                    let socket = value.Address.lpSockaddr;
                    if socket.is_null() || (*socket).sa_family != AF_INET {
                        continue;
                    }
                    // GetAdaptersAddresses places SOCKADDR_IN at a naturally aligned address.
                    #[allow(clippy::cast_ptr_alignment)]
                    let socket = &*socket.cast::<SOCKADDR_IN>();
                    let ip = Ipv4Addr::from(socket.sin_addr.S_un.S_addr.to_ne_bytes());
                    if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() {
                        continue;
                    }
                    if is_usb {
                        usb.push(ip);
                    } else {
                        lan.push(ip);
                    }
                }
            }
            usb.sort_unstable();
            usb.dedup();
            lan.sort_unstable();
            lan.dedup();
            return Ok((usb, lan));
        }
    }
    Err(io::Error::other("network adapters kept changing"))
}

fn driver_installed() -> bool {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        DIGCF_PRESENT, SP_DEVINFO_DATA, SPDRP_HARDWAREID, SetupDiDestroyDeviceInfoList,
        SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceRegistryPropertyW,
    };
    // GUID_DEVCLASS_DISPLAY from devguid.h.
    let display = windows::core::GUID::from_u128(0x4d36e968_e325_11ce_bfc1_08002be10318);
    // SAFETY: the device set is owned here, each initialized output buffer has a known size.
    unsafe {
        let Ok(set) = SetupDiGetClassDevsW(Some(&raw const display), None, None, DIGCF_PRESENT)
        else {
            return false;
        };
        let mut found = false;
        for index in 0..256 {
            let mut item = SP_DEVINFO_DATA {
                cbSize: u32::try_from(std::mem::size_of::<SP_DEVINFO_DATA>()).unwrap(),
                ..Default::default()
            };
            if SetupDiEnumDeviceInfo(set, index, &raw mut item).is_err() {
                break;
            }
            let mut buffer = [0_u8; 2048];
            if SetupDiGetDeviceRegistryPropertyW(
                set,
                &raw mut item,
                SPDRP_HARDWAREID,
                None,
                Some(&mut buffer),
                None,
            )
            .is_ok()
            {
                let words: Vec<_> = buffer
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|v| u16::from_le_bytes([v[0], v[1]]))
                    .collect();
                let id = String::from_utf16_lossy(&words).to_ascii_lowercase();
                if id.contains("mttvdd")
                    || id.contains("virtualdisplaydriver")
                    || id.contains("sudomaker\\sudovda")
                {
                    found = true;
                    break;
                }
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
        found
    }
}

pub async fn snapshot() -> Snapshot {
    let on_demand = andromon_display::HotplugDriver::is_available();
    let driver_available = andromon_display::VddClient::default().is_available().await;
    let paths = andromon_display::display_paths().unwrap_or_default();
    let virtual_paths: Vec<_> = paths
        .iter()
        .filter(|path| {
            andromon_display::is_managed_monitor(&path.target_device_path, &path.target_name)
        })
        .collect();
    let mut value = Snapshot {
        on_demand,
        driver_available,
        driver_installed: driver_available || !virtual_paths.is_empty() || driver_installed(),
        active_displays: virtual_paths
            .iter()
            .filter(|path| path.active)
            .map(|path| &path.target_device_path)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        available_displays: virtual_paths
            .iter()
            .filter(|path| path.available)
            .map(|path| &path.target_device_path)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        ..Default::default()
    };
    match addresses() {
        Ok((usb, lan)) => {
            value.usb = usb;
            value.lan = lan;
        }
        Err(error) => value.network_error = Some(error.to_string()),
    }
    value
}

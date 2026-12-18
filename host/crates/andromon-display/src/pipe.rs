//! The driver's immediate disconnect requires a kernel-pending read before write.
#![allow(unsafe_code)]

use super::DisplayError;
use std::{
    io,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0},
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_MODE, OPEN_EXISTING, ReadFile,
            SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
        },
        System::{
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
            Threading::{CreateEventW, WaitForSingleObject},
        },
    },
    core::PCWSTR,
};

struct OwnedHandle(HANDLE);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns each valid handle exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn failure(stage: &'static str) -> DisplayError {
    DisplayError::PipeIo {
        stage,
        error: io::Error::last_os_error(),
    }
}

pub(super) fn pipe_exchange(
    path: &str,
    request: &[u8],
    limit: Duration,
) -> Result<String, DisplayError> {
    let path: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    // SAFETY: the path is terminated and the returned handle is owned below.
    let file = OwnedHandle(
        unsafe {
            CreateFileW(
                PCWSTR(path.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_IDENTIFICATION | SECURITY_SQOS_PRESENT,
                None,
            )
        }
        .map_err(|_| failure("open"))?,
    );
    // SAFETY: unnamed events are owned by their wrappers.
    let read_event = OwnedHandle(
        unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
            .map_err(|_| failure("read event"))?,
    );
    let write_event = OwnedHandle(
        unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
            .map_err(|_| failure("write event"))?,
    );
    let mut read = OVERLAPPED {
        hEvent: read_event.0,
        ..Default::default()
    };
    let mut write = OVERLAPPED {
        hEvent: write_event.0,
        ..Default::default()
    };
    let mut buffer = vec![0u8; 65536];
    let mut read_pending = false;
    let mut write_pending = false;
    let deadline = Instant::now() + limit;
    let result = (|| {
        // SAFETY: buffers and OVERLAPPED structures remain alive until completion/cancellation below.
        let started = unsafe { ReadFile(file.0, Some(&mut buffer), None, Some(&raw mut read)) };
        if started.is_err() {
            if io::Error::last_os_error().raw_os_error() != Some(997) {
                return Err(failure("read"));
            }
            read_pending = true;
        }
        // SAFETY: the request buffer and write operation live until completion/cancellation.
        let started = unsafe { WriteFile(file.0, Some(request), None, Some(&raw mut write)) };
        if started.is_err() {
            if io::Error::last_os_error().raw_os_error() != Some(997) {
                return Err(failure("write"));
            }
            write_pending = true;
        }
        let wait = |event: HANDLE| {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let millis = u32::try_from(remaining.as_millis())
                .unwrap_or(u32::MAX - 1)
                .max(1);
            // SAFETY: the event stays open throughout the wait.
            if unsafe { WaitForSingleObject(event, millis) } == WAIT_OBJECT_0 {
                Ok(())
            } else {
                Err(DisplayError::Timeout(limit))
            }
        };
        if write_pending {
            wait(write_event.0)?;
        }
        let mut written = 0;
        // SAFETY: completion is signaled and the operation remains allocated.
        unsafe { GetOverlappedResult(file.0, &raw const write, &raw mut written, false) }
            .map_err(|_| failure("write result"))?;
        write_pending = false;
        if written as usize != request.len() {
            return Err(DisplayError::PipeIo {
                stage: "write",
                error: io::Error::new(io::ErrorKind::WriteZero, "short pipe write"),
            });
        }
        if read_pending {
            wait(read_event.0)?;
        }
        let mut received = 0;
        // SAFETY: completion is signaled and the buffer still exists.
        unsafe { GetOverlappedResult(file.0, &raw const read, &raw mut received, false) }
            .map_err(|_| failure("read result"))?;
        read_pending = false;
        String::from_utf8(buffer[..received as usize].to_vec())
            .map_err(DisplayError::InvalidResponse)
    })();
    // Cancel and drain pending operations before their buffers and OVERLAPPEDs are dropped.
    for (pending, operation) in [(read_pending, &read), (write_pending, &write)] {
        if pending {
            let mut transferred = 0;
            // SAFETY: the handle and operation are still valid; waiting prevents use-after-free.
            unsafe {
                let _ = CancelIoEx(file.0, Some(operation));
                let _ = GetOverlappedResult(file.0, operation, &raw mut transferred, true);
            }
        }
    }
    result
}

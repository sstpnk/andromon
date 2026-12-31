# On-demand virtual displays: SudoVDA

Included in [release 0.1.1](releases/0.1.1.md). Native acceptance and the Lenovo
Android 6 image/input/reconnect checks passed. Fresh-Windows installation and
initial publisher-trust testing were removed from scope by the user; this
coverage is not claimed. No VM was created or started for acceptance.

## Driver and sources

MttVDD 26.12.3 clamps zero monitors to one and restarts the adapter when its
monitor count changes. The new SudoVDA backend instead sends one
`IOCTL_ADD_VIRTUAL_DISPLAY` per stable monitor GUID and a matching
`IOCTL_REMOVE_VIRTUAL_DISPLAY` when its session is released. Opening or probing
the driver creates no monitor. Runtime capacity is four concurrent sessions.

- [SudoVDA source and licensing](https://github.com/SudoMaker/SudoVDA/tree/a4b09fa2aa731a964d0cb5d139cb1e6240e4da12)
- [Public control ABI](https://github.com/SudoMaker/SudoVDA/blob/a4b09fa2aa731a964d0cb5d139cb1e6240e4da12/Common/Include/sudovda-ioctl.h)
- [Official Apollo 0.4.6 binary package](https://github.com/ClassicOldSong/Apollo/releases/tag/v0.4.6)
- [Microsoft IddCx monitor departure](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/iddcx/nf-iddcx-iddcxmonitordeparture)

The unmodified **SudoVDA 1.10.9.289** INF/DLL/CAT/CER files are extracted as data
from the pinned official package. Apollo itself, its installer and its batch
files are not executed, and no Apollo application source is copied into Andromon.
The source revision documents the ABI; a bit-for-bit source-to-binary rebuild of
the upstream DLL is not claimed. `tools/fetch-hotplug-vdd.ps1` and
`tools/install-hotplug-vdd.ps1` pin the package and component hashes.

## Host lifecycle

- A stable client identifier produces a stable monitor GUID. The returned adapter
  LUID and target ID resolve that monitor's exact Windows display path.
- Each session worker owns its monitor lease. Capture/input cleanup is
  acknowledged before the final remove command. Failed arrival/acknowledgement
  also releases the new GUID without removing another monitor.
- A dedicated keepalive services the driver watchdog. Forced-termination tests
  verified worker/input cleanup and return to the physical desktop.
- Managed monitors require both the driver identity and Andromon monitor name.
  Other applications' SudoVDA monitors are not claimed.
- For a mode absent from upstream defaults, the host stops only that session's
  capture/input and recreates its GUID with the requested preferred mode.
  Rotation is reapplied and Windows-assigned connector identity is refreshed.
- Add/remove operations snapshot active paths under the shared topology mutex and
  restore/stabilize them before handing over the new target. Committed modes are
  saved in the Windows display database to avoid stale peer configurations.
- Windows can reflow window positions when a monitor disappears. Input bounds are
  refreshed from the surviving target; tests require fresh content on its
  existing connection after another target is removed.
- The previous prepared-pool controller is retained for legacy compatibility;
  it is not presented as an on-demand backend.

## Installation, publisher trust and rollback

The package's upstream self-signed code-signing certificate is `CN=sudovda@su.mk`,
thumbprint `3C918FC73525AD8B1521B6DB26B71F694277CC49`. It is not Microsoft WHQL.
The public certificate file SHA-256 is
`6accdcd519f6179d967db4eaa20ecf25a732ba30e87f4cffebc768b2c13c9007`.

The installer checks pinned hashes and the exact publisher. Verify-only mode
never imports a certificate. Without explicit publisher approval, an untrusted
installation stops with a clear error. Setup and the portable EXE explain the
certificate and require approval before adding this exact certificate to Windows
LocalMachine Root and TrustedPublisher. The script's corresponding opt-in is
`-ApprovePublisherTrust`. The shared driver and certificate remain after uninstall.
The test PC already trusted this publisher; these checks did not import it.

With `-MigrateLegacy`, the installer invokes `switch-hotplug-vdd.ps1` only after
SudoVDA is healthy. It captures/restores active display paths except the retiring
legacy monitor, disables only the identified MttVDD virtual adapter and retains
its package and rollback record. `-RestoreLegacy` re-enables that recorded old
adapter. Physical adapters are never installation or rollback targets.
Installation on the test PC completed without reboot or persistent policy changes.

## Verification

- 65 Rust unit tests, formatting and Clippy passed. Model tests cover the ABI,
  two independent leases, zero/one/two/one/zero counts, malformed replies, missing
  monitor arrival and rejection of foreign monitor identities.
- The native run passed real zero idle targets, 0→1→2→1→0 hot-plug, preservation
  of another target, two different H.264 streams, four-display capacity,
  resolution/quality isolation, custom-mode recreation, input/key ownership,
  reconnect/revocation, UDP/TCP, GPU/software fallback, logging and GUI/tray tests.
- Crash cleanup released keys and monitors and restored physical display paths.
  The agreed dimensions and portrait modes decoded successfully.
- Lenovo acceptance confirmed image/input, mode changes, reconnects and removal of
  the virtual monitor. The matching client was delivered through verified MTP.
- Final EXE driver extraction, pinned hashes, DLL/catalog signatures, installer
  payload extraction and exact portable ZIP contents were verified.

The ignored native entry point is
`hotplug::tests::native_zero_one_two_one_zero_preserves_other_targets`.
Run it only with an approved installed driver, a closed host and an idle desktop.
`tools/test-host-native.ps1 -OnDemand` runs the full native suite.
Two physical Android tablets were unavailable simultaneously; the multi-client
checks used software TLS clients with real monitors, WGC and H.264 decoding.
Raw machine logs and session identifiers are retained locally and not published.

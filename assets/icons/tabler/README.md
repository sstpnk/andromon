# Andromon interface icons

Source: [Tabler Icons](https://github.com/tabler/tabler-icons), Outline, MIT.
The exact upstream revision, SVG URLs and SHA-256 digests are in `manifest.json`.
SVG geometry is unchanged. The accompanying `LICENSE` is included in the host's
embedded notices and in packaged third-party notices.

| Purpose | SVG |
|---|---|
| Download Android client | `device-tablet-down.svg` |
| Light / dark theme | `sun.svg`, `moon.svg` |
| Display and encoder check | `device-desktop-check.svg` |
| Network settings | `network.svg` |
| Wi-Fi, unavailable LAN | `wifi.svg`, `wifi-off.svg` |
| USB | `usb.svg` |
| Trusted devices | `devices.svg` |
| Dropdown | `chevron-down.svg` |

The SVGs are the shared source for future client use. Windows embeds `atlas.bin`,
antialiased alpha masks exported by resvg at common DPI sizes, then tints them
with the current theme's color. Rendering uses native alpha blending and a
bounded bitmap cache; no SVG renderer is shipped or loaded at runtime.

To regenerate, install `resvg-py==0.6.0` and Pillow in a developer environment,
then run `python tools/prepare-host-icons.py` from the repository root. The tool
also writes a light/dark contact sheet to `dist/tabler-icons-preview.png`.
Regular host builds use the checked-in atlas and do not require these tools.

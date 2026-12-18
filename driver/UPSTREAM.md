# Virtual Display Driver source

This directory contains the display-driver project and shared headers from
[Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver),
release `26.12.3`, commit `baae153a41ab5f2fae47a29268456116ecc12599`.
The upstream MIT license and copyright notice are in `LICENSE.upstream`.

The installed driver is the separately distributed upstream signed release;
these copied sources have not been built or signed. Building this project requires
the Windows Driver Kit, the matching Windows SDK and Microsoft's Windows Driver
Frameworks headers (upstream submodule at `ThirdParty/Windows-Driver-Frameworks`).
Any local modification invalidates the upstream signature and needs a separately
signed driver package before normal Windows installation.

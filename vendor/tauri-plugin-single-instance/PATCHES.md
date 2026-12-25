# Local patch

Upstream: `tauri-plugin-single-instance` 2.5.5 from crates.io, source at
https://github.com/tauri-apps/plugins-workspace. The licenses are retained unchanged.

- Linux uses zbus 6 instead of zbus 5, of which zvariant, zbus_names and zvariant_derive are
  unmaintained. zbus 6 has no blocking API, so `src/platform_impl/linux.rs` waits for the same
  calls with `tauri::async_runtime::block_on`. The D-Bus name, path and method are unchanged.
- The unused `deep-link` feature is removed; it would add its crates to Cargo.lock.
- Windows and macOS are unchanged.

Remove this folder when an upstream release uses zbus 6.

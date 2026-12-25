# Changelog

## v0.2.5 — 2026-12-25

- Linux ARM64 support: native arm64 `.deb` (`GlassTorrent_0.2.5_arm64.deb`)
  and AppImage (`_aarch64`) for Raspberry Pi / arm64 Debian/Ubuntu,
  built on a native arm64 GitHub runner pinned to Ubuntu 22.04 (same
  glibc 2.35 floor as x86_64). CI verifies the deb `Architecture`
  field and that the packaged binary is an ARM aarch64 ELF.
- x86_64 Linux, Windows, macOS and Android builds are unchanged.
  Android is still signed with the same stable release key, so it
  updates over the top of v0.2.1+.
- Not yet hardware-tested on a physical Raspberry Pi; candidate
  until Oliver confirms on his Pi.

Earlier releases are summarised at the top of the README.

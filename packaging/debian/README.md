# Droidloom Debian/Ubuntu packaging

This directory converts the official, matching Droidloom Arch package payloads
into Debian packages without modifying the Android images or runtime binaries.
It is intended for Ubuntu 26.04 and newer x86-64 systems while upstream's
preview repository remains pacman-only.

Run `./build-from-arch-packages` with the runtime, image, and base package
archives. The result is written to `dist/debian/`. The packages preserve the
upstream split and version lock:

- `droidloom-base`: immutable Android system partitions
- `droidloom-image`: Droidloom Android runtime overlays
- `droidloom-runtime`: host tools, systemd units, and setup helper

The runtime package maps Arch dependencies to their Debian equivalents and
uses dpkg lifecycle scripts in place of libalpm hooks. First-time per-user setup
remains explicit through `droidloomctl start`, as upstream intends.


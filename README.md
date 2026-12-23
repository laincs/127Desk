# 127Desk

A native, Rust-based screen sharing application for local networks and
Tailscale. 127Desk is intended for Windows, Linux, and Raspberry Pi, with direct
connections and no 127Desk cloud service or relay.

> **Early development:** Only screen viewing is implemented. The application
> has been tested locally on Windows, but not between physical devices or on
> Linux or Raspberry Pi. It is not ready for production.

## Features

- Share a selected screen after approving a connection request.
- Connect directly over IPv4 loopback, a private LAN, or Tailscale.
- Discover available hosts on a LAN using mDNS.
- Use private invitations and TLS for each session.
- Run a native desktop interface built with Rust and egui.

Remote mouse and keyboard control, audio, unattended access, file transfer,
and clipboard sharing are not yet available.

## Getting started

Install Rust and the system build tools, then run:

```sh
cargo run --locked
```

Windows requires the Microsoft C++ build tools. Linux requires the X11 and
Wayland development libraries used by egui and xcap. Linux and Raspberry Pi
support have not yet been verified; Wayland compatibility depends on the
desktop environment.

## Connecting

The interface is currently in Spanish.

1. Open 127Desk on both devices.
2. On the host, select a screen and network address, then choose
   **Crear invitación** (Create invitation) and copy the code.
3. On the viewer, paste the invitation and select **Conectar** (Connect).
4. Approve the request on the host. Select **Desconectar** (Disconnect) to end
   the session.

For separate devices, select the host's LAN or Tailscale IPv4 address. The
viewer must be able to reach it, and the firewall may need to allow the
temporary TCP port. Both devices must have Tailscale configured when using
its network.

Hosts announce themselves over mDNS while waiting for a LAN connection.
Discovery still requires a private invitation and may be blocked by the
network or firewall. Tailscale does not guarantee mDNS multicast; share the
invitation manually when connecting through Tailscale.

## Security

Invitations contain a session token and the host's temporary TLS certificate.
Share them through a secure channel and never publish them. Discovered device
names are not authenticated, so verify the host's identity before connecting.

## Development

Run the automated tests with:

```sh
cargo test --locked
```

Tests requiring an active graphical desktop can be run separately:

```sh
cargo test --locked -- --ignored
```

The source is organized into [`src/app`](src/app) (interface and state),
[`src/capture.rs`](src/capture.rs) (screen capture),
[`src/discovery.rs`](src/discovery.rs) (LAN discovery), and
[`src/network.rs`](src/network.rs) (connections). Cargo generates build
artifacts in `target`.

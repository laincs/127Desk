# 127Desk

A native, Rust-based screen sharing application for local networks and
Tailscale. 127Desk is intended for Windows, Linux, and Raspberry Pi, with direct
connections and no 127Desk cloud service or relay.

> **Early development:** Screen viewing and manual text clipboard sharing are
> implemented. The application
> has been tested locally on Windows, but not between physical devices or on
> Linux or Raspberry Pi. It is not ready for production.

## Features

- Share a selected screen after approving a connection request.
- Connect directly over IPv4 loopback, a private LAN, or Tailscale.
- Discover available hosts on a LAN using mDNS.
- Use private invitations and TLS for each session.
- Send clipboard text manually after both devices grant permission.
- Run a native desktop interface built with Rust and egui.

Remote mouse and keyboard control, audio, unattended access, and file transfer
are not yet available. Clipboard images and files are not supported.

Screen capture targets up to 30 frames per second. If sending falls behind,
older captured frames are replaced by the latest one. Actual frame rate and
latency depend on the devices and network.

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

For clipboard sharing, the host must enable **Permitir portapapeles de texto**
when approving the request. The viewer must then enable **Permitir
portapapeles**. Either device can use **Enviar portapapeles** to send up to
64 KiB of text; sharing is not automatic. The viewer can revoke permission at
any time. New invitations require an updated viewer; older invitations remain
usable for screen viewing only.

When a peer disconnects or the connection is lost, the application ends the
session and shows its status. A viewer who leaves before approval cancels the
pending request.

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

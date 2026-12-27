# 127Desk

A native, Rust-based screen sharing application for local networks and
Tailscale. 127Desk is intended for Windows, Linux, and Raspberry Pi, with direct
connections and no 127Desk cloud service or relay.

> **Early development:** Screen viewing, mouse control, automatic text clipboard
> sharing, file transfer, experimental keyboard control, and unattended access
> are implemented. Testing is limited; the application is not ready for
> production or exposed Internet use.

## Features

- Share a selected screen after approving a connection request.
- Switch the remote screen during a session when the host permits it.
- Connect directly over IPv4 loopback, a private LAN, or Tailscale.
- Discover available hosts on a LAN using mDNS.
- Use private invitations and TLS for each session.
- Automatically synchronize clipboard text during a connected session.
- Control the host's mouse after the host grants permission.
- Use experimental remote keyboard control with host permission.
- Send a file from the viewer to the host.
- Opt in to unattended access with a persistent invitation and one password.
- Optionally start with the user's desktop session and use the system tray.
- Run a native desktop interface built with Rust and egui.

Audio and clipboard images and files are not supported.

Screen capture targets up to 30 frames per second. If sending falls behind,
older captured frames are replaced by the latest one. If the viewer falls
behind, it also displays the latest decoded frame rather than an older queued
frame. Actual frame rate and latency depend on the devices and network.

## Getting started

Install Rust and the system build tools, then run:

```sh
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
```

```sh
cargo run --locked
```

Windows requires the Microsoft C++ build tools. Linux requires development
libraries for X11, Wayland, xkbcommon, PipeWire, D-Bus, EGL, GBM and DRM, as
well as libclang and pkg-config. File dialogs require an XDG desktop portal.
Linux has only been tested in a container with virtual X11; Raspberry Pi has
not been tested. Unattended access and remote input require X11 on Linux.

## Connecting

The interface is currently in Spanish.

1. Open 127Desk on both devices.
2. On the host, select a screen and network address, then choose
   **Crear invitación** (Create invitation) and copy the code.
3. On the viewer, paste the invitation and select **Conectar** (Connect).
4. Approve the request on the host. Select **Desconectar** (Disconnect) to end
   the session.

To change the remote screen during an attended session, the host selects
**Permitir cambiar de pantalla** when approving the connection. The viewer can
then select a screen or refresh the list while connected. Unattended sessions
allow switching without an additional prompt. A disconnected or inaccessible
screen is reported without replacing the current screen.

Both devices need the updated application and a new invitation for screen
switching. Existing unattended invitations still connect, but do not expose
the screen selector; copy the newly displayed persistent invitation to use it.
Switching affects only the current session, not the unattended default screen.

During a connected session, clipboard text changes on either device are
automatically shared with the other without a separate permission prompt, up
to 64 KiB. Existing clipboard contents are left unchanged when the session
starts. Copying the same text already present on a device does not count as a
change. This includes sensitive text, so only connect to devices you trust.
Both devices need an updated application for automatic synchronization; older
peers may require their original clipboard permission controls. Invitations
from older versions may support screen viewing only.

To control the mouse, the host selects **Permitir control del mouse** when
approving the request, and the viewer enables **Controlar mouse**. The host can
revoke control during the session. On Linux, mouse control requires X11;
Wayland is not supported.

In the viewer, open **Controles** to access the monitor, mouse, keyboard and
file options. The remote screen fits the available window while preserving its
aspect ratio. With mouse control enabled, use the wheel over the remote image
to scroll on the host.

For experimental keyboard control, the host selects **Permitir teclado remoto**,
and the viewer enables **Controlar teclado** and clicks the remote screen.
Control is released when the remote screen loses focus and may be revoked by
the host. Text, common navigation keys, F1–F12 and letter shortcuts are
supported; other keys and input methods are not fully supported. Ctrl+V may not
be forwarded when the viewer's clipboard is empty. Keyboard control has not yet
been verified end-to-end between devices.

The viewer can choose **Enviar archivo** to offer one file at a time (up to
1 GiB). In attended sessions, the host accepts each file and chooses its
destination. Unattended sessions save files automatically to the configured
folder. Existing files are never overwritten. If a transfer is interrupted,
an incomplete file may remain at the destination.

When a peer disconnects or the connection is lost, the application ends the
session and shows its status. A viewer who leaves before approval cancels the
pending request.

For separate devices, select the host's LAN or Tailscale IPv4 address. The
viewer must be able to reach it, and the firewall may need to allow the
temporary TCP port. Both devices must have Tailscale configured when using
its network.

## Unattended access

On the host, select a screen and address, then enter a password of 12–256
UTF-8 bytes under **Acceso desatendido**. Choose the folder for received files
and select **Activar acceso desatendido**. Copy the persistent invitation.
On the viewer, enter the invitation and password and select **Conectar**.
Both devices need the updated application.

The password grants screen, mouse, keyboard, clipboard and file access without
an approval prompt. Files are automatically saved to the selected folder.
Control is initially enabled on the viewer; click the remote screen to focus
keyboard input. After a viewer disconnects, the host listens for another
connection. Only one session is served at a time.

Optionally select **Iniciar con mi sesión de usuario**. The app starts after
that user logs in; it does not operate at the operating-system login screen.
When the tray is available, closing the window hides it there. Use the tray
menu to reopen, disable access, or exit. If a Linux desktop does not provide a
StatusNotifier system tray, the window stays visible. To revoke access and
delete the persistent identity, select **Desactivar acceso desatendido**.
Activating it again creates a new invitation and password.

The invitation contains the selected address and port; configure a stable IP
address and allow that TCP port through the firewall. If the address or
configured screen changes, disable and configure access again. Linux requires
a logged-in X11 desktop; Wayland is not supported.

Hosts announce themselves over mDNS while waiting for a LAN connection.
Discovery still requires a private invitation and may be blocked by the
network or firewall. Tailscale does not guarantee mDNS multicast; share the
invitation manually when connecting through Tailscale.

## Security

Invitations contain a session token and the host's temporary TLS certificate.
Share them through a secure channel and never publish them. Discovered device
names are not authenticated, so verify the host's identity before connecting.
Unattended invitations instead contain a persistent certificate and token and
also require the separately configured password. The host stores an Argon2id
password verifier, not the password; Windows protects the configuration with
user-scoped DPAPI and Linux restricts its configuration directory and file to
the current user. After five failed connection attempts the listener pauses
authentication for 60 seconds; restarting the app resets that counter.
Keep both the invitation and password private, even on a local network.

## Development

Run the automated tests with:

```sh
cargo test --locked
```

Tests requiring an active graphical desktop can be run separately:

```sh
cargo test --locked -- --ignored
```

The Linux clipboard test modifies the clipboard and should only be run in an
isolated X11 session, such as Xvfb.

The source is organized into [`src/app`](src/app) (interface and state),
[`src/capture.rs`](src/capture.rs) (screen capture),
[`src/discovery.rs`](src/discovery.rs) (LAN discovery), and
[`src/network.rs`](src/network.rs) (connections). Cargo generates build
artifacts in `target`.

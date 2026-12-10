# Remote access

Asterism's mobile app runs in the browser of your phone or tablet. The daemon serves it itself, so it keeps working while the desktop app is closed. There is also a [native app](mobile.md) for Android and iOS. You can check session status, watch and type into terminals, start and close sessions, create tasks and archive tasks from anywhere your device can reach the Mac.

Remote access is off by default.

## Requirements

The phone or tablet must reach the Mac over the network adapter you pick: the local Wi-Fi or Ethernet, a VPN, or [Tailscale](https://tailscale.com). Asterism does not use a relay; it is reachable only where that adapter is.

Tailscale is recommended but optional. It reaches the Mac from anywhere without opening router ports, encrypts the traffic, and is required for [HTTPS with Tailscale serve](#https-with-tailscale-serve). Over any other adapter the connection is plain HTTP, so use it only on networks you trust.

## Enable it

1. Open **Settings → Remote access**.
2. Tick **Enable remote access**.
3. Pick the **Interface** to listen on. Every network adapter of the Mac is listed and the Tailscale address is preselected when there is one; **Custom address…** lets you enter any other.
4. Set the **Port** (default 7420) and click **Save**.

The status line shows the address Asterism listens on, or the reason it cannot. If the interface is missing or the port is taken, the daemon retries every 30 s, so starting Tailscale after Asterism recovers on its own.

## HTTPS with Tailscale serve

By default the mobile app is served over plain HTTP. With **HTTPS via Tailscale serve**, Tailscale terminates HTTPS with a real certificate for your Mac's name in the tailnet (`<mac>.<tailnet>.ts.net`) and forwards to Asterism. HTTPS makes the page a secure context in the browser.

Requirement: HTTPS certificates are enabled for your tailnet (Tailscale admin console → **DNS** → **HTTPS Certificates**). Otherwise the status line says so.

1. In **Settings → Remote access**, choose a mode:
   - **Run it for me**: Asterism runs `tailscale serve` itself when it starts listening and turns it off when you change or disable remote access.
   - **I'll run it myself**: Settings shows the exact `tailscale serve` command with a **Copy** button, and the command that turns it off again.
2. Set the **HTTPS port** (default 8443, so a serve setup of your own on 443 is left alone) and click **Save**.

In both modes Asterism listens on `127.0.0.1` only; the interface picker is hidden because the tailnet reaches Asterism through Tailscale serve. Settings shows the address phones open, e.g. `https://mac.example.ts.net:8443`, and new pairing QR codes use it. Devices paired over HTTP need a new token to switch.

The first connection after serve starts can take up to a minute while Tailscale issues the certificate.

## Pair a device

1. Under **Devices**, enter a name and click **Add device**.
2. Scan the QR code with the device's camera, or copy the URL.
3. The mobile app opens and stores its token. Use the browser's share menu and **Add to Home Screen** to open it like an app.

A device that is not paired, or whose token was replaced or removed, shows a message asking you to scan the QR code again.

## Use the full app in a browser

On a screen wider than 700 px, such as a laptop or a tablet, the pairing URL opens the full desktop app instead of the mobile layout: the sidebar, the dock with terminals and diffs, reviews and settings. Narrower screens are sent to the mobile layout, which is always reachable at `/mobile.html`.

The browser works with the server that serves the page only. It cannot add other servers, open worktrees in an editor or Finder, restart or stop the daemon, show desktop notifications or install updates, and it has no **Remote access** or **Machines** settings.

To serve only the mobile layout, untick **Serve the web app** in **Settings → Remote access** and click **Save**, or set it in `~/.asterism/config.toml`:

```toml
[remote]
web_ui = false
```

## Pair the desktop app with another server

The desktop app can work with projects, tasks and sessions on another computer running Asterism.

1. On that server, create a device under **Settings → Remote access → Devices** and copy its pairing URL.
2. In the desktop app, open **Settings → Servers**, paste the URL into **Add server** and click **Add server**.

The server then appears in the sidebar and in **Settings → Servers**. If the token is replaced or the device is removed, the server shows **Pairing revoked, pair again**; paste a new pairing URL to restore it.

## Pair a standalone server

A [server installed on its own](install.md#server-on-linux-or-macos) has no settings window. The install
script prints its pairing URLs, for example `http://192.168.1.20:7420/#token=…`. Open one in a browser, or
paste it into **Settings → Servers → Add server** of the desktop app.

To pair another device later, run on the server:

```sh
~/.asterism/bin/current/asterism server setup --name phone
```

It adds a device named `phone` and prints its pairing URLs; existing devices and settings stay as they are. Add `--json` for the URLs
as a JSON list.

## Manage devices

Each device lists when it was last seen and whether it is connected.

- **New token** replaces the device's token and shows a new QR code. The old token stops working.
- **Remove** deletes the device.

Both disconnect the device immediately.

## What works in the mobile layout

- List and search projects and tasks, with status indicators and highlighting of sessions waiting for input.
- Create tasks, including from pull requests and issues.
- Start and close sessions.
- Attach to a session's terminal and type into it. A key bar offers Esc, Tab, Ctrl-C, arrow keys and Enter; with a hardware keyboard those keys work directly.
- Archive tasks.

Not in this version:

- Adding projects through a folder picker (cloning by URL works).
- Managing integrations, custom agents and node settings.
- Reviewing changes; use the desktop app for that.
- The desktop dock layout on screens up to 700 px wide; use the [full app](#use-the-full-app-in-a-browser) on a wider screen.
- Push notifications.

## Security

- Every device has its own token. Only its SHA-256 hash is stored; the token itself exists only in the QR code and on the device.
- A remote device cannot stop the daemon, change the remote access settings or manage devices. Those stay with the desktop app.
- A device paired with a managing server can mint devices on the server of every machine it manages (`machine.pair`, which automatic pairing uses). Revoking that device on the managing server does not revoke the devices it minted; remove them on each machine's server, or remove the machine.
- Choosing `0.0.0.0` listens on every network interface of the Mac, not only Tailscale, and Settings warns about it. Prefer the Tailscale interface.
- Without Tailscale serve the connection is plain HTTP. Inside the tailnet WireGuard encrypts the traffic; on Wi-Fi or Ethernet anyone on that network can read it, including the device token. In both cases the browser does not treat the page as a secure context. Turn on [HTTPS with Tailscale serve](#https-with-tailscale-serve) for that.

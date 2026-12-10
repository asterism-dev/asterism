# Mobile app

The native Asterism app for Android and iOS connects to one or more Asterism servers. It is the same interface as the [browser mobile app](remote-access.md), with the device token kept in the system keystore and QR pairing built in.

## Install

- **iOS:** join the TestFlight beta. The invitation link is announced with the release.
- **Android:** download `asterism-android.apk` from the latest [GitHub release](https://github.com/asterism-dev/asterism/releases/latest) and open it. Android asks you to allow installs from your browser or file manager the first time.

  A release built without the signing key ships `asterism-android-debug.apk` instead. That is a debug build: a later signed release cannot install over it, so uninstall it first and pair your servers again.

## Pair a server

1. On the server, create a pairing URL: on a Mac or Linux computer with the desktop app, open **Settings → Remote access** and add a device, as described in [Remote access](remote-access.md#pair-a-device); on a [standalone server](remote-access.md#pair-a-standalone-server), use the URL the install script or `asterism server setup` prints.
2. In the app, open the **Servers** screen. It opens on its own at first launch; later, tap the **Servers** icon in the header.
3. Under **Add server**, tap **Scan QR code**, or paste the link into **Pairing link** and tap **Pair**.

The app stores the token in the Android Keystore or the iOS Keychain.

## Several servers

Add as many servers as you like, for example your Mac and a remote machine. The task list shows all of them together, grouped by server, with each server's status in its header. Each server has its own token; removing a server in the app deletes its token from the device.

## Offline behavior

The app shows the last known state of a server while it is unreachable and reconnects on its own when the server comes back. Actions that need the server, such as typing into a terminal or starting a session, fail with an error while it is offline; try again once it is back.

## Reachability

Asterism has no relay. The phone must reach the server over a network you provide: the same Wi-Fi, a VPN, or [Tailscale](https://tailscale.com). If the server is not reachable from your current network, the app cannot connect.

## Cleartext connections

Servers on a local network are usually reached over plain `ws://`, so the app allows cleartext traffic on Android and local-network connections on iOS. On a network you do not trust, use [HTTPS with Tailscale serve](remote-access.md#https-with-tailscale-serve) instead.

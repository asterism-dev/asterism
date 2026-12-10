# Mobile app

The native Asterism app for Android and iOS connects to one or more Asterism servers. It is the same interface as the [browser mobile app](remote-access.md), with the device token kept in the system keystore and QR pairing built in.

## Install

- **iOS:** join the TestFlight beta. The invitation link is announced with the release.
- **Android:** download `asterism-android.apk` from the latest [GitHub release](https://github.com/asterism-dev/asterism/releases/latest) and open it. Android asks you to allow installs from your browser or file manager the first time.

## Pair a server

1. On the Mac, open **Settings → Remote access** and add a device, as described in [Remote access](remote-access.md#pair-a-device).
2. In the app, tap **Add server** and scan the QR code, or paste the pairing URL.

The app stores the token in the Android Keystore or the iOS Keychain.

## Several servers

Add as many servers as you like, for example your Mac and a remote machine, and switch between them from the server list. Each server has its own token; removing a server in the app deletes its token from the device.

## Offline behavior

The app shows the last known state of a server while it is unreachable and reconnects on its own when the server comes back. Actions that need the server, such as typing into a terminal or starting a session, wait until the connection returns.

## Reachability

Asterism has no relay. The phone must reach the server over a network you provide: the same Wi-Fi, a VPN, or [Tailscale](https://tailscale.com). If the server is not reachable from your current network, the app cannot connect.

## Cleartext connections

Servers on a local network are usually reached over plain `ws://`, so the app allows cleartext traffic on Android and local-network connections on iOS. On a network you do not trust, use [HTTPS with Tailscale serve](remote-access.md#https-with-tailscale-serve) instead.

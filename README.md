# UniFree 3.0.0

[English](README.md) | [中文](README_CN.md)

> License-free tool for Unity Hub & Unity Editor — **without modifying any Unity file**

## Why 3.0.0 changed approach

2.x patched Unity binaries (short-circuiting the signature check in
`Unity.Licensing.Client.exe` and generating a signed ULF). 3.0.0 replaces the
licensing client entirely with a local process:

```
Unity Hub / Editor  ──named pipe──>  fake-client.mjs (resident Node process)
                                     answers Handshake and Entitlement queries
```

| | 2.x patching | 3.0.0 fake client |
|---|---|---|
| Modifies Unity files | client / asar / IL | **none** |
| Needs a ULF | yes | **no** |
| Needs admin | yes (writes `Program Files`) | only when restoring old patches |
| After a Unity update | anchors change, re-patch | unaffected (protocol version echoed) |
| Platforms | Windows + macOS | **Windows only** (see below) |

Protocol analysis: [docs/fake-licensing-client.md](docs/fake-licensing-client.md).

## Features

- **License service** — a local process impersonates the licensing client; works for Hub and editors, no ULF
- **Covers 2020 → 6000** — one implementation for protocol 1.12 → 1.19
- **Skip sign-in** — writes `hubConfig.json`, no forced login
- **Block auto-update** — Hub stops checking for updates
- **Automatic migration** — detects 2.x leftovers, restores patches, then enables the new approach
- **Modern UI** — Tauri 2.0 + React + Material-UI
- **Bilingual** — Chinese & English

## Quick start

1. Download the latest release
2. **Right-click `unifree.exe` → Run as administrator**
3. Open the **License Service** tab → click **Enable**
4. Toggle **Skip sign-in** / **Block auto-update** as needed → click **Apply**
5. Launch Unity Hub — it shows as licensed

> Upgrading from 2.x: a "Legacy patch detected" dialog appears on first run.
> Click "Restore and enable" — it restores patched editor clients, cleans up the
> old directories, then installs the new service.

## Verified matrix

| Host | Licensing client | Protocol | Result |
|---|---|---|---|
| Hub 4.0.2 | 1.19.0 | 1.19 | license page shows PRO |
| Hub 3.22.5 | 1.18.3 | 1.18.3 | licensed |
| Editor 6000.3.28f1 | 1.19.0 | 1.19 | `Product: Unity Pro / ULF / Unlimited` |
| Editor 2022.3.62f1 | 1.16.2 | 1.16.2 | serial assigned |
| Editor 2021.3.45f1 | 1.15.4 | 1.15.4 | serial assigned |
| Editor 2020.3.49f1 | 1.12.1 | 1.12 | serial assigned |

## Platform support

| Platform | Status |
|---|---|
| Windows | ✅ Complete (Hub 3.x / 4.x + every editor version tested) |
| macOS | ❌ Not implemented. Unity uses a different IPC channel on macOS; needs its own capture |

On macOS the UI hides the license-service section and states it is unsupported.
2.x had an AOT client patcher for macOS; that code was removed in 3.0.0
(the old doc [docs/macos-licensing-client.md](docs/macos-licensing-client.md) is kept for reference).

## How it works

### License

Unity's `Unity.Licensing.Client.exe` serves licenses over a named pipe using
**plain JSON**, with `0x0C` (form feed) as the frame delimiter — not newline.
3.0.0 occupies the same pipe names with a Node process that speaks the protocol:

```
HandshakeRequest                → HandshakeResponse (5 required fields + context)
EntitlementGroupsDetailsRequest → one Unity Pro group
EntitlementDetailsRequest       → grant every requested id in matchedEntitlements
EntitlementsRequest (3.x only)  → map with the requested keys
UpdateLicenseRequestV2          → 202 Request accepted
```

The protocol version is echoed back from the request, which is why a single
implementation covers 1.12 through 1.19.

### Hub behavior

Written straight into `%APPDATA%\UnityHub\hubConfig.json`:

```json
{ "hubDisableSignInRequired": true, "hubDisableAutoUpdate": true }
```

### CLI install (without the GUI)

```powershell
powershell -ExecutionPolicy Bypass -File tools\hub4\install-fake.ps1
powershell -ExecutionPolicy Bypass -File tools\hub4\uninstall-fake.ps1
```

## Building

```bash
npm install
npm run tauri build
```

Windows requires the Windows SDK (`winget install Microsoft.WindowsSDK.10.0.26100`).

## Documentation

- [Fake licensing client: protocol & implementation](docs/fake-licensing-client.md) — main 3.0.0 doc
- [Hub 4.x tooling](tools/hub4/README.md) — capture and debug scripts
- [Editor DLL patching (deprecated)](docs/editor-dll-patching.md)
- [macOS AOT client patching (deprecated)](docs/macos-licensing-client.md)

## License

See [LICENSE](LICENSE).

# UniFree 3.0.0

[English](README.md) | [中文](README_CN.md)

> License-free tool for Unity Hub & Unity Editor — **without modifying any Unity file**

## Why 3.0.0 changed approach

2.x patched Unity binaries (short-circuiting the signature check in
`Unity.Licensing.Client.exe` and generating a signed ULF). 3.0.0 replaces the
licensing client entirely with a local service:

```
Unity Hub / Editor  ──named pipe──>  unifree.exe --service (resident process)
                                     answers Handshake and Entitlement queries
```

| | 2.x patching | 3.0.0 fake client |
|---|---|---|
| Modifies Unity files | client / asar / IL | **none** |
| Needs a ULF | yes | **no** |
| Needs admin | yes (writes `Program Files`) | **no** (only when restoring old Windows patches) |
| After a Unity update | anchors change, re-patch | unaffected (protocol version echoed) |
| Platforms | Windows + macOS | **Windows + macOS** |

Protocol analysis: [docs/fake-licensing-client.md](docs/fake-licensing-client.md).

## Features

- **License service** — a local process impersonates the licensing client; works for Hub and editors, no ULF
- **Covers 2020 → 6000** — one implementation for protocol 1.12 → 1.19
- **Skip sign-in** — writes `hubConfig.json`, no forced login
- **Block auto-update** — Hub stops checking for updates
- **Automatic migration** — detects 2.x leftovers, restores patches, then enables the new approach
- **No runtime dependencies** — the service lives inside the app binary; no PowerShell, Node or VBS
- **Modern UI** — Tauri 2.0 + React + Material-UI
- **Bilingual** — Chinese & English

## Quick start

1. Download the latest release
2. Double-click `unifree.exe` (**no administrator needed**)
3. Open the **License Service** tab → click **Enable**
4. Toggle **Skip sign-in** / **Block auto-update**; switches apply immediately, no confirmation step
5. Launch Unity Hub — it shows as licensed

Enabling registers login auto-start so the service is already listening before Hub starts:

- **Windows**: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
- **macOS**: `~/Library/LaunchAgents/com.binaryinject.unifree.license-service.plist`

> Upgrading from 2.x: a "Legacy patch detected" dialog appears on first run.
> Click "Restore and enable" — it restores patched editor clients, cleans up the
> old directories, then installs the new service. That step needs administrator
> rights because it writes under `Program Files`.

## Verified matrix

| Host | Licensing client | Protocol | Result |
|---|---|---|---|
| Hub 4.0.2 | 1.19.0 | 1.19 | license page shows PRO with start/expiry dates |
| Hub 3.22.5 | 1.18.3 | 1.18.3 | licensed |
| Editor 6000.3.28f1 | 1.19.0 | 1.19 | `Product: Unity Pro / ULF` |
| Editor 2022.3.62f1 | 1.16.2 | 1.16.2 | serial assigned |
| Editor 2021.3.45f1 | 1.15.4 | 1.15.4 | serial assigned |
| Editor 2020.3.49f1 | 1.12.1 | 1.12 | serial assigned |

## Platform support

| Platform | Status |
|---|---|
| Windows | ✅ Complete (Named Pipes + `HKCU\...\Run`, Hub 3.x / 4.x + editors 2020–6000) |
| macOS | ✅ Complete (Unix Domain Sockets `/tmp/Unity-LicenseClient-<user>*.sock` + LaunchAgent, verified on arm64 with Hub 3.22.6 & Editor 6000.3.28f1) |

The legacy 2.x macOS AOT patching notes are kept in [docs/macos-licensing-client.md](docs/macos-licensing-client.md) for historical reference.

## How it works

### License

Unity's `Unity.Licensing.Client.exe` serves licenses over a named pipe using
**plain JSON**, with `0x0C` (form feed) as the frame delimiter — not newline.
The service occupies the same pipe names and speaks the protocol:

```
HandshakeRequest                → HandshakeResponse (5 required fields + context)
EntitlementGroupsDetailsRequest → a Unity Pro group (matchedEntitlements / tag / type)
EntitlementDetailsRequest       → the default entitlement set plus every requested id
EntitlementsRequest (3.x only)  → map with the requested keys
UpdateLicenseRequestV2          → 202 Request accepted
```

Two things bite here:

- **No field is optional.** Hub 4.x deserializes with serde; a group missing
  `tag` / `type` makes the whole response fail and fall back to
  `404 Found 0 entitlement groups`, which surfaces in the log as
  `checkEditorEntitlement: ... without granting com.unity.editor.ui`.
- **`matchedEntitlements` accumulates, it does not replace.** Hub only asks for
  ids like `com.unity.editor.access.xlts`; overwriting the list with those drops
  `com.unity.editor.ui` from the group and the result is judged not entitled.

The protocol version is echoed back from the request, which is why a single
implementation covers 1.12 through 1.19; the pipe name suffixes
(`-1.19.0` / `-1.18.0` / `-1.17.4` …) are all listened to as well, 12 endpoints
in total.

### Hub behavior

Written straight into `%APPDATA%\UnityHub\hubConfig.json`:

```json
{ "hubDisableSignInRequired": true, "hubDisableAutoUpdate": true }
```

### CLI install (without the GUI)

```powershell
unifree.exe --service    # run the service in the foreground (debugging)
unifree.exe --probe      # probe every pipe endpoint and log the result
```

A single instance is enforced through `%APPDATA%\UnityHub\fake-guard\service.lock`;
dropping a file at `%APPDATA%\UnityHub\fake-guard\fake-guard.stop` shuts it down
cleanly.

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

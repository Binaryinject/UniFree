# UniFree 3.0.5

[English](README.md) | [中文](README_CN.md)

> License-free tool for Unity Hub & Unity Editor — **without modifying any Unity file**

## Why 3.0.0 changed approach

2.x patched Unity binaries (short-circuiting the signature check in
`Unity.Licensing.Client.exe` and generating a signed ULF). 3.0.0 replaces the
licensing client entirely with a local service:

```
Unity Hub / Editor  ──named pipe (Win) / Unix socket (macOS)──>  unifree --service (resident)
                                                                 answers Handshake & Entitlement queries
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
- **Skip sign-in** — writes Hub `Settings`, `settings.json` & `hubConfig.json` with a 30s service watchdog that auto-restores clobbered flags (works on Hub 3.15.x / 3.22+ / 4.x)
- **Block auto-update** — Hub stops checking for updates
- **Automatic migration** — detects 2.x leftovers (Hub & editors), restores patches, then enables the new approach
- **No runtime dependencies** — the service lives inside the app binary; no PowerShell, Node or VBS
- **Modern UI** — Tauri 2.0 + React + Material-UI (toast notifications + collapsible log drawer)
- **Bilingual** — Chinese & English

## Quick start

1. Download the latest release (`*-setup.exe` for Windows, `*_aarch64.dmg` for Apple Silicon macOS)
2. Launch **UniFree** (**no administrator needed**; on macOS, drag `UniFree.app` into `/Applications` first — since the macOS build is ad-hoc signed without Apple notarization, if Gatekeeper says it is damaged/unverified after downloading via a browser, run `xattr -cr /Applications/UniFree.app` once)
3. Open the **License Service** tab → click **Enable**
4. Toggle **Bypass Sign-in** / **Block Updates**; switches apply immediately (restart Hub to take effect)
5. Launch Unity Hub — it shows as licensed

Enabling registers login auto-start so the service is already listening before Hub starts:

- **Windows**: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
- **macOS**: `~/Library/LaunchAgents/com.binaryinject.unifree.license-service.plist`

> **Multiple accounts / CI (Jenkins etc. running batchmode as another Windows user)**
> On Windows the service listens on `\\.\pipe\Unity-LicenseClient-<user><suffix>` for the
> **current user + every local account + every name in `extra-users.txt`** (12 endpoints per
> account), with a `D:(A;;GA;;;WD)` DACL so other local accounts can connect. A batchmode
> `Unity.exe` running as `jenkins` reaches the service as long as it runs in any session.
> Add non-enumerable accounts (domain users etc.) one per line to
> `%APPDATA%\UnityHub\fake-guard\extra-users.txt` or the machine-wide
> `%ProgramData%\UniFree\extra-users.txt`; accounts are re-enumerated every 30s.
> Note: `HKCU\...\Run` only fires on an interactive logon; on headless CI machines start
> `unifree.exe --service` once (e.g. from the CI job) or host it as a boot task/service.

> **macOS multi-account / CI**: the Unix sockets `/tmp/Unity-LicenseClient-<user>*.sock` are bound for the
> **current user + every local account (UID ≥ 500) + `extra-users.txt`**, with `0666` permissions so other
> local accounts can connect, and re-enumerated every 30s. Extra names go in
> `~/Library/Application Support/UnityHub/fake-guard/extra-users.txt` or
> `/Library/Application Support/UniFree/extra-users.txt` (one per line, `#` = comment). The LaunchAgent is
> per-user: a headless CI account should start
> `/Applications/UniFree.app/Contents/MacOS/unifree --service` once itself.

> Upgrading from 2.x: a "Legacy patch detected" dialog appears on first run.
> Click "Restore and enable" — it restores patched Unity Hub and editor files,
> cleans up old directories, then installs the new service. On Windows, restoring
> files under `Program Files` needs administrator rights; on macOS, if restoring
> `Unity Hub.app` is blocked by TCC, grant **UniFree** access in
> **System Settings → Privacy & Security → App Management** and retry.

## Verified matrix

| Host | Licensing client | Protocol | Result |
|---|---|---|---|
| Hub 4.0.2 (Windows) | 1.19.0 | 1.19 | license page shows PRO with start/expiry dates |
| Hub 3.22.5 (Windows) / 3.22.6 (macOS) | 1.18.3 | 1.18.3 | licensed |
| Hub 3.15.4 (Windows) | 1.17.4 | 1.17.4 | sign-in bypassed & auto-update disabled |
| Editor 6000.3.28f1 (Windows & macOS arm64) | 1.19.0 | 1.19 | `Product: Unity Pro / ULF` |
| Editor 2022.3.62f1 | 1.16.2 | 1.16.2 | serial assigned |
| Editor 2021.3.45f1 | 1.15.4 | 1.15.4 | serial assigned |
| Editor 2020.3.49f1 | 1.12.1 | 1.12 | serial assigned |

## Platform support

| Platform | Status |
|---|---|
| Windows | ✅ Complete (Named Pipes for all local accounts + `HKCU\...\Run`, Hub 3.x / 4.x + editors 2020–6000) |
| macOS | ✅ Complete (Unix Domain Sockets `/tmp/Unity-LicenseClient-<user>*.sock` + LaunchAgent, verified on arm64 with Hub 3.22.6 & Editor 6000.3.28f1) |

The legacy 2.x macOS AOT patching notes are kept in [docs/macos-licensing-client.md](docs/macos-licensing-client.md) for historical reference.

## How it works

### License

Unity's `Unity.Licensing.Client` serves licenses over local IPC using
**plain JSON**, with `0x0C` (form feed) as the frame delimiter — not newline:

- **Windows**: named pipes `\\.\pipe\Unity-LicenseClient-<user><suffix>` (12 endpoints per local account; DACL allows Everyone)
- **macOS**: Unix domain sockets `/tmp/Unity-LicenseClient-<user><suffix>.sock` (17 endpoints, with inode self-healing if overwritten)

The service occupies those endpoints and speaks the protocol:

```
HandshakeRequest                → HandshakeResponse (5 required fields + context)
EntitlementGroupsDetailsRequest → a Unity Pro group (matchedEntitlements / tag / type)
EntitlementDetailsRequest       → the default entitlement set plus every requested id
EntitlementsRequest (3.x/2020+) → map with serial string values + top-level serialNumber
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
implementation covers 1.12 through 1.19; versioned suffixes
(`-1.19.0` / `-1.18.0` / `-1.17.4` …) are listened to alongside the bare name.

### Hub behavior

Written to `Settings` (Hub 3.22+ / 4.x persistent user layer), `settings.json` (`hubSettings` layer, required for Hub 3.15.x where `electronSettings.get()` was not awaited), and `hubConfig.json` (if present):

- **Windows**: `%APPDATA%\UnityHub\Settings`, `%APPDATA%\UnityHub\settings.json` & `%APPDATA%\UnityHub\hubConfig.json`
- **macOS**: `~/Library/Application Support/UnityHub/Settings`, `~/Library/Application Support/UnityHub/settings.json` & `~/Library/Application Support/UnityHub/hubConfig.json`

```json
{ "hubDisableSignInRequired": true, "hubDisableAutoUpdate": true }
```

Your toggle choices are also persisted in UniFree's own config (`%APPDATA%\UniFree\config.json` on Windows, `~/Library/Application Support/UniFree/config.json` on macOS). The background service checks on startup and every 30 seconds, automatically restoring any file overwritten by a Hub update or cloud refresh (while respecting explicit `false` toggles).

### CLI (without the GUI)

```powershell
# Windows
unifree.exe --service    # run the service in the foreground (debugging)
unifree.exe --probe      # probe every pipe endpoint and log the result
```

```bash
# macOS
/Applications/UniFree.app/Contents/MacOS/unifree --service
/Applications/UniFree.app/Contents/MacOS/unifree --probe
```

A single instance is enforced through `fake-guard/service.lock` under the UnityHub app data directory
(`%APPDATA%\UnityHub` on Windows, `~/Library/Application Support/UnityHub` on macOS);
dropping a file at `fake-guard/fake-guard.stop` shuts it down cleanly.

## Building

```bash
npm install
npm run tauri build
```

Windows requires the Windows SDK (`winget install Microsoft.WindowsSDK.10.0.26100`).

## Changelog

### 3.0.5
- **License service for every local account**: the service now serves all local accounts as well as the current user.
  - Windows: every local account gets the 12 named pipes (`Unity-LicenseClient-<user><suffix>`), with an explicit Everyone DACL, re-enumerated every 30s (#19).
  - macOS: every local account (UID 500–65000) gets the 17 Unix sockets, mode `0666`, re-enumerated every 30s.
  - Extra names can be listed in `extra-users.txt` (`%APPDATA%\UnityHub\fake-guard\extra-users.txt` + `%ProgramData%\UniFree\extra-users.txt` on Windows, `~/Library/Application Support/UnityHub/fake-guard/extra-users.txt` + `/Library/Application Support/UniFree/extra-users.txt` on macOS).
  - The handshake context now reports the **connecting account** as `EnvironmentUser`, not the service owner.
  - Fixes batchmode / CI running as another account (e.g. Jenkins): the editor no longer falls back to the real client and fails with "No valid Unity Editor license found".

### 3.0.4
- **Extended LTS editors supported**: the service now grants the `com.unity.editor.access.xlts` entitlement, so Hub can install Extended LTS editors.
- Docs: Hub 3.15.4 verification result and the 30s config watchdog.

### 3.0.3
- The service now re-checks and restores the Hub sign-in / auto-update settings on a 30s watchdog, so flags clobbered by a Hub update or cloud refresh come back automatically (#17).

### 3.0.2
- Persist `settings.json` (the `hubSettings` layer) so the sign-in bypass also works on Unity Hub 3.15.x (#16).

### 3.0.1
- macOS: enable ad-hoc bundle signing in the macOS Tauri config and document the Gatekeeper workaround (`xattr -cr`).
- Windows: skip de-elevation if the desktop shell is already elevated.
- Removed the leftover `.mimocode` directory.

## Documentation

- [Fake licensing client: protocol & implementation](docs/fake-licensing-client.md) — main 3.0.0 doc
- [Hub 4.x tooling](tools/hub4/README.md) — capture and debug scripts
- [Editor DLL patching (deprecated)](docs/editor-dll-patching.md)
- [macOS AOT client patching (deprecated)](docs/macos-licensing-client.md)

## License

See [LICENSE](LICENSE).

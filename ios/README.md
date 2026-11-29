# AudioBridge for iOS

Native ABP/1 receiver: SwiftUI, Network.framework UDP, static libopus, and a
lock-free render path. It is built as an unsigned IPA for LiveContainer. The
protocol contract is [`../docs/abp1.md`](../docs/abp1.md); this directory is the
client implementation of that document.

No third-party Swift packages, no storyboards, no App Groups, no push, no
extensions, and no Bonjour or multicast. The app only opens UDP unicast to the
paired host. The HTTP control plane is used only for QR pairing and status;
ABP control messages (KEEPALIVE/ACK/NACK/BYE) run over the same UDP session.

## Requirements

- macOS with Xcode 15 or newer (CI uses `macos-15` with the current Xcode).
- [XcodeGen](https://github.com/yonaskolb/XcodeGen): `brew install xcodegen`.
- CMake (preinstalled on GitHub macOS runners; `brew install cmake` otherwise).
- A physical iPhone for audio validation. The simulator has no useful audio
  session or camera.

## Build libopus

```sh
bash ios/scripts/build-opus.sh
```

The script downloads opus 1.5.2 from `downloads.xiph.org`, verifies SHA-256,
and builds a static `libopus.a` for:

- `iphoneos` arm64 → `ios/Vendor/opus/device/lib/libopus.a`
- `iphonesimulator` arm64 + x86_64 → `ios/Vendor/opus/simulator/lib/libopus.a`

Headers land in `ios/Vendor/opus/include/` next to the checked-in
`module.modulemap` (`COpus`), plus per-SDK copies. The project links with
`-lopus` and per-SDK `LIBRARY_SEARCH_PATHS`.

The pinned SHA-256 was computed from the official tarball on 2026-11-29:

```
65c1d2f78b9f2fb20082c38cbe47c951ad5839345876e46941612ee87f9a7ce1
```

The script refuses a mismatched archive. It cannot run on Linux; CI is the
first real build gate.

## Generate, build, test

```sh
cd ios
xcodegen generate
open AudioBridge.xcodeproj
```

Command line:

```sh
# Device build, signing disabled
xcodebuild -project AudioBridge.xcodeproj -scheme AudioBridge \
  -configuration Release -destination 'generic/platform=iOS' \
  -derivedDataPath build \
  CODE_SIGNING_ALLOWED=NO CODE_SIGNING_REQUIRED=NO CODE_SIGN_IDENTITY="" build

# Unit tests (hardcoded ABP/1 §7 vectors; no server needed)
xcodebuild -project AudioBridge.xcodeproj -scheme AudioBridge \
  -configuration Debug \
  -destination 'platform=iOS Simulator,name=iPhone 16' \
  test
```

The test target covers HMAC/PRK/HKDF vectors, every §7 packet vector, tag
failure, the replay table, header rejection, QR accept/reject, offset math,
the handshake state machine, and random-byte fuzz loops.

## Unsigned IPA

After the device build:

```sh
cd ios
rm -rf dist
mkdir -p dist/Payload
cp -R build/Build/Products/Release-iphoneos/AudioBridge.app dist/Payload/
cd dist
ditto -c -k --sequesterRsrc --keepParent Payload AudioBridge-unsigned.ipa
```

CI does exactly this and uploads `AudioBridge-unsigned.ipa`. On `v*` tags the
same file is attached to the GitHub release. The IPA is unsigned; LiveContainer
re-signs every Mach-O with an empty entitlement blob on import.

## Install in LiveContainer

1. Copy `AudioBridge-unsigned.ipa` to the iPhone (AirDrop, Files, or a download).
2. Open LiveContainer → `+` → install from the IPA file.
3. Create a container for the app and launch it. The first launch may show the
   local-network prompt attributed to LiveContainer, not AudioBridge.
4. Pair by scanning the bridge's iPhone QR (camera), choosing a screenshot, or
   entering the address and token manually.
5. Start audio on the bridge and tap the saved bridge.

## LiveContainer caveats

These are known constraints of the guest-in-host model and are not worked
around by this app:

- **No custom Bonjour and no multicast.** The app does not browse or advertise.
  Discovery is QR or manual entry, and transport is UDP unicast only.
- **Background audio is unproven.** The host declares `UIBackgroundModes:
  audio`; whether LiveContainer keeps the guest alive under lock screen and the
  `0xDEAD10CC` background-file-lock watchdog needs a 10-minute soak on a real
  device. Treat background playback as an acceptance test, not a guarantee.
- **Local-network permission** belongs to LiveContainer. If the prompt was
  denied for the host, UDP sends fail even though the guest looks correct.
- **Camera TCC may be unavailable.** The photo-library (Vision) and manual
  entry paths exist for exactly this case. `NSCameraUsageDescription` and
  `NSPhotoLibraryUsageDescription` are present but the host may not surface
  them.
- **Keychain is container-scoped.** Reinstalling or moving the container loses
  the stored token; re-pair. The item is
  `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`.
- **libopus re-signing.** libopus is statically linked, so there is no nested
  framework or dylib to re-sign separately. The whole app binary is re-signed
  by LiveContainer; no entitlements are required by this app.
- **No guest URL schemes.** Pairing is entirely in-app; the QR is parsed by the
  app, not opened through a URL handler.

## Security notes

- The 64-hex token is decoded to 32 bytes and stored in Keychain under service
  `dev.audiobridge.token`, account `host:audio`.
- UserDefaults stores metadata only: name, host, ports, TLS flag, last seen.
- The token is never logged, never placed in a crash-report field, and never
  included in `BridgePairing.description`.
- Audio and control packets use AES-256-GCM with the received 16-byte header as
  AAD; the replay window advances only after the tag verifies.

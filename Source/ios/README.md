# GrinSight for iPhone

The wallet in Rust and a window in SwiftUI, iOS 26 or newer. The window is nearly all the one of the Mac: `Source/apple`. This folder holds what only a phone needs: the library of the wallet and the Xcode project.

**Not verified on a real iPhone.** The code was written on Windows. The Rust parts are tested on Windows; the Swift code and the build for iOS are checked only on GitHub (`.github/workflows/build-ios.yml`). Until that job has passed on the commit in question, the build counts as unverified too.

## How it differs from the other systems

- **One program.** iOS lets no program start another, so the wallet process and its helpers (chain, messages, Tor, board) run on threads inside the app. They speak the same JSON-RPC lines over pipes in memory.
- **The key of the device.** The guard against an older copy of the wallet is bound to a key in the Keychain. Without it the wallet does not start ([ADR-074](../docs/adr/ADR-074-ios-device-key.ru.md), in Russian).
- **The wallet's folder is left out of backups.** If the phone does not agree to that, no new wallet is made.
- **Leaving the screen.** Everything shown is taken away and the password is asked again, as on Android. The wallet itself goes on with what was started until the system stops the program. Back on the screen it looks for peers anew, on the same route.
- **The list of programs** shows a black page instead of the wallet. Words and passwords are not drawn while the screen is recorded or mirrored. A screenshot cannot be prevented.
- **The clipboard:** this phone only, for five minutes. What was copied stays when the app leaves the screen: it is copied for another program.

## What is not there

- **The exchange.** Its module is not built, and it is in neither the menu, the search nor Help.
- **Updating itself, and notices of new versions.**
- **The bridges obfs4, Snowflake, WebTunnel and meek.** The window does not offer them. Tor works directly and through plain bridges: an address and a fingerprint.
- **Receiving while the app is closed.** iOS soon stops it in the background. For a payment over Tor the wallet has to be open on the screen.
- **Reading QR codes with the camera.** An address or a text is pasted, opened from a file or shared.
- **Face ID, notifications of the system, saving ZeroRisk checkpoints to files.** Ready checkpoints can be imported.

## What is where

| Folder | What is in it |
|---|---|
| `all-in-one` | the wallet and its helpers in one program; on a computer it builds as `fly-all`, for checks |
| `ffi` | the static library `libgrinsight_ios.a`: starts the wallet and holds the window's rules from `apple/core-ffi`. Its header is `ffi/include/grinsight_ios.h` |
| `patched/sysinfo-0.38.4-ios` | one dependency with a change of seven lines, without which it does not build for iOS |
| `xcode` | the project for [XcodeGen](https://github.com/yonaskolb/XcodeGen), the icon, the privacy manifest |
| `tests` | a walk through the pages of a test wallet in the simulator |

The screens of the phone are in `Source/apple/App/iOS`, the shared ones in `Source/apple/App/Shared`.

## Building

You need a Mac with Apple silicon, Xcode 26, Rust 1.100.1 with the targets `aarch64-apple-ios` and `aarch64-apple-ios-sim`, XcodeGen and a prepared `Source/vendor-crates` folder ([how to prepare it](../../Documents/OFFLINE-RELEASE-INPUTS.md)). The iPhone has no dependencies of its own: `Source/ios/Cargo.lock` is a part of the common `Source/Cargo.lock`.

```sh
bash Source/build-ios.sh simulator   # tests with the real wallet, a start, pictures
bash Source/build-ios.sh walk        # a test wallet and every page
bash Source/build-ios.sh device      # an unsigned .ipa, SHA256SUMS.txt
```

Everything built lies in `Source/ios/build`. On GitHub the job "Build and check the iPhone app" does the same; it is started by hand only.

The version comes from `ui/app/src/lib.rs`, as for the other packages. Without the ID of a reviewed tree the wallet is built with the test board, and the file name says `-testboard`. With it, a build receipt lies next to the package.

## Before publishing

- The `.ipa` is not signed and does not install as it is. Whoever publishes the app signs it with their own account; the project holds no certificate and no Team ID.
- `ITSAppUsesNonExemptEncryption` is on: App Store Connect will ask about the export of encryption.
- GrinSight's own code is under [MIT](../../LICENSE), and there is no Slint in the app. Third-party parts keep their licences ([NOTICE](../../NOTICE.md)); both files are in the app. The terms of the App Store are for the publisher to check.
- To go through on a phone: unlocking and coming back after leaving the app, a restart before the first unlock, restoring a backup on the same and on another phone, removing and installing again, sync and a Testnet payment, a screen recording on the page with the words.

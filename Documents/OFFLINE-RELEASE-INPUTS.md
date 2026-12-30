# Offline release inputs

Run these commands at the checkout root with Python 3.11 or newer, Cargo and the versioned lockfiles from the selected revision.

```powershell
py -3.15 Source/tools-audit/release-cargo-sources.py list
py -3.15 Source/tools-audit/release-cargo-sources.py prepare --offline
py -3.15 Source/tools-audit/release-cargo-sources.py fingerprint
```

On Linux and macOS the same script runs with `python3`. Offline preparation needs the locked crates and registry index in Cargo's local cache. A preparer with network access can use `prepare` to fetch missing inputs. Both modes run Cargo with `--locked`.

All seven programs use the workspace lock at `Source/Cargo.lock` and one registry at `Source/vendor-crates`. The registry also includes the standalone board key tool and Nostr interoperability tests. The wallet verifies receipts on CPU.

Build each program from its own directory with the shared target directory. A combined workspace build would merge dependency features. For example the Android host and chain differ in 66 shared packages, including Tokio and rustls. The mailbox and board also request different features of tokio-rustls. Use `python3 tools-release/compare-features.py --target aarch64-linux-android` from Source to review the differences before grouping targets.

Preparation stages each missing directory before installing it and checks an existing directory as supplied. Use a clean checkout or a fresh destination when the release has different inputs. Preserve the previous release's vendor directories. Give the builder the fingerprint through an independent trusted channel. The receiving builder checks the transferred sets before producing release packages.

```powershell
py -3.15 Source/tools-audit/release-cargo-sources.py verify --trusted-fingerprint $env:GRINSIGHT_VENDOR_FINGERPRINT
```

## Windows x64

Place the [Skia 0.157.0 archive](https://github.com/rust-skia/skia-binaries/releases/tag/0.157.0) named for `x86_64-pc-windows-msvc` in `Source/skia-pins.json` under `%GRINSIGHT_SKIA_CACHE%\0.157.0`. The default cache is `.toolchain\skia` beside `Source`; set `GRINSIGHT_TOOLS` to keep the tools elsewhere. Use the packaging or screen-check script to stage a verified local copy before Cargo runs. The crate can fetch binaries independently of Cargo's offline setting.

The UI uses dynamic CRT. The other Rust programs retain static CRT. Supply the Microsoft VC143 x64 redistributable from Visual Studio 2022 Build Tools, folder `VC\Redist\MSVC\14.44.35112\x64\Microsoft.VC143.CRT`. Set `GRINSIGHT_VC_REDIST` to the exact directory if it is elsewhere. Only the three files pinned in `Source/tools-release/windows-crt.ps1` go next to the UI. For an update, check Microsoft's signatures, review direct and transitive imports, then update the hashes and recheck both packages on a clean system.

## Linux and macOS

On Linux use the archive in `Source/skia-pins.json` for the exact target. Set `GRINSIGHT_SKIA_CACHE` to the absolute parent of `0.157.0` and `GRINSIGHT_TOR_BUNDLE_DIR` to the directory containing the original Tor Expert Bundle archives listed in `Source/tools-release/tor-bundle.txt`. Use real directories and regular files. Both packagers run Cargo offline with the prepared registry and check the archive hashes before use. The Linux package directory includes a separate `SKIA-INPUTS.txt` receipt. The signed release file list stays unchanged.

| Builder | Default Skia cache | Default Tor directory | Skia targets |
|---|---|---|---|
| GrinSightBuild | `<tools>/skia` | `/root` | `x86_64-unknown-linux-gnu` |
| macOS | not used | `$HOME/.cache/grinsight/tor` | none: the window is SwiftUI |

`Source/tools-release/stage-skia.py` is the Unix counterpart to `Source/stage-skia.ps1`. Both read the same pins. Cargo's offline switch alone does not prevent downloads by a dependency's build script. The compiler receives a local `file://` template into a verified directory. A changed input or staged archive stops the build even on a cache hit.

### Linux

Prepare the Debian 13 builder with Python 3.11+, rsync, dpkg, rpm, rpmbuild, rpm2cpio and cpio. The Debian 10 root in `/srv/buster` needs Rust 1.100.1 under `/root/.cargo`, the C/C++ toolchain, Clang, pkg-config, dpkg-dev and development libraries for Fontconfig, FreeType, XKB, Wayland, X11, Xcursor, Xrandr, Xi, GL and EGL. Provision this environment separately before building.

Run `bash Source/build-linux.sh all` as root in GrinSightBuild. The Debian 13 host also needs the C/C++ and font development packages, including FreeType with COLRv1 support. The script reuses the pinned Rust toolchain in the Debian 10 root. The two systems keep separate compiler caches. Both editions ship the same host and helpers built on Debian 10.

* The regular Linux packages use the Debian 13 window built with `--features linux-skia`. Software rendering is available in settings.
* The `linux-compat` packages use the Debian 10 window built without Skia. The only renderer is Slint software. This variant does not change the rendering preference saved by the regular edition. Install one edition at a time.
* Both editions have DEB, RPM and tar.gz packages with their own build records. Use `PKGBUILD` or `makepkg -p PKGBUILD.compat` with the corresponding archive. The manifest lists all eight files.

For a UI check without packaging or Tor archives, use `bash Source/build-linux.sh check-ui`. It builds the host and both windows, checks layout, runs the application self-test and exercises the isolated wallet scenario. To keep the QA executables for display testing, set `GRINSIGHT_LINUX_QA_OUT` to an unused absolute filename. The second executable uses the same name with a `.compat` suffix. Both stay outside the packages.

### macOS

Each processor's part is built on a Mac with that processor, and the release joins them into one universal package; it needs macOS 26 on Apple silicon and macOS 15 on Intel. Install the Rust toolchain and Xcode 26 in advance. On a connected preparer, `python3 Source/tools-release/prepare-macos.py` fetches the pinned Tor archive if it is missing and checks its SHA-256 value. For an offline machine, transfer that file and the prepared Cargo registry. Run `bash Source/build-macos-swiftui.sh` with the reviewed source tree and vendor fingerprint for a release. The manual macOS workflow keeps network preparation in its own step.

## Android

Android uses the Skia 0.157.0 archives pinned in `Source/skia-pins.json`. Use NDK 30.0.16248370 to reproduce the audit build. The x86_64 archive needs the libc++ symbol `__hash_memory`, which NDK 28.2.13676358 lacks. Android UI builds check native symbol resolution when linking the library loaded by NativeActivity.

Keep the same Android work directory between builds. Cargo watches the path in `SKIA_BINARIES_URL`. The staging script reuses a directory under `<WorkRoot>/android-skia` identified by the Skia version and both pinned digests. It checks the full SHA-256 of each input and staged archive on every build. A missing or damaged input still stops the build even if a previous copy exists. A damaged staged copy also stops the build. Use a fresh work directory to isolate a failed cache.

## UI compilation

`Source/ui/app/layout/generate.py` compiles the Slint files and writes the window code as separate crates before Cargo starts. The division into crates is in Git; the code is not. Cargo refuses window code older than its `.slint` files. Release scripts pass `--locked`, so the division must match the checkout. The Android, Windows, Linux and macOS build scripts select a job limit from available memory, reserving extra space for UI code generation. Before packaging, `Source/ui/app/layout/check.py` reads the final binary's Cargo dependency file and compares the crates with Slint's original output. Missing or mixed crates, changed components, window implementations or exports stop the build. Keep the generated sources and the matching `.d` file together.

Local Android `-NoBuild` requires a previous successful standard UI build with a matching library digest for every requested ABI. Omit it after switching modes or upgrading from the previous build script. Release builds always generate and verify the window code.

## Reviewing a dependency change

Run `python3 Source/tools-audit/check-dependency-inputs.py` from the checkout root. It verifies all tracked Cargo lockfiles, including those used by tests, and both checked-in vendor trees. It checks the Git index and refuses unstaged edits to those inputs. Release CI also reconstructs the offline directories and runs the wallet, checkpoint and chain regression tests.

When a dependency intentionally changes, review the sources and checksums first. Stage the reviewed changes, then run the same command with `--write`. Review and commit the updated `Source/tools-audit/dependency-inputs.json` alongside them. This manifest records what changed. The separate clean-runner fingerprint is still required before packaging.

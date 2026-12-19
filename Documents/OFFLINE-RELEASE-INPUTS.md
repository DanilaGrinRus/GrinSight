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

Android uses the Skia 0.157.0 archives pinned in `Source/stage-android-skia.ps1`. Use NDK 30.0.16248370 to reproduce the audit build. The x86_64 archive needs the libc++ symbol `__hash_memory`, which NDK 28.2.13676358 lacks. Android UI builds check native symbol resolution when linking the library loaded by NativeActivity.

Keep the same Android work directory between builds. Cargo watches the path in `SKIA_BINARIES_URL`. The staging script reuses a directory under `<WorkRoot>/android-skia` identified by the Skia version and both pinned digests. It checks the full SHA-256 of each input and staged archive on every build. A missing or damaged input still stops the build even if a previous copy exists. A damaged staged copy also stops the build. Use a fresh work directory to isolate a failed cache.

## UI compilation

The default `fly-ui` features build the Slint layout in four ordered crates. The Android, Windows, Linux and macOS build scripts select a job limit from available memory, reserving extra space for UI code generation. Before packaging, `Source/ui/app/layout/stages/check.py` reads the final binary's Cargo dependency file to select the generated sources. Missing or mixed stages, changed components, window implementations or exports stop the build. Keep the generated sources and the matching `.d` file together.

Local Android `-NoBuild` requires a previous successful standard UI build with a matching library digest for every requested ABI. Omit it after switching modes or upgrading from the previous build script. Use `-MonolithicLayout` only for local comparisons. Release builds always compile and verify the staged layout.

## Reviewing a dependency change

Run `python3 Source/tools-audit/check-dependency-inputs.py` from the checkout root. It verifies all tracked Cargo lockfiles, including those used by tests, and both checked-in vendor trees. It checks the Git index and refuses unstaged edits to those inputs. Release CI also reconstructs the offline directories and runs the wallet, checkpoint and chain regression tests.

When a dependency intentionally changes, review the sources and checksums first. Stage the reviewed changes, then run the same command with `--write`. Review and commit the updated `Source/tools-audit/dependency-inputs.json` alongside them. This manifest records what changed. The separate clean-runner fingerprint is still required before packaging.

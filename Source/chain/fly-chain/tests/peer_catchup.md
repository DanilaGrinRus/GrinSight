# Android block catch-up comparison

Use a disposable Android x86_64 emulator. No wallet, money, mainnet data or signing
keys are needed. Build both versions with identical profiles and the same test files.
For the reference build, apply only the test changes in fly-chain and onion.

1. In fly-chain, set GS_TEST_RANGE to a new file on the build host. Run
   `cargo test --locked --features test-net --test peer_catchup -- --ignored --exact make_range`.
   This creates a fresh AutomatedTesting chain. Generate it once, record SHA-256,
   and reuse the identical bytes for both builds.
2. Cross-compile `cargo test --locked --features test-net --test peer_catchup --target x86_64-linux-android --no-run`.
   In onion, cross-compile `cargo test --locked --bin fly-onion --target x86_64-linux-android --no-run`.
   Copy the two versions of the first test executable, the onion test executable
   named `paired-tor` and the input as `blocks.bin` into a private test directory.
   Verify device hashes. Use permissions 0700, umask 077 and a writable TMPDIR.
3. From that directory on Android, run each version with all combinations of
   GS_ROUTE (direct or tor) and GS_DELAY_MS (0 or 550). Example

   ```sh
   GS_TEST_RANGE="$PWD/blocks.bin" GS_ROUTE=tor GS_DELAY_MS=550 GS_COUNT=11000 ./after --test-threads=1 --exact catch_up --ignored --nocapture
   ```

   Direct uses local TCP. The Tor run pairs real Tor streams through a temporary
   onion service on the same emulator. It requires network access. There is no
   direct fallback. The stream helper must exit successfully and report received
   bytes. Neither mode uses public Grin peers. The first two peers delay each
   block response by GS_DELAY_MS. The other ten have no artificial delay.
4. Compare `CAUGHT ms` only for successful runs with the same range and tip hash.
   The timer runs from announcement at height 40 to application at height 11040.
   Record `setup_ms`, peak and resting peer counts, total requests and the first two
   entries in `by_peer`. Check that the resting count after two seconds is three
   on the new Android build. Archive rotation is deferred for this run.
   Startup, wallet scanning, independent tip confirmation and Tor preparation
   are outside the timer. Do not extrapolate these timings to a full wallet sync.

For an independent live check, use a separate empty directory per run and the
Android `fly-chain` binary built with the same flags. Compare block stages
separately from startup and archive transfer. The public Testnet archive and tip
move between runs, so the number of bodies fetched may vary.

```sh
./fly-chain blocks --network test --data "$PWD/fresh" --as wallet --sync tor --traffic on --seconds 720
```

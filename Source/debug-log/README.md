# fly-debug-log

The debug log of GrinSight by part. Off unless asked for; no third-party code.

## Turning it on

Set `GRINSIGHT_LOG` before starting GrinSight (the window passes it to the wallet process, and the wallet process to the chain, transport and Tor processes):

```
set GRINSIGHT_LOG=chain=debug,tor=info
set GRINSIGHT_LOG=all=info,bridge=trace
set GRINSIGHT_LOG=debug
```

Parts: `chain`, `wallet`, `bridge`, `host`, `nostr`, `tor`, `onion`, `ui`. Levels: `error`, `warn`, `info`, `debug`, `trace`, and `off`.

Each process writes its own file into `GRINSIGHT_LOG_DIR`, or into `GrinSight-logs` in the temporary folder (`%TEMP%\GrinSight-logs` on Windows): `<program>-<date>-<pid>.log`, one line per record, time in UTC. A file stops at 64 MB.

## What each part writes

| Part | Where | What |
|---|---|---|
| `ui` | `ui/host-link` | the wallet process started or gone; each call: method, time, error name (`trace` for every call, `debug` for refusals) |
| `host` | `paycore/host` | start and end; each request: method, time, error code |
| `bridge` | `paycore/bridge` | each `paycore.*` method: time, error kind; delivery rounds that had work |
| `wallet` | `paycore/wallet` | each event written to the journal, by kind; the chain advancing, rolling back, a new anchor |
| `chain` | `chain/fly-chain` | start; nodes connecting, connected, leaving; problems when they change; the stage lines of the sync |
| `tor` | `chain/tor` | the chain's Tor starting, ready or not, and streams that failed |
| `onion` | `onion` | each change of the onion service's phase |
| `nostr` | `transport/mailbox-nostr` | a relay in trouble and well again |

## The rule

Never a secret: no words, passwords, keys, slates, message text or the owner's contacts and address. Method names, error names and codes, heights, counts and durations are what belongs in the log. Requests and answers of the wallet process can hold a password or the words of a wallet, so only the method is read from a request and only the code from an answer.

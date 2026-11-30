<p align="center"><b>English</b> · <a href="README.ru.md">Русский</a> · <a href="https://danilagrinrus.github.io/GrinSight/en/">Website</a></p>

# GrinSight 0.4.8A

GrinSight checks Grin headers, unspent outputs and the selected chain tip on your device. It works with standard public nodes. Verification can start from the built-in checkpoint, genesis or a point created by the current profile.

Nostr can be enabled without locking the wallet. Chats keep the draft if sending fails, and two wallets can compare their six check words from the conversation.

<p align="center">
  <img src="site/app-wallet.png" width="800" alt="GrinSight 0.4.8 start screen in a clean Windows Sandbox">
</p>

## Downloads

[Release files](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.4.8A) · [SHA256SUMS.txt](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.4.8A/SHA256SUMS.txt) · [SHA256SUMS.txt.sig](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.4.8A/SHA256SUMS.txt.sig) · [Source at the release tag](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.4.8A.zip)

Use the signed update in 0.4.8 or download the package for your system. To update Windows portable, close the wallet and replace its EXE. Keep the `data` folder next to it.

The SHA-256 manifest has an Ed25519 signature. On upgrade, previously imported starting points move to `retired-points-v1`.

## Wallet guide

- **Start**. Choose a language, then create a wallet or restore one. Windows portable keeps the profile in the data folder next to the EXE.
- **Restore**. Enter the recovery words in their original order. The ? next to the field shows an example. Choose a password for this device.
- **Check the status**. The status above the balance and in Details uses the same wallet observation. Yellow means verification is pending. Green VERIFIED means the wallet has completed its check.
- **Receive**. Share your receiving address or exchange a Slatepack manually. You can enable automatic replies to contacts in Settings.
- **Send**. Check the amount, fee and recipient before signing. The payment history shows the state of each operation.
- **Local checkpoint**. This profile can continue verification from a checkpoint it created. Settings also offers a comparison point. Use your recovery words to restore on another device.

## Evidence

On a local Android 37 x86_64 emulator, we installed and opened 0.4.8A. Two test wallets checked Nostr activation, message retry and the six-word exchange using a local test relay. Native interface tests covered the draft and contact check.

The 0.4.8 installer and portable opened in a clean Windows Sandbox without Visual C++ Runtime. Each Linux package and the universal DMG passed the wallet scenario. The APK signature matches the previous release certificate.

An independent human cryptographic audit is still open. If quorum or time checks are unavailable, Details shows the reason.

[0.4.8A release notes](Documents/RELEASE-0.4.8A.md) · [0.4.8 main screen guide](Source/ui/app/ui/assets/help/guide-en.png) · [0.4.7A acceptance and timings](Documents/BOOTSTRAP-0.4.7A-ACCEPT.md) · [0.4.7A security review](Documents/RELEASE-0.4.7A-SECURITY.md)

## License

Free to use, change and share **with attribution to the author (DanilaBear)**: GrinSight's own code — [MIT](LICENSE); documentation and diagrams — [CC BY 4.0](LICENSE-DOCS.md); third-party components keep their own licenses — [NOTICE](NOTICE.md). The packages include the Slint toolkit under GPLv3, so **the packages as a whole are distributed under the GPL, version 3**; source is available from the corresponding release tag.

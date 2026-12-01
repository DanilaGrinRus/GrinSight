# Офлайн-проверка адресов TRON и Solana

Зонд З7 формирует тестовые 24 слова тем же `grin_keychain::mnemonic::from_entropy`, который использует GrinSight, проверяет обратное преобразование и получает стандартный BIP39 seed. Для адресов используется пустая парольная фраза BIP39. У зонда нет аргументов, входных файлов и сетевых запросов. JSON содержит результаты проверок и только открытые адреса тестовых фикстур.

Выполнять в каталоге этого крейта с подготовленными офлайн-зависимостями `Source/vendor-crates`.

```powershell
cargo run --locked --offline
```

```powershell
cargo clippy --locked --offline -- -D warnings
```

При отдельном каталоге зависимостей добавить после подкоманды `--config 'source.core-vendored.directory="C:/path/vendor-crates"'`. Пути и зависимости зонда закреплены в исходнике и `Cargo.lock`. Зонд отдельный от поставки кошелька.

- BIP39 проверяется по англоязычной фикстуре с нулевой 256-битной энтропией и пустой парольной фразой. Сравнивается SHA-256 64-байтного seed с независимым расчётом PBKDF2 в Python. [BIP39](https://github.com/bitcoin/bips/blob/master/bip-0039.mediawiki#from-mnemonic-to-seed)
- Для базовых шагов деривации сверяются открытые ключи первого вектора BIP32 `m/0'/1` и SLIP-10 ed25519 `m/0'`. [BIP32](https://github.com/bitcoin/bips/blob/master/bip-0032.mediawiki#test-vectors) · [SLIP-10](https://github.com/satoshilabs/slips/blob/master/slip-0010.md#test-vectors)
- Для адресов используется единственная фраза `abandon ×23 art`. Адрес Solana получен отдельным расчётом на Node.js с OpenSSL ed25519. Ожидаемый адрес TRON получен отдельным расчётом на Python с PBKDF2/HMAC из `hashlib` и независимыми реализациями secp256k1, Keccak и Base58Check.

`installed_clients` в JSON отмечает отдельную проверку импорта в TronLink и Phantom. Этот зонд её не выполняет.

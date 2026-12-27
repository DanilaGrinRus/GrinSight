# Как проверить скачанный файл и встроенное доказательство

[Первая установка](HOW_IT_WORKS_RU.md) · [Как работает проверка](PROOFS_RU.md) · [English](VERIFY_EN.md)

**Для GrinSight 0.6.5T.** Эти проверки отвечают на разные вопросы. Подпись относится к списку файлов выпуска. Доказательство внутри кошелька относится к истории заголовков Grin. Ни для одной проверки не нужны пароль, слова или настоящий кошелёк.

## 1. Совпадает ли скачанный файл с выпущенным?

На [странице 0.6.5T](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5T) скачайте пакет для вашей системы, `SHA256SUMS.txt` и `SHA256SUMS.txt.sig`. Откройте терминал в папке с ними.

| Система | Пример для одного файла |
| --- | --- |
| Windows PowerShell | `Get-FileHash -Algorithm SHA256 -LiteralPath .\GrinSight-0.6.5T-windows-x64-setup.exe` |
| macOS | `shasum -a 256 GrinSight-0.6.5-macos-arm64.dmg` |
| Linux | `sha256sum GrinSight-0.6.5T-linux-amd64.deb` |
| Android ARM64 (PowerShell) | `Get-FileHash -Algorithm SHA256 -LiteralPath .\GrinSight-0.6.5T-android-arm64.apk` |

Для Mac пока версия 0.6.5. Её пакет, список сумм и подпись берите на [странице 0.6.5](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5).

Если скачали другой пакет, подставьте его имя. Сравните все 64 знака результата со строкой **именно этого файла** в `SHA256SUMS.txt`. Регистр букв не важен. При несовпадении остановитесь и проверьте, что список и файл относятся к одному выпуску.

## 2. Кто подписал список?

Совпадение с подменённым списком не защищает от подмены файла. Подпись проверяется открытым ключом издателя. Сверьте ключ с ранее полученной доверенной копией. Если и ключ, и список впервые получены из одного места, остаётся доверие к этому источнику.

Ниже открытый ключ Ed25519 из [исходников v0.6.5T](https://github.com/DanilaGrinRus/GrinSight/blob/v0.6.5T/Source/update/src/lib.rs). Сохраните три строки в текстовый файл `grinsight-release-ed25519.pem`. Оставьте скачанный список в исходном виде.

```text
-----BEGIN PUBLIC KEY-----
MCowBQYDK2VwAyEApY5+KVO2xxwM+ifoLQ9hk8GLSe+nj4lIqxPLpcw9AWA=
-----END PUBLIC KEY-----
```

Для OpenSSL 3 используйте команду

```sh
openssl pkeyutl -verify -pubin -inkey grinsight-release-ed25519.pem -rawin -in SHA256SUMS.txt -sigfile SHA256SUMS.txt.sig
```

Успешный ответ — `Signature Verified Successfully`. Если подпись не прошла проверку, не запускайте файл. Даже при верной подписи списка нужно сверить сам пакет по шагу 1. Подпись списка и сертификат установщика Windows или macOS — разные вещи.

<a id="point"></a>
## 3. Можно ли проверить ZeroRisk отдельно?

Да. Приложение делает это само. Для независимого запуска проверяющей программы понадобятся Rust, Cargo, средства сборки для вашей ОС и [исходники тега v0.6.5T](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.6.5T.zip). Распакуйте архив и откройте терминал в корне, **рядом с папкой Source**. При первой сборке Cargo может загрузить зависимости.

```sh
cargo run --locked --manifest-path Source/chain/history-verify/Cargo.toml -- Source/chain/fly-chain/src/node/GrinSight-Mainnet-4149868.gsz
```

Проверяйте этой программой только файл из выпуска. Из-за ошибки в RISC Zero 3.1.0 ответ VALID для чужого файла ничего не доказывает. [Подробнее](RELEASE-0.6.2.md#ru).

Начало ожидаемого ответа

```text
VALID point (receipt + context)
image_id            1c99e2d29577e11b24d5b95379068a39bbbeed7d6b5c0c9fb9013e3d54cd1da7
height              4149868
header_hash         0002ffdfdaa5798397117efe944ec90325cbe38b6ef62806868ccf02bea6ec1f
```

Программа проверяет квитанцию и данные, необходимые для продолжения проверки заголовков. Высота 4 149 868 остаётся прежней и сегодня. Это граница конкретного файла. Актуальную вершину, состояние сети и свои монеты проверяет уже кошелёк.

[Исходники проверяющей программы](../Source/chain/history-verify/) · [Подробные условия и ограничения](MATHEMATICS_RU.md)

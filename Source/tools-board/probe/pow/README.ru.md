# Локальный замер PoW для объявлений

`fly-board-pow` перебирает nonce на одном рабочем потоке. SHA-256 считается над компактным UTF-8 JSON события. Перебор повторно использует состояние SHA-256 после неизменного префикса, а nonce меняется внутри стандартной метки. Библиотека возвращает nonce, ID, число попыток и длину сериализованного события. Код замера работает на синтетических объявлениях без подписания и сетевых операций. [NIP-01](https://github.com/nostr-protocol/nips/blob/master/01.md), [NIP-13](https://github.com/nostr-protocol/nips/blob/master/13.md)

В замере используются десять фиксированных объявлений, отличающихся значением `d`. Каждая сложность от 16 до 24 с шагом 2 проверяется на всех десяти объявлениях. Значение цели включено в хеш. Каждый поиск начинается с nonce 0. Время включает подготовку события и перебор. Медиана считается как среднее 5-го и 6-го отсортированных значений, p90 — как 9-е значение. Все времена в JSON Lines записываются в наносекундах.

При переиспользовании `mine` нужно сохранить порядок меток, содержимое и время шаблона и добавить `nonce_tag` перед подписанием. Если время или любое поле изменилось, ID меняется и поиск надо повторить. Зависимости закреплены в `Cargo.lock`.

## Windows x64

Команды выполняются в каталоге этого крейта PowerShell с подготовленными офлайн-зависимостями `Source/vendor-crates`. Для отдельного каталога зависимостей передайте `--config 'source.core-vendored.directory="C:/path/vendor-crates"'` после подкоманды Cargo.

```powershell
cargo test --release --locked --offline
```

```powershell
$env:CARGO_ENCODED_RUSTFLAGS = "-C$([char]31)target-feature=+crt-static"
```

```powershell
cargo run --release --locked --offline | Set-Content -Encoding utf8 -LiteralPath windows.jsonl
```

## Физический Android ARM64

Сборка использует NDK `30.0.16248370` и Android API 26. В новой сессии PowerShell с установленной Rust-целью `aarch64-linux-android` задайте путь к компилятору из Android SDK.

```powershell
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = Join-Path $env:ANDROID_SDK_ROOT 'ndk/30.0.16248370/toolchains/llvm/prebuilt/windows-x86_64/bin/aarch64-linux-android26-clang.cmd'
```

```powershell
cargo build --release --locked --offline --target aarch64-linux-android
```

`$phoneId` — идентификатор подключённого физического телефона из `adb devices -l`. Для измерения основной `ro.product.cpu.abi` должен быть `arm64-v8a`, а `ro.kernel.qemu` не должен равняться `1`. Запишите модель и версию ОС перед замером. Вторичный ABI ARM64 в списке ABI x86-эмулятора не подходит.

```powershell
adb -s $phoneId shell getprop ro.product.cpu.abi
```

```powershell
adb -s $phoneId shell getprop ro.kernel.qemu
```

```powershell
adb -s $phoneId shell getprop ro.product.model
```

```powershell
adb -s $phoneId shell getprop ro.build.version.release
```

```powershell
adb -s $phoneId push target/aarch64-linux-android/release/fly-board-pow /data/local/tmp/grinsight-pow-bench
```

```powershell
adb -s $phoneId shell chmod 700 /data/local/tmp/grinsight-pow-bench
```

```powershell
adb -s $phoneId shell /data/local/tmp/grinsight-pow-bench | Set-Content -Encoding utf8 -LiteralPath android-arm64.jsonl
```

```powershell
adb -s $phoneId shell rm /data/local/tmp/grinsight-pow-bench
```

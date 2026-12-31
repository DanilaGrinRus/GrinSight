# GrinSight — исходный код

Версия рабочей копии записана в `APP_VERSION` в [коде интерфейса](ui/app/src/lib.rs). Правила платежей и интерфейса лежат в [docs](docs/README.md), проектные решения и выпуски — в [Documents](../Documents/README.md).

## Что где

| Путь | Что это |
|---|---|
| `paycore/` | Платёжное ядро: журнал (`store`), ключи (`keys`), само ядро `Core` (`wallet`), прокладка JSON-RPC `paycore.*` (`bridge`), процесс кошелька `fly-paycore-host` (`host`), страж на DPAPI (`guard-os`) и порты к другим процессам (`*-pipe`, `*-port`, `mailbox`) |
| `chain/` | Программа цепи `fly-chain`: заголовки (`headers`), состояние на архивной точке (`state`), вершины публичных нод (`tips`), встроенный Tor (`tor`), проверка точки цепи `base.gszkr` (`base-point`, её части `gpu-point` и `range-verify`) |
| `onion/` | Платежи на адрес Grin и с него через Tor: клиент Arti и onion-сервис адреса кошелька |
| `tor-bridges/` | Мосты Tor для трёх клиентов: строки пользователя, проверка и место в настройке Arti |
| `transport/` | Транспорт сообщений (Nostr через Tor) и адаптер `mailbox-nostr`; изменения описаны в `transport/README.md` |
| `ui/` | Интерфейс на Slint (`app`), канал к хосту (`host-link`), безопасное отображение чужих строк и сумм (`safe-display`), пропатченный рендерер (`patched`) |
| `apple/` | Окно Mac на SwiftUI (`App`), его связь с хостом (`GrinSightKit`) и общие с окном Slint правила (`core-ffi`) |
| `update/` | Проверка подписанных выпусков |
| `android/` | Java-часть и ресурсы приложения Android |
| `installer/` | Установщик Windows (`grinsight.iss`) и переносной запускатель |
| `vendor/` | Крейты Grin и libwallet с патчем #844, закреплённые зависимости |
| `scripts/live/` | Прогоны тестов на Windows и на живых сетях (`run-windows-tests.ps1`, `run-transport-tests.ps1`, `run-live-*.ps1`) |
| `debug-log/` | Журнал отладки по частям (цепь, кошелёк, мост, хост, Nostr, Tor, onion, окно): включается переменной `GRINSIGHT_LOG`, см. [README](debug-log/README.md) |
| `tools-*` | Служебные программы: аудит исходников (`tools-audit`), выпуск (`tools-release`), доска (`tools-board`), обмен (`tools-exchange`) |
| `test-support/` | Общий код тестов |
| `docs/` | Спецификации и решения, см. [указатель](docs/README.md) |

## Сборка

Сборочные скрипты лежат в корне `Source`, потому что на них по имени ссылаются установщик, сборка macOS в CI и скрипты подписи:

- Windows — `build-windows-release.ps1`;
- Linux — `build-linux.sh` (из Windows через WSL — `build-linux.ps1`);
- Android — `build-android.ps1`;
- macOS — `build-macos-swiftui.sh`.

Зависимости собираются офлайн из `vendor-crates` по `.cargo/config.toml`. Список файлов и порядок подготовки приведены в [OFFLINE-RELEASE-INPUTS](../Documents/OFFLINE-RELEASE-INPUTS.md). Имена и контрольные суммы архивов Skia закреплены в [skia-pins.json](skia-pins.json).

Для Windows x64 положите архив в `.toolchain\skia\0.157.0` рядом с `Source`. Другую папку инструментов задаёт `GRINSIGHT_TOOLS`, отдельный кэш Skia — `GRINSIGHT_SKIA_CACHE`. Установщик и portable содержат три библиотеки Visual C++ рядом с окном. Сборщик сверяет их с [закреплёнными версиями](tools-release/windows-crt.ps1). Для другого пути к каталогу `Microsoft.VC143.CRT` задайте `GRINSIGHT_VC_REDIST`.

Для Linux и macOS [подготовьте инструменты и архивы](../Documents/OFFLINE-RELEASE-INPUTS.md#linux-and-macos) до сборки. Скрипты работают без скачиваний. В Windows и Linux они сверяют файлы Skia и записывают их суммы в `SKIA-INPUTS.txt`. Окну macOS Skia не нужна. Для проверки окна и изолированного сценария в Debian без упаковки есть `bash Source/build-linux.sh check-ui`.

На Linux выберите один комплект. Основной со Skia собирается на Debian 13 и требует glibc 2.39 или новее. Версию можно узнать командой `getconf GNU_LIBC_VERSION`. Для прежних систем есть файлы с `linux-compat` в имени, собранные на Debian 10. В них окно всегда рисуется программно, выбор рендера скрыт. Кошелёк использует тот же профиль. Пакеты устанавливаются в одно место.

### Если окно не открывается

После двух аварийных запусков подряд GrinSight открывает окно без видеокарты. Чтобы снова попробовать Skia, откройте «Настройки» → «Внешний вид» → «Рисование», выберите «Автоматически» и перезапустите приложение. Там же можно выбрать «Без видеокарты» вручную. Эти настройки не меняют кошелёк и подключение к сети.

Для диагностики одного запуска предусмотрена переменная `GRINSIGHT_RENDERER=software` или `GRINSIGHT_RENDERER=skia`. Рядом с `ui.txt` в файле `renderer.log` записывается только способ рисования и причина выбора. [Правила безопасного запуска](docs/adr/desktop-renderer.ru.md).

Для Android нужны архивы arm64 и x86_64 в `.toolchain\android-skia\0.157.0` и Android SDK в `.toolchain\android-sdk`. Другой корень кэша задаётся через `-SkiaCacheDirectory` или `GRINSIGHT_ANDROID_SKIA_CACHE`.

## Тесты

Тесты Windows запускают `scripts/live/run-windows-tests.ps1` (ядро и программа цепи) и `scripts/live/run-transport-tests.ps1` (транспорт и адаптер). Оба пишут журнал в `Source`, ничего не скачивают и в сеть не выходят. Прогоны на живых сетях (`run-live-*.ps1`) выходят в сеть и используют только новую пустую фразу.

## Отладка

Журнал отладки выключен, пока его не попросят: `GRINSIGHT_LOG=chain=debug,tor=info` (или `all=info`) перед запуском. Каждый процесс пишет свой файл в `GRINSIGHT_LOG_DIR` или в `%TEMP%\GrinSight-logs`. Подробно — [debug-log/README.md](debug-log/README.md).

## Правила

- Секреты (seed, пароли, ключи, контексты подписи) не печатать и не класть в журналы, ошибки и трассы.
- Правила спецификации меняются только новой редакцией.
- Каждое новое правило — с тестом и с намеренной поломкой кода, которую этот тест ловит.
- Линты `unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `arithmetic_side_effects`, `cast_possible_truncation` стоят в `deny`, `unsafe` запрещён.

# GrinSight — исходный код

Версия рабочей копии записана в `APP_VERSION` в [коде интерфейса](ui/app/src/lib.rs). Правила платежей и интерфейса лежат в [docs](docs/README.md), проектные решения и выпуски — в [Documents](../Documents/README.md).

## Что где

| Путь | Что это |
|---|---|
| `paycore/` | Платёжное ядро: журнал (`store`), ключи (`keys`), само ядро `Core` (`wallet`), прокладка JSON-RPC `paycore.*` (`bridge`), процесс кошелька `fly-paycore-host` (`host`), страж на DPAPI (`guard-os`) и порты к другим процессам (`*-pipe`, `*-port`, `mailbox`) |
| `chain/` | Программа цепи `fly-chain`: заголовки (`headers`), состояние на архивной точке (`state`), вершины публичных нод (`tips`), встроенный Tor (`tor`), проверка доказательства истории заголовков (`history-verify`, grin-rfcs#96), опытный `gpu-point` |
| `onion/` | Платежи на адрес Grin и с него через Tor: клиент Arti и onion-сервис адреса кошелька |
| `tor-bridges/` | Мосты Tor для трёх клиентов: строки пользователя, проверка и место в настройке Arti |
| `transport/` | Транспорт сообщений (Nostr через Tor) и адаптер `mailbox-nostr`; изменения описаны в `transport/README.md` |
| `ui/` | Интерфейс на Slint (`app`), канал к хосту (`host-link`), безопасное отображение чужих строк и сумм (`safe-display`), пропатченный рендерер (`patched`) |
| `update/` | Проверка подписанных выпусков |
| `android/` | Java-часть и ресурсы приложения Android |
| `installer/` | Установщик Windows (`grinsight.iss`) и переносной запускатель |
| `vendor/` | Крейты Grin и libwallet с патчем #844, закреплённые зависимости |
| `scripts/live/` | Прогоны тестов на Windows и на живых сетях (`run-windows-tests.ps1`, `run-transport-tests.ps1`, `run-live-*.ps1`) |
| `debug-log/` | Журнал отладки по частям (цепь, кошелёк, мост, хост, Nostr, Tor, onion, окно): включается переменной `GRINSIGHT_LOG`, см. [README](debug-log/README.md) |
| `tools-*` | Служебные программы: аудит исходников (`tools-audit`), выпуск (`tools-release`), доска (`tools-board`), обмен (`tools-exchange`) |
| `test-support/` | Общий код тестов |
| `web/dial` | Соединения веб-кошелька через шлюз (только wasm32-unknown-emscripten) |
| `docs/` | Спецификации, ADR и история прототипа — см. [указатель](docs/README.md) |

## Сборка

Сборочные скрипты лежат в корне `Source`, потому что на них по имени ссылаются установщик, сборка macOS в CI и скрипты подписи:

- Windows — `build-windows-release.ps1`;
- Linux — `build-linux.sh` (из Windows через WSL — `build-linux.ps1`);
- Android — `build-android.ps1`;
- macOS — `build-macos.sh`.

Зависимости собираются офлайн из `vendor-crates` по `.cargo/config.toml`; что нужно положить заранее, описано в [OFFLINE-RELEASE-INPUTS](../Documents/OFFLINE-RELEASE-INPUTS.md). Сборка Android ищет архивы Skia для arm64 и x86_64 в `C:\DHW\.toolchain\android-skia\0.157.0`. Другой корень кэша задаётся через `-SkiaCacheDirectory` или `GRINSIGHT_ANDROID_SKIA_CACHE`. Имена и контрольные суммы архивов закреплены в [stage-android-skia.ps1](stage-android-skia.ps1).

## Тесты

Тесты Windows запускают `scripts/live/run-windows-tests.ps1` (ядро и программа цепи) и `scripts/live/run-transport-tests.ps1` (транспорт и адаптер). Оба пишут журнал в `Source`, ничего не скачивают и в сеть не выходят. Прогоны на живых сетях (`run-live-*.ps1`) выходят в сеть и используют только новую пустую фразу.

## Отладка

Журнал отладки выключен, пока его не попросят: `GRINSIGHT_LOG=chain=debug,tor=info` (или `all=info`) перед запуском. Каждый процесс пишет свой файл в `GRINSIGHT_LOG_DIR` или в `%TEMP%\GrinSight-logs`. Подробно — [debug-log/README.md](debug-log/README.md).

## Правила

- Секреты (seed, пароли, ключи, контексты подписи) не печатать и не класть в журналы, ошибки и трассы.
- Правила спецификации меняются только новой редакцией.
- Каждое новое правило — с тестом и с намеренной поломкой кода, которую этот тест ловит.
- Линты `unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `arithmetic_side_effects`, `cast_possible_truncation` стоят в `deny`, `unsafe` запрещён.

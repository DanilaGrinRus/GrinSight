# GrinSight 0.5.4A · Release checklist / Подготовка выпуска

**In review.** This page tracks changes since [0.5.4](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.4) and the checks still needed for release. This draft contains documentation only.

**На проверке.** Здесь отмечены изменения относительно 0.5.4 и оставшиеся проверки. В черновике пока только документация.

## Changes / Изменения

| Area | English | Русский |
| --- | --- | --- |
| Sync | Try recently verified peers during discovery. Use connected peers for tip checks and independent time sources. | При поиске новых пиров подключаться к недавно проверенным. Сверять вершину у подключённых пиров и использовать независимые источники времени. |
| Recovery | Check the global balance of outputs, kernels, issuance and offset when the required proof pair is active. Preserve discovery of older outputs. | При обязательной паре доказательств сверять суммы выходов и ядер с эмиссией и смещением. Сохранить поиск старых выходов. |
| Payments | Improve manual receipt over Nostr and handling of repeated replies after interruptions. | Доработать ручной приём через Nostr и обработку повторных ответов после обрыва. |
| Connectivity | Improve Tor bridge selection and checks. Add an embedded I2P router for GlauxMail. | Улучшить выбор и проверку мостов Tor. Встроить маршрутизатор I2P для GlauxMail. |
| Android | Update background service handling and enlarge the launcher artwork. | Доработать фоновую службу и увеличить рисунок значка приложения. |

## Checks / Проверки

- [x] Package version ordering, including Android, Windows, macOS, DEB and RPM / Порядок версий пакетов для обновления с 0.5.4.
- [x] Offline release input tests and portable staging tests / Локальные тесты входных данных сборки и упаковки portable.
- [x] Repeat dependency preparation in a clean Linux environment on the same host / Повторная подготовка библиотек в чистой среде Linux на том же компьютере.
- [x] Verify the signed 0.5.4 baseline and all nine package records / Сверить подпись 0.5.4 и квитанции всех девяти файлов.
- [x] Run ten local Rust test suites / Прогнать десять локальных наборов тестов Rust.
- [ ] Review the source changes and repeat the dependency check on a separate trusted machine / Проверить изменения кода и повторить сверку зависимостей на отдельном доверенном стенде.
- [ ] Build the platform packages from one reviewed revision / Собрать пакеты из одной проверенной ревизии.
- [ ] Upgrade from 0.5.4 and verify profile data on each supported platform / Проверить обновление с 0.5.4 и сохранение профиля на каждой платформе.
- [ ] Check recovery, restarts and interrupted payments in the packaged apps / Проверить восстановление, перезапуск и прерывание платежей в готовых приложениях.
- [ ] Verify final build records, checksums and signatures / Сверить квитанции сборок, контрольные суммы и подписи.

The M5.1 bootstrap and GS-11 archive builder remain experimental and disabled by default.

Запуск с M5.1 и локальное обновление архива GS-11 остаются экспериментальными и по умолчанию выключены.

## Local test run / Локальный прогон

| Area / Область | Passed / Пройдено | Failed / Ошибки | Ignored / Пропущено |
| --- | ---: | ---: | ---: |
| Wallet and host / Кошелёк и хост | 391 | 0 | 17 |
| Chain / Цепь | 300 | 0 | 22 |
| Interface / Интерфейс | 545 | 0 | 1 |
| I2P and Tor | 17 | 0 | 2 |
| Nostr and messaging / Nostr и переписка | 94 | 0 | 7 |
| Board and exchange / Доска и биржа | 44 | 0 | 1 |
| **Total / Итого** | **1,391** | **0** | **50** |

This run used isolated test data. Packaged upgrades, live network scenarios and device checks remain separate.

Прогон выполнен на изолированных тестовых данных. Установка обновлений, работа в живой сети и проверки на устройствах учитываются отдельно.

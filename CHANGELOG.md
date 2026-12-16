# GrinSight changelog

## 0.5.4A · In review / На проверке

[Changes since v0.5.4](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.4...release/0.5.4A) · [Commit history](https://github.com/DanilaGrinRus/GrinSight/commits/release/0.5.4A) · [Build input checks](https://github.com/DanilaGrinRus/GrinSight/actions/workflows/check-release-inputs.yml)

### English

**On upgrade.** Entries you previously hid will be visible again. You can hide them again for each wallet. Your payment history is preserved.

**Before importing M5.1.** Manually importing the pair of header and kernel tree history files (.gsz and .gsk51) is irreversible for that profile. Once activated, the wallet cannot fall back to M5 on an error. Keep both original files together for recovery. A regular upgrade needs no import.

The wallet checks candidate outputs against its keys. An accidental match on someone else’s output no longer interrupts discovery. You can cancel before enabling a direct connection that discloses your IP. The wallet starts the next tip check while the previous result is still valid.

- **Sync.** GrinSight tries recent peers while discovering new ones. Connected peers can corroborate the tip. The clock check uses independent sources and keeps the Grin API as a fallback. The wallet waits for a current chain and a completed output search before showing a verified balance. [Tip selection](Source/docs/adr/P2P-tip-observation.ru.md) · [Time](Source/docs/adr/Independent-clock.ru.md)
- **Recovery.** With the required M3/M5 pair, the wallet checks the global sum of unspent outputs, kernels, issuance and kernel offset. Old outputs, including those created before the first hard fork, still need discovery. [Chain checks and recovery](Source/docs/GS-054A-history.md)
- **Payments and messages.** Updated manual Nostr receipt, retries after an interruption and relay handling. GlauxMail adds an embedded I2P router. The board and exchange handle interrupted requests and delayed replies. [Delivery](Source/docs/adr/ADR-054A-delivery.ru.md) · [I2P](Source/docs/adr/ADR-0.5.3B-I2P-GlauxMail.ru.md) · [Exchange](Source/docs/adr/ADR-054A-exchange.ru.md)
- **Android and Tor.** Revised bridge selection and connection checks, background service behaviour and the size of the launcher artwork. [Network settings](Source/docs/adr/ADR-bear-center.ru.md)
- **Builds.** Refreshed locked dependencies. The release branch records the source tree, package versions and Cargo dependency fingerprint in GitHub Actions. [Dependency decisions](Source/docs/adr/Dependency-refresh-054A.ru.md) · [Reproduction](Documents/OFFLINE-RELEASE-INPUTS.md)

### Русский

**При обновлении.** Если раньше вы скрыли историю, старые записи снова станут видны. Скрыть их можно заново для каждого кошелька. История платежей сохраняется.

**Перед импортом M5.1.** Ручной импорт пары файлов заголовков и истории дерева ядер (.gsz и .gsk51) необратим для этого профиля. После активации кошелёк не вернётся к M5 при ошибке. Сохраните оба исходных файла вместе для восстановления. Для обычного обновления импорт не требуется.

При поиске монет кошелёк сверяет найденный выход с ключами. Случайное совпадение у чужого выхода больше не прерывает поиск. Для прямого маршрута вернулось предупреждение о передаче IP с возможностью отмены. Обновление сверки вершины начинается заранее, пока действует предыдущий результат.

- **Синхронизация.** Кошелёк подключается к недавно проверенным пирам одновременно с поиском новых. Вершину можно сверить у подключённых пиров. Для проверки времени есть независимые источники и резервный Grin API. Статус «Проверено» ждёт актуальной цепи и окончания поиска выходов.
- **Восстановление.** При обязательной паре M3/M5 кошелёк сверяет общую сумму непотраченных выходов с ядрами, эмиссией и суммарным смещением. Сохраняется поиск старых выходов, включая созданные до первого хардфорка.
- **Платежи и переписка.** Доработаны ручной приём через Nostr, повторы после обрыва и работа с релеями. В GlauxMail встроен маршрутизатор I2P. Доска и биржа учитывают прерванные запросы и запоздалые ответы.
- **Android и Tor.** Изменены выбор и проверка мостов, работа фоновой службы. Увеличен рисунок значка в меню приложений.
- **Сборка.** Обновлены закреплённые версии зависимостей. Результаты проверки исходного дерева, номеров пакетов и отпечатка зависимостей доступны в GitHub Actions.

### Defaults / Штатные настройки

The standard build uses M3/M5 at height 4,149,868. It includes M6 and respects the profile's verification policy. Automatic startup with the embedded M5.1 pair and GS-11 archive builder are opt-in test features.

Штатная сборка использует M3/M5 на высоте 4 149 868. Встроенная M6 учитывает политику проверки профиля. [Автоматический запуск со встроенной M5.1](Source/docs/ADR-M51.ru.md) и [локальное обновление архива GS-11](Source/docs/ADR-GS11.ru.md) включаются отдельно для испытаний.

## 0.5.4

[Release notes / Заметки к выпуску](Documents/RELEASE-0.5.4.md) · [Published packages / Опубликованные пакеты](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.4)

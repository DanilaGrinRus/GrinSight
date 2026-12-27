**English** · [Русский](#русский)

# GrinSight 0.5.4

[Download](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.4) · [Verify](../VERIFY_EN.md) · [User guide](../HOW_IT_WORKS_EN.md) · [Proofs](../PROOFS_EN.md)

## Changes since 0.5.3B

- The connection centre shows how each service connects. Choose a Tor profile, check bridges and Nostr relays, inspect peer speeds and request replacements for slow peers. Direct connections to the classifieds board and exchange still require separate consent.
- Classifieds start enabled on new wallets. Existing wallets keep their settings. Publishing a listing still requires action by the owner.
- Payment details explain each stage. If a payment is uncertain, review the transaction before sending again.
- A contact card with an invitation accepts one request by default. Each card has its own adjustable limit. You can review and add an unfamiliar group member manually.
- The feed, instrument dashboard, receive screen and network settings have been redesigned. Choose from five colour schemes, including Aurora.
- The eye button and Ctrl+Shift+H on desktop hide personal information while keeping connection status visible. Lock the wallet before leaving the device. The privacy screen leaves the clipboard and system notifications unchanged.

## Release checks

- 1,196 tests passed, including 484 interface tests. 46 tests were skipped.
- The packaged wallet passed 133 checks on Windows portable, Linux and macOS on Apple silicon.
- The signed ARM64 APK passed installation and three launches in the emulator, including recovery of a stopped wallet process.
- Both APKs retain the 0.5.3B signing certificate. All nine files match the signed SHA-256 manifest. Windows portable 0.5.3B verified the new portable package.

This release was not tested on a physical Android phone. Windows and macOS packages have no Microsoft or Apple publisher certificate.

[SHA256SUMS.txt](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/SHA256SUMS.txt) · [SHA256SUMS.txt.sig](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/SHA256SUMS.txt.sig)

---

# Русский

[Скачать](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.4) · [Проверить](../VERIFY_RU.md) · [Руководство](../HOW_IT_WORKS_RU.md) · [Доказательства](../PROOFS_RU.md)

## Что изменилось после 0.5.3B

- В Центре связи видно, как подключена каждая служба. Можно выбрать профиль Tor, проверить мосты и реле Nostr, посмотреть скорость пиров и запросить замену медленных. Прямое подключение доски и биржи требует отдельного согласия.
- В новом кошельке доска включена по умолчанию. При обновлении сохраняется ваш выбор. Публикация объявлений по-прежнему требует действий владельца.
- В карточке операции показано, на каком этапе находится платёж. При неопределённом результате проверьте операцию перед повторной отправкой.
- Визитка с приглашением по умолчанию допускает один запрос. Лимит можно настроить отдельно для каждой визитки. В группе можно открыть карточку незнакомого участника и добавить его вручную.
- Переработаны «Лента» и «Прибор», окно получения и настройки сети. Доступны пять цветовых схем, включая «Сияние».
- Кнопка с глазом и Ctrl+Shift+H на компьютере скрывают личные данные, оставляя на экране состояние связи. Для защиты при уходе от устройства заблокируйте кошелёк. Режим скрытия не очищает буфер обмена и не выключает системные уведомления.

## Проверки выпуска

- Прошли 1 196 тестов, включая 484 проверки интерфейса. Пропущено 46 тестов.
- В Windows portable, Linux и macOS на Apple silicon упакованный кошелёк прошёл по 133 проверки.
- Подписанный APK ARM64 прошёл установку и три запуска в эмуляторе, включая восстановление остановленного процесса кошелька.
- Сертификаты обоих APK совпадают с 0.5.3B. Хеши всех девяти файлов совпали с подписанным списком SHA-256. Windows portable 0.5.3B проверила новый пакет portable.

На физическом Android-телефоне эту версию не проверяли. Пакеты для Windows и macOS без сертификатов издателя Microsoft и Apple.

[SHA256SUMS.txt](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/SHA256SUMS.txt) · [SHA256SUMS.txt.sig](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/SHA256SUMS.txt.sig)

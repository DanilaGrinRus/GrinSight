# GrinSight 0.5.5

[Скачать / Download](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.5) · [0.5.4A → 0.5.5](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.4A...v0.5.5)

<a id="ru"></a>
## Русский

- **Файл переноса профиля.** Откройте «Настройки → Восстановление → Файл переноса». Подтвердите пароль кошелька и задайте отдельный пароль для файла `.gst`. На Android выберите место сохранения в системном диалоге.
- **Синхронизация.** При перезапуске кошелёк проверяет сохранённые блоки параллельно с ограничением памяти. Поиск пиров начинается раньше. Если пиров недостаточно, кошелёк может обратиться к API Grin.
- **Проверка истории.** Добавлена поддержка GSZKR 0.4.6–0.4.8. Когда архив новее встроенного доказательства, кошелёк проверяет изменения локально. Сохранён поиск старых монет, включая награды до первого хардфорка.
- **Контакты и платежи.** У связанного контакта можно выбрать канал для конкретного перевода. Настройки Tor, Nostr и GlauxMail управляются раздельно. Кошелёк отличает подтверждение реле от ответа получателя.
- **Доска.** Скрытых авторов можно вернуть в список. Согласие на прямое подключение запоминается для конкретного кошелька.

**Важно.** В 0.5.5 доступно создание файла переноса. Импорта пока нет. Файл содержит историю, контакты, настройки, ключи связи и сохранённый токен биржи. Храните его отдельно от пароля. В нём нет слов восстановления и ключей траты. Для восстановления монет нужны слова кошелька.

**Проверки.** На Linux и macOS прошли по 136 сценариев. Подписанный APK ARM64 прошёл установку и три запуска на эмуляторе Android. Физический телефон для этой проверки не использовался. [Как проверить загрузку](../VERIFY_RU.md).

<a id="en"></a>
## English

- **Profile export.** Open Settings → Recovery → Transfer file. Confirm the wallet password and choose a separate password for the encrypted `.gst` file. On Android, select the destination in the system file picker.
- **Sync.** The wallet rechecks saved blocks in parallel with bounded memory on restart. Peer discovery starts earlier. Grin API nodes serve as a fallback when peer coverage is insufficient.
- **History verification.** GrinSight supports GSZKR 0.4.6–0.4.8. When the archive is newer than the embedded proof, the wallet verifies the changes locally. Recovery covers older outputs, including block rewards from before the first hard fork.
- **Contacts and payments.** Choose a payment channel for a linked contact. Configure Tor, Nostr and GlauxMail independently. The wallet distinguishes relay acknowledgement from the recipient's reply.
- **Classifieds.** Restore hidden authors and manage direct connection consent per wallet.

**Important.** Version 0.5.5 supports export only. The file contains history, contacts, settings, communication keys and any saved exchange token. Keep it separate from its password. It excludes recovery words and spending keys. You still need the wallet recovery words to recover coins.

**Checks.** Linux and macOS each passed 136 scenarios. The signed ARM64 APK passed installation and three launches on the Android emulator. This check did not use a physical phone. [Verify your download](../VERIFY_EN.md).

# GrinSight 0.4.8A

## English

- Nostr can be enabled and reconfigured while the wallet stays open. Separate payment and chat relay lists retain the previous list as the default for both when upgrading. Direct and SOCKS5 connections require separate consent before carrying contact payments.
- The main window, chat, transaction history and settings have a more compact layout. History includes a Canceled filter. The output picker uses checkboxes.
- Find old outputs opens beside Outputs on the main screen. It explains when an archive search helps, how much data it may need and where to follow progress.
- Contact verification in chat exchanges all six check words between wallets. Both sides need 0.4.8A or later and must save each other’s Grin address and Nostr key.
- Chat keeps your draft if the wallet cannot queue the message.

### Android acceptance

On a local Android 37 x86_64 emulator, we installed and opened 0.4.8A. Two test wallets checked Nostr activation, message retry and the six-word exchange using a local test relay. Native interface tests covered the draft and contact check.

## Русский

- Nostr можно включать и перенастраивать в открытом кошельке. Списки для платежей и переписки разделены. При обновлении прежний список сохраняется для обоих. Доставка платежей через прямое подключение или SOCKS5 требует отдельного разрешения.
- Главное окно, переписка, история и настройки стали компактнее. В истории появилась вкладка «Отменённые», в списке выходов — флажки выбора.
- «Поиск старых выходов» доступен рядом с «Выходами» на главном экране. Окно объясняет, когда помогает повторный поиск в архиве, сколько данных он может запросить и где смотреть прогресс.
- Сверка в переписке обменивается шестью контрольными словами. Для обмена обеим сторонам нужна версия 0.4.8A или новее. В каждом кошельке должны быть сохранены адрес Grin и ключ Nostr собеседника.
- Черновик сохраняется, если кошельку не удалось поставить сообщение в очередь.

### Приёмка Android

В локальном эмуляторе Android 37 x86_64 установили и запустили 0.4.8A. Два тестовых кошелька проверили включение Nostr, повтор отправки и обмен шестью словами через локальный тестовый релей. Нативные тесты интерфейса проверили черновик и кнопку сверки.

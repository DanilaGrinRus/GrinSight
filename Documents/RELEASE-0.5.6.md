# GrinSight 0.5.6

[Скачать / Download](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.6) · [0.5.5 → 0.5.6](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.5...v0.5.6)

<a id="ru"></a>
## Русский

**Перед обновлением сохраните резервную копию профиля.** Когда вы подтвердите переход на визитки v2, GrinSight 0.5.5 больше не сможет открыть этот профиль. Сам запуск 0.5.6 не включает переход. Файл переноса `.gst` пока можно только создать. Для восстановления монет сохраните слова кошелька.

- **Интерфейс.** На компьютере и телефоне теперь одна адаптивная раскладка. В разделе «Люди» поиск и фильтры находятся рядом. Из карточки контакта можно написать, отправить или запросить GRIN. В «Подробнее» сначала видны этапы синхронизации и время, затем технические данные.
- **Визитки и контакты.** Личная подписанная визитка открывается сразу с QR-кодом в разблокированном кошельке. Постоянный код приглашения можно сменить. При добавлении контакта сверьте шесть слов по отдельному каналу. Если сверены не все способы связи, кошелёк это покажет.
- **Оплата.** При отправке выберите канал вручную или оставьте «Авто». Среди доступных вариантов приоритет у Nostr, затем идёт адрес Grin через Tor. GlauxMail остаётся резервным способом связи.
- **Синхронизация.** В стандартном режиме нового кошелька синхронизация и Nostr подключаются напрямую. Пиры и реле видят ваш IP. Tor готовится параллельно для платежей по адресу и отправки транзакций в сеть. Явно выбранный режим «Всё через Tor» сохраняется. Обновлены поиск пиров, замена медленных узлов и распределение загрузки сегментов.
- **Доставка сообщений.** Реле Nostr получили больше времени на первое подключение через Tor. Диагностика различает задержку Tor, ошибку TLS и ответ самого реле.
- **Доска.** Для новых объявлений доступны 40 значков вместо загрузки фото. При повторной публикации старого объявления приложение предупредит об удалении фото из объявления. Копии на внешних серверах могут сохраниться.
- **Отрисовка.** На компьютере используется Skia с программным резервом. Для Linux x86_64 с glibc 2.39 и новее выбирайте основное издание. Для glibc 2.28–2.38 выбирайте файлы с `linux-compat` в названии и рецепт `PKGBUILD.compat`.

**Проверка цепи.** В Mainnet временно принимается только закреплённый комплект доказательств для блока 4 149 868. Корректные локальные стартовые точки кошелька сохраняются. Поиск старых монет, включая награды до первого хардфорка, остаётся доступен.

**Поставка.** Windows x64, macOS Apple Silicon, Linux x86_64 и Android ARM64. На Windows, macOS и обоих изданиях Linux пройдены наборы из 136 сценариев. Подписанный APK прошёл три запуска на эмуляторе. На физическом телефоне эту сборку не проверяли. [Проверить скачанный файл](https://github.com/DanilaGrinRus/GrinSight/blob/v0.5.6/Documents/VERIFY_RU.md).

<a id="en"></a>
## English

**Back up your profile before upgrading.** Once you confirm the switch to v2 contact cards, GrinSight 0.5.5 can no longer open that profile. Launching 0.5.6 alone does not trigger the upgrade. Profile transfer files (`.gst`) still support export only. Keep your recovery words to restore your coins.

- **Interface.** Desktop and mobile now share one responsive layout. Search and filters sit together in People. You can message someone, send GRIN or request a payment from their contact card. Details shows sync stages and timings above the technical data.
- **Contacts.** Your signed personal card opens directly to its QR code while the wallet is unlocked. You can rotate the reusable invitation code. Compare six words over a separate channel when adding a contact. The wallet indicates when only some channels have been verified.
- **Payments.** Choose a channel or use Auto. The order of preference among available options is Nostr, then a Grin address over Tor, with GlauxMail as a fallback.
- **Sync.** New wallets default to direct sync and direct Nostr. Peers and relays can see your IP. Tor starts in parallel for address payments and transaction broadcasts. An explicit choice to route everything through Tor is preserved. Peer discovery, slow peer replacement and distribution of segment downloads have been revised.
- **Message delivery.** Nostr relays have more time to connect over Tor on first use. Diagnostics distinguish Tor delays, TLS errors and relay responses.
- **Classifieds.** New listings offer 40 icons in place of photo uploads. The app warns you before republishing an older listing without its photos. Copies may remain on external servers.
- **Rendering.** Desktop builds use Skia with software fallback. On Linux x86_64, choose the standard edition for glibc 2.39 or later. For glibc 2.28–2.38, choose the `linux-compat` files and `PKGBUILD.compat`.

**Chain verification.** Mainnet currently accepts only the pinned proof set at block 4,149,868. Valid local checkpoints created by the wallet are still supported. The wallet can still find old coins, including block rewards from before the first hard fork.

**Packages.** Windows x64, macOS on Apple silicon, Linux x86_64 and Android ARM64. The 136-scenario suite passed on Windows, macOS and both Linux editions. The signed APK passed three launches on the Android emulator. This build was not tested on a physical phone. [Verify your download](https://github.com/DanilaGrinRus/GrinSight/blob/v0.5.6/Documents/VERIFY_EN.md).

# GrinSight · История изменений / Changelog

[Русский](README.ru.md) · [English](README.md) · [Коммиты по версиям / Commits by version](Documents/COMMITS.md)

Ссылки ведут на исходные теги, коммиты и сравнения соседних версий. Число коммитов включает изменения документации и сайта.

Links point to the original tags, commits and changes between versions. Counts include documentation and website updates.

## 0.6.9 · Быстрый поиск монет, GlauxMail и новый главный экран / Quick coin search, GlauxMail and a new main screen

[Заметки к выпуску](Documents/RELEASE-0.6.9.md#ru) · [Release notes](Documents/RELEASE-0.6.9.md#en) · [v0.6.8 → v0.6.9](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.8...v0.6.9)

Старые монеты находятся за секунды: сведения о них лежат в самой программе. Письма и платежи контактам первым несёт GlauxMail через I2P, Nostr в запасе. Человека можно добавить по имени, с каждым одна беседа рядом с деньгами. Главные действия стали сотами, вопросы ждут в ленте и в «Людях». Поиск Tor не замирает во время оплаты.

Old coins are found in seconds: what is needed to find them comes with the program. Letters and payments to contacts go first over GlauxMail on I2P, with Nostr in reserve. A person can be added by name, with one conversation each beside your money. The main actions are honeycomb cells, and questions wait in the feed and in People. The search for Tor goes on while a payment is open.

## 0.6.8 · Спокойные платежи, Tor сам и второй круг проверки / Calm payments, Tor by itself and two rounds of review

[Заметки к выпуску](Documents/RELEASE-0.6.8.md#ru) · [Release notes](Documents/RELEASE-0.6.8.md#en) · [v0.6.7 → v0.6.8](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.7...v0.6.8)

Новый блок больше не меняет статус платежей. Tor сам находит мосты и рабочий путь, а выбор вручную убран на второй план. Платёж текстом занимает три нажатия, «Вставить» есть на главном экране. При восстановлении можно назвать месяц создания кошелька и скачать меньше. С OrkoSwap можно вывести GRIN через Tor. Неверные часы больше не останавливают кошелёк. Весь код прочитан построчно в два круга.

A new block no longer changes the status of payments. Tor finds bridges and a working way by itself; choosing by hand moved to the back. Paying as text takes three presses, and “Paste” is on the main screen. When restoring you can name the month the wallet was made and download less. GRIN can be withdrawn from OrkoSwap over Tor. A wrong clock no longer stops the wallet. All of the code was read line by line in two rounds.

## 0.6.7 · Безопасность, поиск Tor и соты / Security, finding Tor and honeycomb buttons

[Заметки к выпуску](Documents/RELEASE-0.6.7.md#ru) · [Release notes](Documents/RELEASE-0.6.7.md#en) · [v0.6.6 → v0.6.7](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.6...v0.6.7)

Закрыты ошибки безопасности: чужая визитка могла сохраниться под именем вашего контакта, а кошелёк, восстановленный из слов, мог повторить прежний ключ. Кошелёк быстрее находит дорогу через Tor и сам ищет другую, если прежняя перестала отвечать. Скопированные слова остаются в буфере минуту. Кнопки стали сотами. Обновитесь.

Security errors are closed: a stranger’s card could be saved under the name of your contact, and a wallet restored from its words could repeat an earlier key. The wallet finds its way through Tor faster and looks for another one by itself when Tor stops answering. Copied words stay on the clipboard for a minute. The buttons are honeycomb cells. Please update.

## 0.6.6 · Спокойная главная и калькулятор / A calmer main screen and a calculator

[Заметки к выпуску](Documents/RELEASE-0.6.6.md#ru) · [Release notes](Documents/RELEASE-0.6.6.md#en) · [v0.6.5T → v0.6.6](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.5T...v0.6.6)

Главное окно стало уже и спокойнее: баланс не пропадает при новом блоке, правая часть сворачивается, рядом с курсом есть калькулятор. Платёж можно начать со списка контактов или без адреса. На доске есть вкладка «Люди», в окне биржи — расчёт по стакану. Для Mac теперь нужна macOS 26, пакеты есть для Apple silicon и Intel.

The main window is narrower and calmer: the balance stays when a block arrives, the right part folds, and there is a calculator beside the price. A payment can start from the list of contacts or without an address. The board has a People tab, and the exchange window counts along the order book. The Mac now needs macOS 26, with packages for Apple silicon and Intel.

## 0.6.5T · Простой вид и связь на Android / Simple view and a steady connection on Android

[Заметки к выпуску](Documents/RELEASE-0.6.5T.md#ru) · [Release notes](Documents/RELEASE-0.6.5T.md#en) · [v0.6.5 → v0.6.5T](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.5...v0.6.5T)

Кошелёк стал проще: главное на виду, редкое под «Ещё настройки», состояния платежа написаны обычными словами. На Android свёрнутый кошелёк не теряет связь, а пропущенные блоки загружаются быстрее. Появились темы «Лес» и «День», мост meek и отправка одного платежа через Tor. Окно для Mac написано заново на SwiftUI, ему нужны Apple silicon и macOS 14 или новее.

The wallet is simpler: what matters is in view, rare rows are under “More settings”, and payment states are in plain words. On Android a minimised wallet keeps its connection, and missed blocks download faster. There are the Forest and Day themes, the meek bridge, and sending a single payment over Tor. The Mac window is written anew in SwiftUI and needs Apple silicon and macOS 14 or later.

## 0.6.5 · Безопасность и Linux / Security and Linux

[Заметки к выпуску](Documents/RELEASE-0.6.5.md#ru) · [Release notes](Documents/RELEASE-0.6.5.md#en) · [v0.6.4 → v0.6.5](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.4...v0.6.5)

Чужой человек, который знает адрес, мог остановить открытый кошелёк испорченным платежом. На Linux не работали платежи по адресу через Tor. Обе ошибки исправлены, вместе с ними ошибки кассы, сделок, биржи и прямой почты. Обновитесь.

A stranger who knows the address could stop an open wallet with a malformed payment. On Linux, payments to an address over Tor did not work. Both faults are fixed, together with faults in the till, deals, the exchange and direct mail. Please update.

## 0.6.4 · Майнерам и кассе / For miners and the till

[Заметки к выпуску](Documents/RELEASE-0.6.4.md#ru) · [Release notes](Documents/RELEASE-0.6.4.md#en) · [v0.6.3 → v0.6.4](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.3...v0.6.4)

Касса может сама принимать оплату открытых заказов. Для майнеров есть раздел с выплатами пула, настройками и расчётом дохода. Оба автоприёма выключены, пока вы не включите их паролем. Исправлено 27 ошибок, найденных при проверке всех сценариев, и пропавшие знаки в китайском, японском и корейском.

The till can accept payments for open orders by itself. Miners get a section with pool payouts, settings and an income estimate. Both kinds of automatic acceptance stay off until you turn them on with your password. We fixed 27 faults found while checking every scenario, and the missing characters in Chinese, Japanese and Korean.

## 0.6.3 · Касса и сделки / Till and deals

[Заметки к выпуску](Documents/RELEASE-0.6.3.md#ru) · [Release notes](Documents/RELEASE-0.6.3.md#en) · [v0.6.2 → v0.6.3](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.2...v0.6.3)

В 0.6.2 касса и сделки на доске не работали: кошелёк отвечал на их запросы отказом. Не сохранялись и черновик объявления, поиски и отметка «Продано». Исправлено. Обычных платежей ошибка не касалась.

In 0.6.2 the till and the deals of the board did not work: the wallet refused their requests. The draft of a listing, saved searches and the "Sold" mark were not kept either. Fixed. Ordinary payments were not affected.

## 0.6.2 · Платежи, восстановление и касса / Payments, recovery and the till

[Заметки к выпуску](Documents/RELEASE-0.6.2.md#ru) · [Release notes](Documents/RELEASE-0.6.2.md#en) · [v0.5.6 → v0.6.2](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.6...v0.6.2) · [Все файлы / Downloads](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.2)

Одно поле «Кому», ожидание платежа до 7 дней, восстановление из файла переноса, режим кассы и сделки на доске. Интерфейс переведён на турецкий и испанский. Исправлено 62 ошибки, найденные при проверке собственного кода. Профиль, восстановленный из файла с прежними платежами, версия 0.5.6 не откроет.

One "To" field, payments that wait up to 7 days, restoring from a transfer file, a till mode and deals on the board. The interface is now also in Turkish and Spanish. 62 faults found in a review of our own code were fixed. A profile restored from a file with earlier payments cannot be opened in 0.5.6.

## 0.5.6 · Визитки v2, связь и синхронизация / Contact cards v2, connectivity and sync

[Заметки к выпуску](Documents/RELEASE-0.5.6.md#ru) · [Release notes](Documents/RELEASE-0.5.6.md#en) · [v0.5.5 → v0.5.6](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.5...v0.5.6) · [Все файлы / Downloads](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.6)

Один адаптивный интерфейс, подписанные визитки, выбор маршрута при оплате, обновлённый поиск пиров и отдельное издание для старых систем Linux. После подтверждённого перехода на визитки v2 профиль больше не откроется в 0.5.5.

One responsive interface, signed contact cards, payment channel selection, updated peer discovery and a separate build for older Linux systems. After you confirm the upgrade to v2 contact cards, the profile can no longer be opened in 0.5.5.

## 0.5.5 · Перенос профиля и платежи / Profile export and payments

[Заметки к выпуску](Documents/archive/RELEASE-0.5.5.md#ru) · [Release notes](Documents/archive/RELEASE-0.5.5.md#en) · [v0.5.4A → v0.5.5](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.4A...v0.5.5) · [Все файлы / Downloads](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.5)

Добавлен экспорт зашифрованного файла профиля. Обновлены проверка сохранённых блоков, поиск пиров и выбор канала платежа. Импорт .gst пока недоступен.

Encrypted profile export, parallel block checks on restart, earlier peer discovery and per-payment channel selection. Importing .gst files is not yet supported.

## 0.5.4A · Синхронизация, фото и обменник / Sync, photos and exchange

[Заметки к выпуску](Documents/archive/RELEASE-0.5.4A.md#ru) · [Release notes](Documents/archive/RELEASE-0.5.4A.md#en) · [v0.5.4 → v0.5.4A](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.4...v0.5.4A) · [Все файлы / Downloads](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.4A)

Точка Mainnet обновлена до блока 4 149 868. Кошелёк сверяет вершину у подключённых пиров и проверяет время отдельно. К объявлению можно прикрепить пять фото. Прямой опрос ответов требует согласия для конкретного объявления. Получение адресов пополнения других монет проверено на имитаторе OrkoSwap.

The Mainnet checkpoint now covers block 4,149,868. The wallet checks the tip with connected peers and verifies time separately. Listings can include up to five photos. Direct reply polling requires consent for that listing. Other-coin deposit addresses were tested with a simulated OrkoSwap server.

**При обновлении.** Если раньше вы скрыли историю, старые записи снова станут видны. Скрыть их можно заново для каждого кошелька. История платежей сохраняется.

**Перед импортом M5.1.** Ручной импорт пары файлов заголовков и истории дерева ядер (.gsz и .gsk51) необратим для этого профиля. После активации кошелёк не вернётся к M5 при ошибке. Сохраните оба исходных файла вместе для восстановления. Для обычного обновления импорт не требуется.

При поиске монет кошелёк сверяет найденный выход с ключами. Случайное совпадение у чужого выхода больше не прерывает поиск. Для прямого маршрута вернулось предупреждение о передаче IP с возможностью отмены. Обновление сверки вершины начинается заранее, пока действует предыдущий результат.

**On upgrade.** Entries you previously hid will be visible again. You can hide them again for each wallet. Your payment history is preserved.

**Before importing M5.1.** Manually importing the pair of header and kernel tree history files (.gsz and .gsk51) is irreversible for that profile. Once activated, the wallet cannot fall back to M5 on an error. Keep both original files together for recovery. A regular upgrade needs no import.

The wallet checks candidate outputs against its keys. An accidental match on someone else’s output no longer interrupts discovery. You can cancel before enabling a direct connection that discloses your IP. The wallet starts the next tip check while the previous result is still valid.

## 0.5.4 · Центр связи и диагностика

Центр связи показывает маршруты, мосты, реле и пиры. В деталях платежа виден текущий этап. Обновлены режим конфиденциальности и главный экран.

The connection centre shows routes, bridges, relays and peers. Payment details show the current stage. The privacy controls and home screen have been updated.

[v0.5.4](https://github.com/DanilaGrinRus/GrinSight/tree/v0.5.4) · [75489f5](https://github.com/DanilaGrinRus/GrinSight/commit/75489f5854833a4bb6ec534c3d01382d82bb1fc2) · [v0.5.3B → v0.5.4 · 2 commits](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.3B...v0.5.4) · [Подробности / Notes](Documents/archive/RELEASE-0.5.4.md)

## 0.5.3B · Приглашения и сетевые маршруты

Визитки поддерживают приглашения с отдельными лимитами. Для служб доступны разные маршруты. На Android ускорили загрузку блоков при медленных пирах.

Each contact card can carry an invitation with its own limit. Services can use separate routes. Android handles slow peers during catch-up.

[v0.5.3B](https://github.com/DanilaGrinRus/GrinSight/tree/v0.5.3B) · [8b7df96](https://github.com/DanilaGrinRus/GrinSight/commit/8b7df9624d4c663c70b692ec8fde88a0471425d6) · [v0.5.3A → v0.5.3B · 69 commits](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.3A...v0.5.3B) · [Подробности / Notes](Documents/archive/RELEASE-0.5.3B.md)

## 0.5.3A · Группы и мосты Tor

Добавили текстовые группы и получение мостов WebTunnel. Способы подключения к Tor можно проверять по выбору.

Added group text chats and WebTunnel bridge retrieval. Choose which Tor connection methods to test.

[v0.5.3A](https://github.com/DanilaGrinRus/GrinSight/tree/v0.5.3A) · [b4a8c66](https://github.com/DanilaGrinRus/GrinSight/commit/b4a8c668938cc738ca72ee3ba1216bb128734054) · [v0.5.3 → v0.5.3A · 21 commits](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.3...v0.5.3A) · [Подробности / Notes](Documents/archive/RELEASE-0.5.3A.md)

## 0.5.3 · Первый запуск и синхронизация

При первом запуске можно выбрать язык и подключения. Виден ход проверки цепи и время до готовности. Профилям можно давать имена.

Choose language and connections at first launch. Follow chain checks and the time to readiness. Profiles can be named.

[v0.5.3](https://github.com/DanilaGrinRus/GrinSight/tree/v0.5.3) · [bc7873f](https://github.com/DanilaGrinRus/GrinSight/commit/bc7873f9d6a82bef77da97692b582f905c65d524) · [v0.5.2C → v0.5.3 · 42 commits](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.2C...v0.5.3) · [Подробности / Notes](Documents/archive/RELEASE-0.5.3.md)

## 0.5.2C · Совместимость выходов и лента

Новые выходы используют стандартный путь grin-wallet m/0/0/n. В ленте видны траты в других программах. Сюда вошли изменения промежуточной 0.5.2B, отдельного публичного тега для неё нет.

New outputs use the standard grin-wallet path m/0/0/n. The feed shows spending from other apps. This includes the work on 0.5.2B, which has no separate public tag.

[v0.5.2C](https://github.com/DanilaGrinRus/GrinSight/tree/v0.5.2C) · [d3acf08](https://github.com/DanilaGrinRus/GrinSight/commit/d3acf0865f0084218066b0a2b9c82962330d1c07) · [v0.5.2A → v0.5.2C · 45 commits](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.2A...v0.5.2C) · [Подробности / Notes](Documents/archive/RELEASE-0.5.2C.md)

## 0.5.2A · Прибор и входящие

В главном окне появились отдельный блок входящих и четыре цветовые темы. Доска и обмен открываются отдельно от переписки.

The dashboard gained an inbox and four colour schemes. The board and exchange open separately from the conversation.

[v0.5.2A](https://github.com/DanilaGrinRus/GrinSight/tree/v0.5.2A) · [4ca1aa0](https://github.com/DanilaGrinRus/GrinSight/commit/4ca1aa03d0be21d8bf076497646504bf49248ece) · [v0.5.2 → v0.5.2A · 5 commits](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.2...v0.5.2A) · [Подробности / Notes](Documents/archive/RELEASE-0.5.2A.md)

## 0.5.2 · Проверка истории и обмен

Убрали прежнюю выборочную проверку истории. Пополнение и вывод на OrkoSwap доступны из главного окна.

Removed the previous sampling path for historical headers. OrkoSwap deposits and withdrawals are available from the home screen.

[v0.5.2](https://github.com/DanilaGrinRus/GrinSight/tree/v0.5.2) · [e687089](https://github.com/DanilaGrinRus/GrinSight/commit/e687089c4c06d7f4f1d9c3c6d02fd14985beced3) · [v0.5.1G → v0.5.2 · 25 commits](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.1G...v0.5.2) · [Подробности / Notes](Documents/archive/RELEASE-0.5.2.md)

## 0.5.1G · Проверка истории заголовков

В Mainnet встроена точка на высоте 4 134 220. Кошелёк проверяет доказательство RISC Zero для истории заголовков до этой точки.

Mainnet includes a starting point at height 4,134,220. The wallet verifies a RISC Zero receipt for the header history up to that point.

[v0.5.1G](https://github.com/DanilaGrinRus/GrinSight/tree/v0.5.1G) · [3f0c040](https://github.com/DanilaGrinRus/GrinSight/commit/3f0c0405c27033d5a68e9734faba4141621b5f80) · [v0.5.1 → v0.5.1G · 12 commits](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.1...v0.5.1G) · [Подробности / Notes](Documents/archive/RELEASE-0.5.1G.md)

## 0.5.1 · Автоприём и GlauxMail

Включили автоприём по умолчанию и добавили прямое подключение GlauxMail. На телефоне приём может продолжаться со свёрнутым окном.

Automatic receipt is on by default. GlauxMail can connect directly. On a phone, payments can arrive while the window is in the background.

[v0.5.1](https://github.com/DanilaGrinRus/GrinSight/tree/v0.5.1) · [7499c05](https://github.com/DanilaGrinRus/GrinSight/commit/7499c0549892c538ba75649900473e18ff8ded1d) · [v0.5.0 → v0.5.1 · 16 commits](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.0...v0.5.1) · [Подробности / Notes](Documents/archive/RELEASE-0.5.1.md)

## 0.5.0 · Платежи в переписке

В чате с контактом появились входящие платежи. Визитку можно передать текстом, файлом или QR-кодом. Доска сообщает об откликах.

Incoming payments appear in the conversation. Share a contact card as text, a file or a QR code. The board reports replies.

[v0.5.0](https://github.com/DanilaGrinRus/GrinSight/tree/v0.5.0) · [7ed011b](https://github.com/DanilaGrinRus/GrinSight/commit/7ed011b8984e1a44095df531137548fb71abca0e) · [v0.4.9C → v0.5.0 · 14 commits](https://github.com/DanilaGrinRus/GrinSight/compare/v0.4.9C...v0.5.0) · [Подробности / Notes](Documents/archive/RELEASE-0.5.0.md)

## 0.1.0 – 0.4.9C

Коммиты ранних версий собраны в [отдельном списке](Documents/COMMITS.md).

The commits of the early versions are in a [separate list](Documents/COMMITS.md).

# GrinSight 0.4.9A

## English

0.4.9A follows 0.4.9 (Windows and Android only) and adds Linux. macOS stays on 0.4.8A until its build is ready. It covers what changed since 0.4.8A.

### Connection

- On a Tor route the chain syncs directly again, as before 0.4.8C, and only transactions and messages go through Tor. Most Tor exits do not carry the Grin P2P port, so syncing through Tor was slow or stalled. The switch "Sync the Grin chain through Tor too" in the Network window keeps the 0.4.8C behaviour; a new route keeps the owner's choice.
- The connection check keeps Tor's directory for each way between checks and gives each way the time a cold start needs: Tor 120 s, obfs4 150 s, own bridges 180 s, Snowflake 300 s.
- Tor and Nostr share one Network window with two tabs; "Settings" next to "Check" in My details opens it. When Tor works only through Snowflake, the wallet says that it is slower and that Nostr can take up to five minutes.
- After the password the wallet asks whether to set up Tor and Nostr automatically; it opens meanwhile. Tor settings are back on the sign-in screen.

### Interface

- Instrument is now the only theme: a chain check scale above the balance, Tor and Nostr lamps that turn green only on evidence, and a hint for every state. Four colours: cyan, honey, black and white with black-and-gold buttons, and emerald. A saved older theme opens as Instrument in the nearest colour.
- Main window on a computer: chat, board, exchange and swaps live in two blocks with tabs on their frames - one under Payments, one below the columns showing what the first does not. Payments has three filters (outgoing, incoming, with contacts) and opens a payment's details in a window. Payment delivery stands by Send and Receive; the lamps stand by auto-receive.
- A waiting payment to a contact shows "Cancel the payment" as a button. Help shows the new main screen.
- Paying a contact: amount and Send, with "All options" for the fee, chosen outputs and other ways. "Ask for GRIN" from a contact makes an invoice for that contact. Receive is three tabs: my address, paste a text, invoice.
- The chat scrolls to the newest message after sending. The wide main window ends on one line while a payment waits.
- In-app updates and the check for new versions at startup are off on every platform until the packages are signed properly; the "Updates" button with the release page link stays.

### Sign-in and lock

- Opening retries the balance for up to two minutes instead of failing on the first slow round ("Balance unavailable").
- The wallet process answers the window between the steps of a sync round and stops at the next step on lock, so a quick lock and sign-in no longer hangs on "Opening…". Notifications of the finished steps are sent before such an answer.
- Starting is lighter: the chain process applies its kept blocks again at every start and used to rebuild the whole bitmap accumulator for each block (about 10 ms a block, tens of seconds of a busy processor after a day). It now rehashes only what a block changed, with the same roots checked for every block. The records for taking blocks back are kept for the last 7200 blocks instead of growing without end.
- Turning Tor off in the old place no longer locks the wallet: it says where Tor is switched and opens the Network window.

### Modules, off until enabled (0.4.9)

- **Classifieds board.** Listings over Nostr, each signed by a new key with proof of work; replies arrive in the listing's chat, where you can pass a contact card or offer a one-day GlauxMail channel. Over Tor; without Tor only with separate consent.
- **Exchange through OrkoSwap.** Sign-in with a required 2FA code; deposits and withdrawals as ordinary wallet payments whose amount, fee and expiry the wallet checks before signing. Only over Tor at the exchange's .onion address. Funds stay with the exchange during a deal; this is not an atomic swap. Limit orders come later.
- **Other coins.** TRON (TRX, USDT TRC-20) and Solana (SOL, USDC) receiving addresses from the same 24 words, without network or balance.
- GlauxMail invitations expire after 1, 7 or 30 days; older ones keep working.

### Checked

- Automated tests: the wallet worker and rounds, chain state (including the new accumulator against the node's own in random runs with rollbacks), chain pipe, chain unit tests on the test network, mailbox, host with the test chain and the exchange, exchange pipe and helper, board, 201 window tests and 264 layout checks; clippy and a release build check.
- The chain process ran on the main network without a wallet: it collected the state at block 4 127 760 and applied 3 510 blocks to the tip with every root checked against its header; after a restart the kept blocks were applied again and the tip was reached in 15 seconds.
- At build time the Windows and Linux (Debian 10) packages pass the wallet scenario; the APK is signed with the certificate of earlier releases.

### Not checked

- No independent human cryptographic audit.
- The APK has not run on a real phone. No macOS package of 0.4.9A.
- The main window layout, the colours and the lighter chain start were finished on 1-2 December; they passed the automated tests and the chain run above, and have not been tried on a live wallet with funds.
- SHA256SUMS.txt is published without the owner's signature until the owner signs it.
- Two history-transfer tests of the chain process fail the same way on 0.4.8B; they are skipped and will be fixed separately.

## Русский

0.4.9A выходит после 0.4.9 (только Windows и Android) и добавляет Linux. macOS остаётся на 0.4.8A, пока не готова её сборка. Здесь собраны изменения с 0.4.8A.

### Связь

- На маршруте Tor цепь снова синхронизируется напрямую, как до 0.4.8C, а через Tor идут только транзакции и сообщения. Большинство выходных узлов Tor не пропускают порт P2P Grin, поэтому синхронизация через Tor шла медленно или вставала. Переключатель «Синхронизировать цепочку Grin тоже через Tor» в окне «Сеть» сохраняет поведение 0.4.8C; новый маршрут сохраняет выбор владельца.
- Проверка подключения хранит каталог Tor для каждого способа между проверками и даёт каждому способу время на первый запуск: Tor 120 с, obfs4 150 с, свои мосты 180 с, Snowflake 300 с.
- Tor и Nostr — в одном окне «Сеть» с двумя вкладками, его открывают «Настройки» рядом с «Проверить» в «Моих реквизитах». Если Tor работает только через Snowflake, кошелёк предупреждает, что это медленнее и Nostr может подключаться до пяти минут.
- После пароля кошелёк спрашивает, настроить ли Tor и Nostr автоматически, и при этом уже открывается. Настройки Tor вернулись на экран входа.

### Интерфейс

- «Прибор» теперь единственная тема: шкала проверки цепи над балансом, лампы Tor и Nostr, которые горят зелёным только по факту, и подсказка на каждый случай. Четыре расцветки: голубая, «Мёд», чёрно-белая с чёрно-золотыми кнопками и «Изумруд». Сохранённая прежняя тема открывается как «Прибор» в ближайшей расцветке.
- Главное окно на компьютере: переписка, доска, биржа и свопы — в двух блоках со вкладками на рамке: один под «Операциями», второй под колонками, и он показывает то, что не открыто в первом. У «Операций» три фильтра (исходящие, входящие, с контактами), а нажатие на операцию открывает её подробности в окне. «Доставка платежей» стоит у кнопок «Отправить» и «Получить», лампы — у «Автоприёма».
- У ожидающего платежа контакту «Отменить платёж» — видимая кнопка. Справка показывает новое главное окно.
- Платёж контакту: сумма и «Отправить», а комиссия, выбор выходов и другие способы — в «Все варианты». «Запросить GRIN» у контакта делает счёт для этого контакта. «Получить» — три вкладки: мой адрес, вставить текст, счёт.
- Переписка прокручивается к новому сообщению после отправки. Широкое главное окно заканчивается одной линией, пока ждёт платёж.
- Встроенное обновление и проверка новых версий при запуске отключены на всех системах, пока пакеты не подписаны как следует; кнопка «Обновления» со ссылкой на страницу выпуска осталась.

### Вход и выход

- Открытие повторяет запрос баланса до двух минут, а не сдаётся на первом медленном круге («Баланс недоступен»).
- Процесс кошелька отвечает окну между шагами круга синхронизации и при блокировке останавливается на следующем шаге, поэтому быстрый выход и вход больше не зависают на «Открываю…». Уведомления о завершённых шагах приходят раньше такого ответа.
- Запуск стал легче: процесс цепи при каждом запуске заново применяет сохранённые блоки и раньше для каждого блока пересобирал весь накопитель битовой карты (около 10 мс на блок, десятки секунд занятого процессора после суток работы). Теперь он перехеширует только то, что блок изменил; корни по-прежнему сверяются у каждого блока. Записи для отката блоков хранятся для последних 7200 блоков, а не растут без конца.
- Выключение Tor в прежнем месте больше не блокирует кошелёк: он говорит, где переключается Tor, и открывает окно «Сеть».

### Модули, выключенные до включения (0.4.9)

- **Доска объявлений.** Объявления через Nostr, каждое подписано новым ключом, с доказательством работы; отклики приходят в переписку по объявлению, откуда можно передать визитку или предложить канал GlauxMail на 1 день. Через Tor; без Tor — только с отдельного согласия.
- **Обмен через OrkoSwap.** Вход с обязательным кодом 2FA; ввод и вывод обычными платежами, сумму, комиссию и срок которых кошелёк сверяет до подписи. Только через Tor на адрес .onion биржи. На время сделки деньги у биржи, это не атомарный обмен. Лимитные заявки — позже.
- **Другие монеты.** Адреса для приёма TRON (TRX, USDT TRC-20) и Solana (SOL, USDC) из тех же 24 слов, без сети и баланса.
- Приглашения GlauxMail со сроком 1, 7 или 30 дней; прежние продолжают работать.

### Проверено

- Автоматические тесты: процесс кошелька и круги, состояние цепи (в том числе сверка нового накопителя с накопителем ноды на случайных прогонах с откатами), канал цепи, модульные тесты цепи на тестовой сети, почтовый ящик, хост с тестовой цепью и обменом, канал и помощник обмена, доска, 201 тест окна и 264 проверки вёрстки; clippy и проверка выпускной сборки.
- Процесс цепи прогнан на основной сети без кошелька: он собрал состояние на блоке 4 127 760 и применил 3 510 блоков до вершины, сверяя каждый корень с заголовком; после перезапуска сохранённые блоки применены заново, вершина достигнута за 15 секунд.
- При сборке пакеты Windows и Linux (Debian 10) проходят сценарий кошелька; APK подписан сертификатом прежних выпусков.

### Не проверено

- Независимого криптографического аудита человеком не было.
- APK не запускали на настоящем телефоне. Пакета 0.4.9A для macOS нет.
- Раскладка главного окна, расцветки и облегчённый запуск цепи доделаны 1–2 декабря; они прошли автоматические тесты и прогон цепи выше, на живом кошельке с деньгами их не пробовали.
- SHA256SUMS.txt опубликован без подписи владельца, пока владелец его не подпишет.
- Два теста переноса истории в процессе цепи так же падают на 0.4.8B; они пропущены и будут исправлены отдельно.

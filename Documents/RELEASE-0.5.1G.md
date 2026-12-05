# GrinSight 0.5.1G

## Русский

0.5.1G идёт за 0.5.1 на Windows, Linux, Android и macOS (Apple silicon). Ниже собраны все заметные изменения с 0.5.0: то, что вышло в 0.5.1, и то, что добавила 0.5.1G.

Главное в 0.5.1G — проверенная точка старта. Новый кошелёк Mainnet начинает с высоты 4 134 220. Её сопровождает доказательство с нулевым разглашением (RISC Zero) для всей истории заголовков от первого блока. Кошелёк проверяет его сам, на процессоре устройства, без сети и без доверия к тому, кто собрал пакет.

### Цепь и проверка

- **Точка старта с доказательством (ZeroRisk).** Квитанция RISC Zero на 250 318 байт встроена в пакет. Она связывает genesis Mainnet, высоту, хеш, накопленную работу и корень PMMR точки. На чистом профиле процесс цепи проверяет квитанцию до первой установки и хранит две копии. Дальше якорь продвигается по проверенным заголовкам. После перезапуска журнал проверяется заново, оборванный хвост отбрасывается. Любой из двух пар «точка и журнал» достаточно для восстановления.
- **Восстановление после сбоев.** Повторный импорт точки не стирает уже проверенное продолжение. Реорганизация готовит замену журнала по частям, а прежний журнал остаётся до проверки новой вершины. Пока ветка меняется, повторная отправка подписанных транзакций приостанавливается и затем продолжается.
- **Архив.** Кусок состояния, прошедший проверку узла, но не применившийся здесь, запрашивается у другого пира, а не останавливает архив. Три нечитаемые копии одного куска по-прежнему останавливают сборку. После сна компьютера или заморозки процесса пиры не отключаются за собственное молчание программы.
- **Закрытие.** Перед выходом процесса цепи поток отправки транзакций останавливается и дожидается завершения. В первом кандидате на Android ARM64 при закрытии бывал аварийный сигнал FORTIFY.

### Tor и связь

- **Мосты WebTunnel** рядом с obfs4 и Snowflake. Строку моста от Tor Project вставляют целиком, вместе с `url=…`.
- **Мосты без молчаливого отката.** Режим мостов требует хотя бы одну допустимую строку выбранного транспорта. Без неё Tor не запускается без мостов. Нечитаемый старый файл настроек оставляет маршрут в ожидании выбора.
- **Холодный старт Snowflake** получает до 300 секунд везде, где нужен Tor: проверка маршрута, цепь, отправка, onion-служба и транспорт.
- **Повторный запуск Tor.** После трёх подряд временных сетевых ошибок клиент Tor цепи перезапускается.
- **Проверка маршрута** спрашивает узел Grin дважды с паузой 10 секунд. В список проверенных попадают только релеи Nostr, ответившие оба раза.
- **Android.** Окно отличает закрытый канал к хосту от долгого ответа и переподключается к заблокированному хосту без повтора платежа и пароля. Служба кошелька читает события всегда, поэтому уведомления доски приходят.

### GlauxMail (0.5.1)

GlauxMail — прямое соединение двух кошельков без Tor и без ретрансляторов. Контакт при этом видит IP-адрес владельца.

- **Работает на всех системах.** «Включить приём» больше не просит IP и порт. Кошелёк сам находит адрес: публичный IPv4, порт на роутере (UPnP, затем NAT-PMP), IPv6 или локальную сеть.
- **Пробивка NAT по UDP**, если ни один адрес не отвечает. Кошельки договариваются через Nostr под отдельным ключом, выведенным из ключей GlauxMail.
- **Локальная сеть.** Контакты в одной сети находят друг друга. На Android кошелёк теперь держит блокировку групповой рассылки Wi-Fi и слышит их.
- **Визитка `glaux4:`** несёт до четырёх адресов под одной подписью.

### Платежи

- **Автоприём включён по умолчанию** (0.5.1). Выключение кошелёк запоминает.
- **Отправка** (0.5.1). «Отправить всё», процент от доступного, кнопки 10 % и 25 %, не больше девяти знаков после запятой.
- **Карточка платежа.** Любую строку в «Все операции» можно открыть. Раздел «Дополнительно» показывает:
  - ID ядра (kernel excess);
  - Slate ID и ID операции;
  - коммитмент выхода и комиссию;
  - блок, найденный поиском давних денег.
- **Проверки перед подписью.** Оплата счёта требует явного потолка комиссии. Консолидация и отзыв передают подтверждённые входы, сумму и комиссию и сверяются в том же запросе, что и подпись.
- **Счета между двумя GrinSight.** Отмена, возврат оплаты и перезапуск получателя проверены на двух кошельках.

### Интерфейс

- **Главный экран.**
  - «Отправить» и «Получить» стоят сверху.
  - Под ними ряд доставки: Tor или «Вручную», кнопка GlauxMail и кнопка «Доска и биржа».
  - Цена GRIN на бирже показана рядом, отдельно от кнопки.
  - Вместо слова GRIN у баланса стоит знак Grin.
  - Строка синхронизации стала короче, подробности открываются по «Детали синхронизации».
  - «Найти свои выходы» открывает поиск непотраченных выходов.
- **Окно «Доска и биржа».** Это отдельное окно, которое двигается независимо от главного. Вкладки: доска, биржа, свопы. Терминал биржи, вход и согласие на модуль открываются в нём же.
- **Биржа OrkoSwap.**
  - Без аккаунта есть «Посмотреть»: рынок виден без входа.
  - «Войти в OrkoSwap» открывает компактную форму входа.
  - «Создать аккаунт» показывает адрес биржи (.onion) для Tor Browser. Ссылка исчезает, как только начат ввод.
  - «Как это устроено» открывается отдельным окном.
  - Выход из OrkoSwap отдельно подтверждает, что сессия на сервере закрыта.
- **Ввод 24 слов на компьютере.** Вместо одного поля 24 пронумерованные клетки. Список, вставленный в любую клетку, сам встаёт по порядку: с номерами, запятыми или переносами строк. Пробел и Enter переводят курсор на следующую клетку.
- **Неполадки → «Логи».** Каждая ошибка сеанса показана одной строкой: источник, время первого и последнего раза, сколько раз повторилась. Повторы не плодят строк. Логи копируются текстом, на диск не пишутся. Там же «Отчёт об ошибках»: эпизоды сбоев, их начало и снятие.
- **Справка в виде вопросов.** У каждой темы есть кнопка «Показать», которая ведёт к нужному месту.
- **Переписка** (0.5.1). Контакт с новыми сообщениями подсвечен их числом, такие контакты идут первыми. Счётчик не теряет сообщения, пришедшие до первого обновления окна.
- **Телефон.** «Мои реквизиты» рядом с балансом раскрывают полный адрес и ключ Nostr, у каждого есть копирование и QR-код.
- **Сохранение файлов.** «В файл» у визитки и QR-картинки открывает системное «Сохранить как».

### Безопасность

- На Android фраза восстановления, `nsec` и закрытые ключи других монет показываются без кнопки копирования. Пока они на экране, окно закрыто для снимков, на Android 13+ — и для списка недавних приложений.
- Экспорт файлов на Android пишет только в документ, выбранный системным обработчиком.
- При недоступном ключе Keystore создание и открытие кошелька ждут восстановления ключа устройства.

### macOS

- Начиная с этой версии пакет macOS собирается только для Apple silicon (arm64), как было объявлено в 0.5.0.
- В пакет macOS вошёл помощник мостов Lyrebird: мосты obfs4, Snowflake и WebTunnel теперь есть и на macOS.

### Проверено

- **Тесты окна.** 259 тестов окна и 357 тестов с проверкой вёрстки, clippy без ошибок. Отдельно проверены вставка 24 слов в любую клетку, вход на биржу, ссылка «Создать аккаунт», «Логи» и карточка платежа с ID ядра.
- **Тесты ядра.** Мост (99 тестов), ядро кошелька (89) и процесс цепи (133 теста fly-chain на снимке кандидата).
- **Живая проверка выпускных пакетов** (третий кандидат, дерево Source `d9f21e5`):
  - Mainnet без средств: от встроенной точки 4 134 220 до вершины 4 136 908 за 185 с, поиск по 4 603 частям за 371 с, повторное открытие на вершине за 16 с;
  - платёж в Testnet: 0.01 tGRIN подтверждён в блоке через 203 с, после повторного открытия обоих кошельков всё на месте;
  - Windows: переносная версия поверх 0.5.1, обе версии доходят до главного экрана, профиль сохраняется целиком;
  - Linux: deb поверх 0.5.1 с тем же профилем, rpm проходит запуск;
  - Android: обновление поверх 0.5.1, по 6 закрытий без сбоя на ARM64 и x86_64, перенос якоря офлайн;
  - macOS: сценарий 125/125, все 250 318 байт доказательства сверены в пакете, переход с 0.5.1 сохраняет профиль.

### Не проверено

- Мосты obfs4 и Snowflake на настоящем телефоне ARM64. Эмулятор не запускает помощника мостов под трансляцией ARM64.
- GlauxMail между двумя настоящими сетями: порт на настоящем роутере, пробивка через настоящие NAT, IPv6.
- Независимого криптографического аудита человеком не было.

## English

0.5.1G follows 0.5.1 on Windows, Linux, Android and macOS (Apple silicon). Below are all notable changes since 0.5.0: what shipped in 0.5.1 and what 0.5.1G adds.

The main change in 0.5.1G is a proven starting point. A new Mainnet wallet starts at height 4,134,220. That point comes with a zero-knowledge proof (RISC Zero) of the whole header history from the first block. The wallet checks the proof itself, on the device's CPU, without the network and without trusting whoever built the package.

### Chain and verification

- **A starting point with a proof (ZeroRisk).** A 250,318-byte RISC Zero receipt is built into the package. It binds Mainnet's genesis to the point's height, hash, accumulated work and PMMR root. On a fresh profile the chain process checks the receipt before first use and keeps two copies. From there the anchor moves forward with verified headers. After a restart the log is checked again and a torn tail is dropped. Either of the two point-and-log pairs is enough to recover.
- **Recovery after faults.** Importing the point again no longer erases an already verified continuation. A reorganisation prepares the replacement log in parts, and the old log stays until the new tip is verified. While the branch changes, rebroadcasting signed transactions pauses and then resumes.
- **Archive.** A state segment that passed the node's check but could not be applied here is asked from another peer instead of stopping the archive. Three unreadable copies of one segment still stop the collection. After the computer sleeps or the process is frozen, peers are no longer dropped for the program's own silence.
- **Shutdown.** Before the chain process exits, the transaction sender thread is stopped and joined. The first candidate sometimes raised a FORTIFY abort on Android ARM64 at close.

### Tor and connection

- **WebTunnel bridges** next to obfs4 and Snowflake. Paste the bridge line from Tor Project as a whole, including `url=…`.
- **Bridges without silent fallback.** Bridge mode needs at least one valid line of the chosen transport. Without one, Tor does not start without bridges. An unreadable old settings file leaves the route waiting for a choice.
- **Snowflake cold start** gets up to 300 seconds wherever Tor is needed: the route check, the chain, sending, the onion service and the transport.
- **Tor restart.** After three consecutive temporary network errors, the chain's Tor client restarts.
- **The route check** asks a Grin node twice, 10 seconds apart. Only Nostr relays that answered both times count as checked.
- **Android.** The window tells a closed host channel from a slow reply and reconnects to the locked host without repeating a payment or the password. The wallet service always reads its events, so board notices arrive.

### GlauxMail (0.5.1)

GlauxMail is a direct connection between two wallets, without Tor and without relays. The contact sees the owner's IP address.

- **On every system.** "Enable listener" no longer asks for an IP and a port. The wallet finds an address itself: a public IPv4 address, a router port (UPnP, then NAT-PMP), IPv6 or the local network.
- **NAT punching over UDP** when no address answers. The wallets agree over Nostr under a separate key derived from the GlauxMail keys.
- **Local network.** Contacts on the same network find each other. On Android the wallet now holds the Wi-Fi multicast lock, so it hears them.
- **A `glaux4:` card** carries up to four addresses under one signature.

### Payments

- **Unattended receive is on by default** (0.5.1). Switching it off is kept.
- **Sending** (0.5.1). "Send all", a percentage of what can be spent, 10 % and 25 % buttons, and at most nine decimal places.
- **Payment card.** Any row of All payments opens its card. "Technical details" shows:
  - the kernel ID (kernel excess);
  - the slate ID and the operation ID;
  - the output commitment and the fee;
  - the block found by the search for old money.
- **Checks before signing.** Paying an invoice requires an explicit fee ceiling. Consolidation and take-back pass the confirmed inputs, amount and fee, which are checked in the same request as the signature.
- **Invoices between two GrinSight wallets.** Cancelling, refunding a payment and restarting the receiver were tested with two wallets.

### Interface

- **Main page.**
  - Send and Receive are at the top.
  - Under them is the delivery row: Tor or By hand, a GlauxMail button and a "Board and exchange" button.
  - GRIN's exchange price stands next to them, apart from the button.
  - The Grin sign replaces the word GRIN by the balance.
  - The sync line is shorter, and Sync details holds the rest.
  - "Find my outputs" opens the rescan of unspent outputs.
- **The "Board and exchange" window.** It is a separate window that moves independently of the main one. Tabs: board, exchange, swaps. The exchange terminal, sign-in and module consent open in that same window.
- **OrkoSwap exchange.**
  - Without an account, "Have a look" shows the market without signing in.
  - "Sign in to OrkoSwap" opens a compact sign-in form.
  - "Make an account" shows the exchange's .onion address for Tor Browser. The link disappears once typing starts.
  - "How it works" opens in a window of its own.
  - Signing out of OrkoSwap separately confirms that the server session is closed.
- **Entering the 24 words on a computer.** Instead of one box there are 24 numbered cells. A list pasted into any cell falls into place by itself, with numbers, commas or line breaks. Space and Enter move the cursor to the next cell.
- **Problems → "Logs".** Every error of the session is one line: its source, when it was first and last seen, and how many times it repeated. Repeats add no lines. The logs copy as text and are never written to disk. The error report is there too: fault episodes, when they began and when they cleared.
- **Help as questions.** Each topic has a "Show" button that leads to the right place.
- **Chat** (0.5.1). A contact with new messages shows their count and comes first. The counter no longer misses messages that arrived before the window first refreshed.
- **Phone.** "My details" beside the balance opens the full address and Nostr key, each with copy and QR buttons.
- **Saving files.** "To a file" for the contact card and the QR picture opens the system's "Save as".

### Security

- On Android the recovery phrase, the `nsec` and other coins' private keys are shown without a copy button. While they are on screen, the window is closed to screenshots and, on Android 13+, to the recent-apps preview.
- File export on Android writes only to a document chosen through the system handler.
- When the Keystore key is unavailable, creating and opening a wallet waits until the device key is back.

### macOS

- From this release the macOS package is built for Apple silicon (arm64) only, as announced in 0.5.0.
- The macOS package now carries the Lyrebird bridge helper, so obfs4, Snowflake and WebTunnel bridges work on macOS too.

### Checked

- **Window tests.** 259 window tests and 357 tests with the layout audit; clippy has no errors. Separate tests cover pasting the 24 words into any cell, exchange sign-in, the "Make an account" link, Logs and the payment card with the kernel ID.
- **Core tests.** The bridge (99 tests), the wallet core (89) and the chain process (133 fly-chain tests on the candidate snapshot).
- **Live checks of the release packages** (third candidate, Source tree `d9f21e5`):
  - Mainnet without funds: from the built-in point 4,134,220 to tip 4,136,908 in 185 s, a search over 4,603 parts in 371 s, and reopening at the tip in 16 s;
  - a Testnet payment: 0.01 tGRIN confirmed in a block after 203 s, intact after both wallets reopened;
  - Windows: the portable package over 0.5.1, both versions reach the main window, and the profile is kept whole;
  - Linux: the deb over 0.5.1 with the same profile, and the rpm passes its start;
  - Android: an upgrade over 0.5.1, 6 clean closes on each of ARM64 and x86_64, and the anchor moved offline;
  - macOS: the 125/125 scenario, all 250,318 bytes of the proof checked in the package, and the move from 0.5.1 keeps the profile.

### Not checked

- obfs4 and Snowflake bridges on a real ARM64 phone. The emulator cannot run the bridge helper under ARM64 translation.
- GlauxMail between two real networks: a port on a real router, punching through real NATs, IPv6.
- No independent human cryptographic audit.

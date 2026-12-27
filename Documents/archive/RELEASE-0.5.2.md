# GrinSight 0.5.2

## What is new since 0.5.1G

- **The exchange from the main screen.** "Add funds" and "Withdraw funds" open a small window over the main one instead of the terminal: the amount or a share of it (10 %, 25 %, a percentage, "Deposit all" with the network fee taken out of the sum), the steps of the transfer and its confirmation. The buttons no longer come and go: when a step cannot go now, the line under them says why. A request made while the exchange is busy goes at the first chance, and you still confirm it.
- **OrkoSwap terminal.** My orders under the order book; "Deposits and withdrawals" as a list of their own. "Direct connection" next to the Tor lamp reaches only the exchange without Tor, after a confirmation; "Back to Tor" returns at once. "Make an account" opens a window with the exchange's .onion address and a Copy button.
- **Board.** An address book of people who chose to be found: a name and a few words, no message key and no wallet address published; contacts are exchanged in the private reply. The board is a tab beside the exchange and opens in a window of its own with its feed. 117 places in seven languages.
- **GlauxMail.** A direct channel from a conversation: the invitation goes as a message after you see which address the contact will learn. GlauxMail in three steps, every refusal says why, and it can run beside Tor if you agree.
- **Contacts.** The contact book can be saved with its conversations, with a file password or without one, and brought back; a conversation can be cleared on this device. After the automatic contact check you confirm the identity yourself.
- **Chain.** Twelve peers while the blocks catch up with the tip (about twice as fast in our measurement; a phone keeps eight). The search for old money skips empty stretches and passes over the state fewer times. The sampled history proof (GSHP1) left the build: the start is gated by the ZeroRisk receipt and the chain program is about 16 MB smaller. Every stage of synchronisation is measured in the chain journal.
- **Interface.** "Manage coins" and "Find coins"; Sync details under Auto-receive; messages show their local date and time; buttons never wrap or cut their labels.

A profile with archived or cleared conversations does not open in 0.5.1G and earlier.

## Tested, and not

Tested: automated tests of the core, the chain process, delivery, the board and the exchange; 266 window tests and 362 layout tests; at build time the Windows and Linux (Debian 10) packages pass the wallet scenario, the macOS package is built and checked on Apple silicon; the APK signature is matched against earlier releases.

Not tested: Tor bridges on a real ARM64 phone; GlauxMail between two real networks; deposits and withdrawals on OrkoSwap with real funds in this build; no independent human cryptographic audit.

---

# GrinSight 0.5.2 (русский)

## Что нового с 0.5.1G

- **Биржа с главного экрана.** «Пополнить» и «Вывести» открывают небольшое окно поверх главного, а не терминал: сумма или её доля (10 %, 25 %, процент, «Пополнить всё» с вычетом комиссии сети из суммы), ход перевода и его подтверждение. Кнопки больше не пропадают: если шаг сейчас невозможен, под ними написано почему. Запрос, сделанный, пока биржа занята, уходит при первой возможности, а подтверждаете его по-прежнему вы.
- **Терминал OrkoSwap.** «Мои заявки» под стаканом, «Пополнения и выводы» — отдельным списком. «Прямое подключение» рядом со статусом Tor после подтверждения подключает без Tor только биржу; «Вернуть Tor» возвращает всё сразу. «Создать аккаунт» открывает окно с адресом биржи .onion и кнопкой «Копировать».
- **Доска.** Адресная книга людей, которые сами захотели, чтобы их нашли: имя и пара слов, без ключа сообщений и без адреса кошелька; контакты передаются в личном ответе. Доска — вкладка рядом с биржей и открывается отдельным окном со своей лентой. 117 мест на семи языках.
- **GlauxMail.** Прямой канал из переписки: приглашение уходит сообщением после того, как вы увидите, какой адрес узнает собеседник. GlauxMail в три шага, каждый отказ объясняется, по вашему согласию работает рядом с Tor.
- **Контакты.** Книгу контактов можно сохранить вместе с перепиской, с паролем файла или без, и вернуть; переписку можно очистить на этом устройстве. После автоматической проверки контакта личность подтверждаете вы сами.
- **Цепь.** Двенадцать узлов, пока блоки догоняют вершину (в нашем замере примерно вдвое быстрее; телефон оставляет восемь). Поиск давних денег пропускает пустые участки и реже проходит по состоянию. Выборочное доказательство истории (GSHP1) ушло из сборки: старт закрыт квитанцией ZeroRisk, программа цепи стала меньше примерно на 16 МБ. Каждый этап синхронизации замеряется в журнале цепи.
- **Интерфейс.** «Управление монетами» и «Найти монеты»; «Детали синхронизации» под «Автоприёмом»; у сообщений местные дата и время; надписи на кнопках не переносятся и не обрезаются.

Профиль с архивной или очищенной перепиской не открывается в 0.5.1G и раньше.

## Проверено и нет

Проверено: автоматические тесты ядра, процесса цепи, доставки, доски и биржи; 266 тестов окна и 362 теста раскладки; при сборке пакеты Windows и Linux (Debian 10) проходят сценарий кошелька, пакет macOS собирается и проверяется на Apple silicon; подпись APK сверяется с прежними выпусками.

Не проверено: мосты Tor на настоящем телефоне ARM64; GlauxMail между двумя настоящими сетями; пополнение и вывод на OrkoSwap с настоящими деньгами в этой сборке; независимого криптографического аудита человеком не было.

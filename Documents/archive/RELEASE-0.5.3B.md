# GrinSight 0.5.3B

[Русский](#русский) · [Downloads](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.3B)

This release includes the changes since 0.5.3A and the 0.5.3T test builds.

The chain, the journal format, the transaction format and Grin's consensus are those of 0.5.3A.

## What is new since 0.5.3A

- **Chat requests.** A contact card can include an invitation to chat. Each card allows one request by default. You can choose a different limit or allow unlimited requests.

- A public contact card can renew automatically over Tor only while its original event is still visible on the current board. A local copy from a test board does not authorize publication.
- Android version code 2994 follows 2974 (0.5.3A) and 2993 (test build). Android requires the same signing certificate for an in-place update.
- While catching up, the wallet can replace a lost header peer even with eleven data connections open. When messaging uses Tor, it waits for the address service to start Tor first.
- The first wallet identifies a managed folder imported from another installation. Its deletion or replacement is blocked to preserve access to other wallets in that folder.

- **Android setup.** New wallets start with direct Grin sync selected. Grin nodes see the device IP. Nostr and broadcasting transactions still use Tor by default. Network access waits for consent. Saved routes stay in effect.
- **Parallel startup.** When direct block sync is selected, the setup wizard offers to start it during Tor checks by default. Waiting remains available. Only an explicit setup answer grants temporary sync, for up to 120 seconds. No payment or messaging access is granted by this option. Keep the chain and its verified tip when the approved direct feed continues with identical posting, Tor and bridge settings. Revoke it on failure, timeout, offline or lock. Change of chain route or broadcast policy requires a fresh worker. No stored choice or profile format changes.
- **Archive downloads.** Large output segments get a bounded response window based on observed delays. A second peer can supply the next missing segment. Both requests follow the same route, share existing quotas and require normal validation.

- **Block catch-up.** When more than 256 blocks behind, Android can use up to 12 peers. The wallet gives earlier blocks to responsive peers and periodically checks slower ones for recovery. After catch-up Android releases idle connections when it can safely return to three peers. The chosen route and tip verification stay the same.

- **Desktop layout.** Windows and Linux use the Adaptive feed by default. A saved choice of Classic is preserved. The Vivid theme is now called Honey. Send goes in three steps, Receive is one page, and there is a Journal. Connection and synchronisation are drawn in the Adaptive style everywhere.
- **Settings redone.** A rail with signs and states; choices as rows on cards with switches.
- **Feed.** A block under the conversations: the board and publication, notices by source with their journals, what waits for you, three switches. Publication does not block the wallet and can be sent again. A new block no longer moves the money down.
- **The address book** on one screen, beside "Add a contact" everywhere; its window finds the people of the board by itself. **Goblin names:** a part of their own in the address book, a NIP-05 lookup through Tor, adding by key, checking a name again.
- **The contact card** is drawn as a card: the key and the address are copied each by its own button, "My" shows the same card with a backup, your contact can be published from the card. Receive says why only "By hand" is offered.
- **Groups:** leaving a group, its members and name, notices.
- **The network center** by the checks, with actions and help; Nostr follows Tor unless direct access was chosen separately; WebTunnel on demand and in the bridge editor; why the last asking for WebTunnel bridges gave nothing is kept. Enabling the board or exchange requires confirmation. Existing choices are preserved. The contact buttons wait for Tor and the Nostr relays.
- **A line of commands** in the middle of the window, with a window that teaches it.
- **The timer on the Unlock button;** one wallet is one line in the list of wallets.

- **Setup step by step.** Desktop setup starts with Tor for blocks, transaction broadcast and Nostr. Android proposes direct block sync and Tor for the other two services. Under “Choose by service”, direct access for blocks and for Nostr can be selected independently. Chat and contact payments share the Nostr route. The board and exchange have separate direct permissions. With direct classifieds, address book backups wait until the board returns to Tor.

## Fixes

- A pending or offline profile does not start GlauxMail even with previous permission. Turning off its listener revokes permission to run alongside Tor. Temporary direct block reading is limited to two minutes. A disconnected window cannot resume that permission. The initial check respects the selected methods and bridge preference. Direct download of WebTunnel bridges requires an opt-in.

- **Restoring an address book.** The wallet checks the owner's card against the active messaging key after import. If you defer the key, its card waits too. Importing the same key again keeps the existing identity. A failed archive batch now reports an error. Previously restored contacts and the key remain in place.
- **Groups.** The first message is checked with the group name and members included. If all deliveries fail, the form stays open. An earlier send no longer clears a new draft.
- **Switching wallets.** Search text, payment details and pending controls clear on lock. A failed switch cannot put the next wallet into recovery mode.
- **Payments.** A late cancellation leaves a different payment open. A failed Tor retry is shown on its payment even after the list changes order. The retry action disappears once a reply is held or the payment is signed or cancelled.
- **Board and exchange.** Late responses no longer restart a disabled address book backup. Losing an exchange session clears account details and drafts. Submitted orders and transfers remain available for reconciliation.

- **Desktop feed.** With no filter selected the feed shows everything. Select a highlighted filter again to clear it, or choose another one to switch. Dates stay visible when filtering. Zero reserves and maturing amounts are hidden, and the status shows how long the initial sync took. The question mark in the search field opens the command guide.
- **Activity and messages.** Only unread categories have counters. Use the journal in Activity to reopen any category. The empty chat shows the current Nostr route or connection state. The duplicate board shortcut was removed from People. A warning triangle and count open Problems.
- **Desktop windows.** The address book follows the wallet’s font and accent colour. Opening a contact form, all contacts, groups, requests or the board temporarily hides the book. Closing the last dialog restores its tab and search. Choosing a conversation keeps the chat in front. Unavailable secondary profiles appear under Options at login. In the Activity panel, the classifieds and exchange buttons show each service’s status and open the corresponding window. The notice counters still open their own journals.
- **Classifieds and contacts.** Looking up people leaves the selected feed intact. “All” returns from other apps to GrinSight listings. The separate board window keeps refreshing while you chat. Unavailable wallets no longer prompt for a password in the sidebar.
- **Network settings.** Repeating setup suspends the old route after the password is verified. “Everything through Tor” applies to the first chain connection. Going offline stops exchange access. Revoking direct access clears both exchange permissions. Disabling the board stops its feed and renewals even when address book backup is on.
- **Delivery.** Chat and payment relay errors are shown separately. A payment awaiting approval no longer holds up the next chat message. If a withdrawal fails before the request is sent, the exchange distinguishes it from an unknown outcome.

- **The window closed or hung with the address book open.** The refresh of the main window called the address book window while it held the wallet's state, and that window asked for the state again. The address book is now refreshed after the state is let go.
- **A wallet restored from words that another wallet had used could not collect its outputs, give change or receive.** Another wallet had given these words standard keys far above 65535 (`m/0/0/27231054` was seen). The counter of the standard keys `m/0/0/n` went to its ceiling at once, and every new output was refused with the general line about a chain that is not verified. Indexes from 65536 up no longer move the counter: new outputs take standard keys below, so "Move to the standard wallet paths" and "Collect all into one" work. If the standard keys are really used up, the window says so in its own words.
  - A profile opened by a build before this fix keeps the counter at the ceiling: restore that wallet from its words into a clean profile.
  - The notice that the same words are used in another wallet now comes only from keys below 65536.
- **Diagnostics.** The desktop wallet writes a short report to `grinsight-last-failure.txt` beside `ui.txt` when possible. It contains the version and source location or a Windows exception code. Panic text, full paths and backtraces are omitted. Windows handles stack overflow.
- **Restoring a backup.** Importing contacts leaves settings alone by default. Only select “Restore settings from this file” for your own backup, since it can change automatic signing, delivery and the confirmation threshold. Encrypted backups made in My details check your wallet password before writing.
- **Privacy.** The old shared `goblin-names.txt` file is no longer read or written. Previously saved files remain on disk. Newly added Goblin names use the encrypted contact name. Name check results and activity notices are cleared on lock. Review proposed group membership before sending to a changed group.
- Window fixes after 0.5.3A: groups and the address book from Прибор, "I have the words" leads to restoring, a short password in the new-wallet window, no endless "Opening…", the card name on the first start.

## Login and profile selection

The installed desktop app remembers the selected managed profile across restarts. It validates the profile and rollback guard again before opening. Explicit launch paths and portable wallets remain independent. The login form clears the previous input on switching wallets. A failed decryption can also indicate the wrong profile or damaged data. An interrupted password change leaves a reminder until a successful login.

## Release checks

The release checks recorded 1,352 passes and 38 skips across overlapping suites. These included 459 interface and layout tests. The packaged wallet passed 133 checks on each of Windows portable, Linux and macOS on Apple silicon.

The signed ARM64 APK started in the emulator. A separate Android 17 x86_64 test updated a test build from 2993 to 2994 and retained both Testnet profiles on the login screen. We did not check balances in that upgrade test or use a physical ARM64 phone. Both APK signing certificates match 0.5.3A. There has been no independent cryptographic audit.

An earlier review covered the changes since 0.5.3A. On Windows, 324 regular UI tests and 439 tests with layout checks passed. The suites overlap. Three additional tests on an isolated chain covered restore and payment, reopening a saved point, and retrying a payment request across two recipient restarts. Each board configuration passed 13 tests on local relays. The host passed 185 tests without the exchange and 198 with it enabled.

Earlier baseline at `ff31a7a`: automated tests of the wallet core (among them the standard keys with keys above 65535), the bridge and the host; 292 window tests; the Windows installer built. On a real machine the author confirmed that the window no longer ends with the address book open and that the restored wallet moves its outputs.

Full testing of the new interface between live wallets over Nostr and Tor remains outstanding.

---

# Русский

GrinSight 0.5.3B включает изменения после 0.5.3A и доработки тестовых сборок 0.5.3T.

Цепь, формат журнала, формат транзакции и консенсус Grin — как в 0.5.3A.

## Что нового после 0.5.3A

- **Запросы на общение.** В визитку можно добавить приглашение на общение. По умолчанию каждая визитка допускает один запрос. Можно выбрать другое число или снять ограничение.

- Автопродление контакта через Tor требует действующую публикацию на текущей доске. Локальная копия с тестовой доски не даёт разрешения на публикацию.
- Код версии Android повышен до 2994 с учётом тестовой сборки 2993. Для обновления поверх прежней установки нужна та же подпись Android.
- Если при догонке отключился последний пир для заголовков, кошелёк может подключить замену даже при одиннадцати соединениях для загрузки данных.
- При использовании Tor для сообщений кошелёк сначала даёт службе адреса запустить Tor.
- В перенесённой папке кошелёк № 1 связывает каталог с журналом. Его удаление и замена заблокированы, чтобы сохранить доступ к остальным кошелькам папки.

- **Первый запуск на Android.** Для синхронизации блоков выбран прямой маршрут. Узлы Grin видят IP устройства. Nostr и отправка транзакций по умолчанию используют Tor. Сеть ждёт согласия. Сохранённые маршруты не меняются.
- **Загрузка архива.** Время ожидания крупных сегментов выходов зависит от скорости ответов и ограничено сверху. Если следующая часть задержалась, кошелёк может запросить её ещё у одного пира по тому же маршруту. Лимиты запросов и проверка ответов сохраняются.

- **Синхронизация блоков.** При отставании более чем на 256 блоков Android может подключить до 12 пиров. Кошелёк запрашивает ближайшие блоки у быстрых пиров и периодически проверяет, восстановилась ли скорость остальных. Догнав сеть, Android закрывает свободные соединения, когда можно безопасно вернуться к трём пирам. Выбранный маршрут и проверка вершины сохраняются.

- **Два вида окна.** В Windows и Linux по умолчанию открывается «Адаптивный» с лентой. Сохранённый выбор «Классического» остаётся в силе. Выбрать вид можно в настройках. Тема «Яркая» теперь называется «Мёд». Отправка идёт в три шага, получение — на одной странице, появился «Журнал». Связь и синхронизация везде нарисованы в адаптивном стиле.
- **Настройки переделаны.** Рейка со значками и состояниями; выборы — строками на карточках с переключателями.
- **Лента.** Блок под разговорами: доска и публикация, уведомления по источникам со своими журналами, то, что ждёт вас, три переключателя. Публикация не блокирует кошелёк, и её можно отправить снова. Новый блок больше не сдвигает деньги вниз.
- **Адресная книга** на одном экране, рядом с «Добавить контакт» везде; её окно само находит людей доски. **Goblin-имена:** своя часть в адресной книге, поиск по NIP-05 через Tor, добавление по ключу, повторная проверка имени.
- **Визитка контакта** нарисована карточкой: ключ и адрес копируются каждый своей кнопкой, «Моя» показывает ту же карточку с резервной копией, свой контакт можно опубликовать с визитки. «Получить» говорит, почему предложено только «Вручную».
- **Группы:** выход из группы, её участники и название, уведомления.
- **Центр сети** по проверкам, с действиями и справкой; Nostr следует за Tor, если владелец отдельно не выбрал прямой доступ; WebTunnel по запросу и в редакторе мостов; сохраняется, почему последний запрос мостов WebTunnel ничего не дал. Включение доски и обмена требует подтверждения. Сохранённый выбор остаётся в силе. Кнопки контакта ждут Tor и реле Nostr.
- **Строка команд** посередине окна, с окном, которое ей учит.
- **Таймер на кнопке «Войти»;** один кошелёк — одна строка в списке кошельков.

- **Настройка шаг за шагом.** На компьютере предлагается Tor для блоков, отправки транзакций и Nostr. На Android после согласия блоки могут загружаться напрямую во время проверки Tor. В режиме «По службам» можно отдельно подключить напрямую блоки и Nostr. Переписка и платёжные сообщения Nostr используют один маршрут. У доски и биржи свои разрешения. Когда доска подключена напрямую, копирование адресной книги ждёт возврата доски на Tor.

## Исправления

- До выбора маршрута и в режиме без сети GlauxMail не запускается даже с прежним разрешением. Остановка приёма отзывает согласие на работу параллельно с Tor. Временное прямое чтение блоков ограничено двумя минутами и отзывается при восстановлении окна. При первом подключении учитываются выбор мостов и отмеченные способы. Прямая загрузка мостов WebTunnel требует отдельного разрешения.

- **Восстановление адресной книги.** Кошелёк сверяет свою визитку с ключом сообщений после импорта. Если отложить импорт ключа, визитка тоже подождёт. Повторная загрузка того же ключа сохраняет действующую учётную запись. При сбое загрузки архива видно ошибку. Уже восстановленные контакты и ключ сохраняются.
- **Группы.** Размер первого сообщения проверяется вместе с названием и составом группы. Если отправка всем участникам не удалась, форма остаётся открытой. Подтверждение предыдущей отправки больше не стирает новый черновик.
- **Смена кошелька.** При блокировке очищаются строка поиска, сведения о платежах и незавершённые действия в окне. Неудачное переключение больше не переводит следующий кошелёк в режим восстановления.
- **Платежи.** Запоздалая отмена оставляет другую отправку открытой. Ошибка повтора через Tor видна у нужного платежа даже после перестановки строк. После получения ответа, подписи или отмены кнопка повтора исчезает.
- **Доска и биржа.** Запоздалый ответ больше не запускает отключённое копирование адресной книги. При потере сеанса биржи очищаются данные аккаунта и черновики. Отправленные заявки и переводы сохраняются для сверки.

- **Лента на компьютере.** Без фильтра видны все записи. Повторное нажатие на выделенную кнопку снимает фильтр, а выбор другой кнопки переключает его. Даты видны и после фильтрации. Нулевые суммы в резерве и на созревании скрыты. После первой синхронизации видно, сколько она заняла. Значок вопроса в строке поиска открывает справку по командам.
- **Активность и переписка.** Счётчики появляются только для разделов с новыми событиями. Прочитанные уведомления доступны через журнал в «Активности». В пустом чате виден маршрут Nostr или состояние подключения. В «Людях» убрана повторная кнопка доски. Значок предупреждения с числом открывает «Неполадки».
- **Окна на компьютере.** Адресная книга использует шрифт и цветовую тему кошелька. Она временно скрывается при открытии списка контактов, формы добавления, групп, запросов и доски. При закрытии последнего окна возвращаются прежняя вкладка и поиск. При выборе переписки на экране остаётся чат. Недоступные дополнительные профили видны в «Опциях» при входе. В «Активности» кнопки доски и биржи показывают состояние каждого модуля и открывают его окно. Счётчики уведомлений по-прежнему открывают журналы.
- **Доска и контакты.** Поиск людей больше не сбрасывает выбранную ленту. «Все» возвращает из объявлений других приложений к объявлениям GrinSight. Доска в отдельном окне продолжает обновляться во время переписки. Боковая панель больше не предлагает вводить пароль недоступного кошелька.
- **Настройки сети.** При повторной настройке прежний маршрут отключается после проверки пароля. Выбор «Всё через Tor» действует с первого подключения цепи. В офлайне биржа отключена. Запрет прямого доступа к бирже снимает оба разрешения. Выключенная доска не запрашивает ленту и не продлевает объявления даже при включённой резервной копии адресной книги.
- **Доставка.** Ошибки релеев чата и платежей показаны отдельно. Платёж в ожидании решения больше не задерживает следующее сообщение. Биржа различает сбой до отправки запроса на вывод и неизвестный результат отправленного запроса.

- **Окно закрывалось или зависало при открытой адресной книге.** Обновление главного окна вызывало окно адресной книги, пока держало состояние кошелька, а то просило состояние ещё раз. Теперь адресная книга обновляется после того, как состояние отпущено.
- **Кошелёк, восстановленный из слов, которыми пользовался другой кошелёк, не мог собрать выходы, дать сдачу и принять платёж.** Другой кошелёк выдавал этим словам стандартные ключи далеко выше 65535 (встречен `m/0/0/27231054`). Счётчик стандартных ключей `m/0/0/n` сразу вставал на потолок, и любой новый выход получал отказ с общей фразой про непроверенную цепь. Номера от 65536 и выше счётчик больше не двигают: новые выходы берут стандартные ключи ниже, так что «Перенести на стандартные пути кошельков» и «Собрать всё в один» работают. Если стандартные ключи действительно кончились, окно говорит об этом своими словами.
  - Профиль, открытый сборкой до этого исправления, хранит счётчик на потолке: такой кошелёк нужно восстановить из слов заново в чистый профиль.
  - Предупреждение о том, что те же слова используются в другом кошельке, теперь появляется только из-за ключей ниже 65536.
- **Диагностика.** При сбое на компьютере кошелёк по возможности сохраняет в `grinsight-last-failure.txt` рядом с `ui.txt` версию и место в исходном файле либо код исключения Windows. Текст ошибки Rust, полные пути и стек в отчёт не попадают. Переполнение стека обрабатывает Windows.
- **Восстановление копии.** При обычном импорте контактов настройки сохраняются. Отметку «Восстановить настройки из этого файла» ставьте только для своей копии. Она может изменить автоподписание, доставку и порог подтверждений. Перед шифрованием копии в «Моих реквизитах» кошелёк проверяет введённый пароль.
- **Приватность.** Кошелёк больше не читает и не записывает общий файл `goblin-names.txt`. Уже созданный файл остаётся на диске. Новые Goblin-имена хранятся в зашифрованном имени контакта. Результаты сверок и уведомления очищаются при блокировке. Если участник предложил новый состав группы, перед отправкой нужно проверить получателей.
- Исправления окна после 0.5.3A: группы и адресная книга из «Прибора», «У меня есть слова» ведёт к восстановлению, короткий пароль в окне нового кошелька, нет бесконечного «Открываю…», имя на визитке при первом запуске.

## Вход и выбор профиля

Установленная программа запоминает выбор через поиск профилей. При переключении очищаются поле пароля и предыдущая ошибка. Если файл не расшифровался, окно предлагает проверить профиль и ввод и предупреждает о возможном повреждении. При потере подтверждения смены пароля на следующем входе есть подсказка.

Решение по хранению. В папке данных установленной программы selected-profile содержит только идентификатор управляемой папки либо default. Произвольные пути запрещены. Перед стартом повторно проверяются каталог, журнал и защита от отката. При недоступном выборе можно вернуться к основной папке отдельной кнопкой или заново выбрать профиль в поиске. При отсутствии отметки действует прежний выбор. Явные пути запуска и portable независимы от этой настройки.

До запроса смены пароля в профиле создаётся пустая отметка password-change-pending. Она даёт только подсказку. Стирается при подтверждённом результате или успешном входе. Формат ключей и profile.json прежний. Критерии проверки включают потерю ответа, смену кошелька и повторное открытие при недоступном профиле.

## Проверки выпуска

В ходе проверок выпуска получили 1 352 успешных запуска и 38 пропусков. Наборы частично пересекаются. Прошли 459 тестов интерфейса и вёрстки. В Windows portable, Linux и macOS на Apple silicon готовый кошелёк прошёл по 133 проверки.

Подписанный APK ARM64 запустился в эмуляторе. В отдельном тесте на Android 17 x86_64 после обновления тестовой сборки с 2993 до 2994 оба профиля Testnet остались на экране входа. Проверка балансов в этот тест не входила. Физический телефон ARM64 не использовался. Сертификаты обоих APK совпали с 0.5.3A. Независимого криптографического аудита пока не было.

На промежуточной сборке проверили изменения после 0.5.3A. На Windows прошли 324 обычных теста окна и 439 с проверкой раскладок. Наборы пересекаются. На изолированной цепи отдельно проверили восстановление с платежом, открытие сохранённой точки и повтор запроса платежа после двух перезапусков получателя. В обоих режимах доски прошли по 13 тестов на локальных релеях. Хост прошёл 185 тестов без биржи и 198 с ней.

Предыдущая проверка на исходном коде `ff31a7a`: автоматические тесты ядра кошелька (в том числе стандартные ключи с номерами выше 65535), моста и хоста; 292 теста окна; установщик Windows собран. На реальной машине автор подтвердил, что окно больше не закрывается при открытой адресной книге и что восстановленный кошелёк переносит выходы.

Проверка всех новых сценариев между реальными кошельками через Nostr и Tor остаётся открытой.

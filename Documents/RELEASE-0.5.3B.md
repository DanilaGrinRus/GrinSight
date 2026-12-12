# GrinSight 0.5.3B (in preparation)

0.5.3B is not released. This page lists what the source has after 0.5.3A; it is written from the commits and is completed at the release. Test builds of this source are named 0.5.3T: they are not signed and are not a release. The released version is 0.5.3A.

The chain, the journal format, the transaction format and Grin's consensus are those of 0.5.3A.

## What is new since 0.5.3A

- **Two looks of the window.** Classic and Adaptive, chosen after the wallet is made and on the first start; the Vivid theme is now called Honey. Send goes in three steps, Receive is one page, and there is a Journal. Connection and synchronisation are drawn in the Adaptive style everywhere.
- **Settings redone.** A rail with signs and states; choices as rows on cards with switches.
- **Лента.** A block under the conversations: the board and publication, notices by source with their journals, what waits for you, three switches. Publication does not block the wallet and can be sent again. A new block no longer moves the money down.
- **The address book** on one screen, beside "Add a contact" everywhere; its window finds the people of the board by itself. **Goblin names:** a part of their own in the address book, a NIP-05 lookup through Tor, adding by key, checking a name again.
- **The contact card** is drawn as a card: the key and the address are copied each by its own button, "My" shows the same card with a backup, your contact can be published from the card. Receive says why only "By hand" is offered.
- **Groups:** leaving a group, its members and name, notices.
- **The network center** by the checks, with actions and help; Nostr goes over Tor once Tor is up; WebTunnel on demand and in the bridge editor; why the last asking for WebTunnel bridges gave nothing is kept. The board and the exchange are on by default and can be turned off. The contact buttons wait for Tor and the Nostr relays.
- **A line of commands** in the middle of the window, with a window that teaches it.
- **The timer on the Unlock button;** one wallet is one line in the list of wallets.

## Fixes

- **The window closed or hung with the address book open.** The refresh of the main window called the address book window while it held the wallet's state, and that window asked for the state again. The address book is now refreshed after the state is let go.
- **A wallet restored from words that another wallet had used could not collect its outputs, give change or receive.** Another wallet had given these words standard keys far above 65535 (`m/0/0/27231054` was seen). The counter of the standard keys `m/0/0/n` went to its ceiling at once, and every new output was refused with the general line about a chain that is not verified. Indexes from 65536 up no longer move the counter: new outputs take standard keys below, so "Move to the standard wallet paths" and "Collect all into one" work. If the standard keys are really used up, the window says so in its own words.
  - A profile opened by a build before this fix keeps the counter at the ceiling: restore that wallet from its words into a clean profile.
  - The notice that the same words are used in another wallet now comes only from keys below 65536.
- **Why the window ended is kept.** A failure writes its reason to `grin-sight\grinsight-last-failure.txt` in the user's home folder (the message, the place, and for a failure below Rust the exception code and offset); nothing of the wallet is in it. A second request for the wallet's state names both places. No message box is shown from a failure. The window's thread on Windows has 8 MiB of stack.
- Window fixes after 0.5.3A: groups and the address book from Прибор, "I have the words" leads to restoring, a short password in the new-wallet window, no endless "Opening…", the card name on the first start.

## Tested, and not

Tested on the source at `ff31a7a`: automated tests of the wallet core (among them the standard keys with keys above 65535), the bridge and the host; 292 window tests; the Windows installer built. On a real machine the author confirmed that the window no longer ends with the address book open and that the restored wallet moves its outputs.

Not tested: the other platforms on this source; the new parts of the window between real wallets over Nostr and Tor; no independent human cryptographic audit.

---

# GrinSight 0.5.3B (готовится)

0.5.3B не выпущена. Здесь перечислено, что есть в исходном коде после 0.5.3A; страница написана по коммитам и дополняется к выпуску. Тестовые сборки этого кода называются 0.5.3T: они не подписаны и выпуском не являются. Выпущенная версия — 0.5.3A.

Цепь, формат журнала, формат транзакции и консенсус Grin — как в 0.5.3A.

## Что нового после 0.5.3A

- **Два вида окна.** «Классический» и «Адаптивный», выбор после создания кошелька и при первом запуске; тема «Яркая» теперь называется «Мёд». Отправка идёт в три шага, получение — на одной странице, появился «Журнал». Связь и синхронизация везде нарисованы в адаптивном стиле.
- **Настройки переделаны.** Рейка со значками и состояниями; выборы — строками на карточках с переключателями.
- **Лента.** Блок под разговорами: доска и публикация, уведомления по источникам со своими журналами, то, что ждёт вас, три переключателя. Публикация не блокирует кошелёк, и её можно отправить снова. Новый блок больше не сдвигает деньги вниз.
- **Адресная книга** на одном экране, рядом с «Добавить контакт» везде; её окно само находит людей доски. **Goblin-имена:** своя часть в адресной книге, поиск по NIP-05 через Tor, добавление по ключу, повторная проверка имени.
- **Визитка контакта** нарисована карточкой: ключ и адрес копируются каждый своей кнопкой, «Моя» показывает ту же карточку с резервной копией, свой контакт можно опубликовать с визитки. «Получить» говорит, почему предложено только «Вручную».
- **Группы:** выход из группы, её участники и название, уведомления.
- **Центр сети** по проверкам, с действиями и справкой; Nostr идёт через Tor, когда Tor поднялся; WebTunnel по запросу и в редакторе мостов; сохраняется, почему последний запрос мостов WebTunnel ничего не дал. Доска и обмен включены по умолчанию, их можно выключить. Кнопки контакта ждут Tor и реле Nostr.
- **Строка команд** посередине окна, с окном, которое ей учит.
- **Таймер на кнопке «Войти»;** один кошелёк — одна строка в списке кошельков.

## Исправления

- **Окно закрывалось или зависало при открытой адресной книге.** Обновление главного окна вызывало окно адресной книги, пока держало состояние кошелька, а то просило состояние ещё раз. Теперь адресная книга обновляется после того, как состояние отпущено.
- **Кошелёк, восстановленный из слов, которыми пользовался другой кошелёк, не мог собрать выходы, дать сдачу и принять платёж.** Другой кошелёк выдавал этим словам стандартные ключи далеко выше 65535 (встречен `m/0/0/27231054`). Счётчик стандартных ключей `m/0/0/n` сразу вставал на потолок, и любой новый выход получал отказ с общей фразой про непроверенную цепь. Номера от 65536 и выше счётчик больше не двигают: новые выходы берут стандартные ключи ниже, так что «Перенести на стандартные пути кошельков» и «Собрать всё в один» работают. Если стандартные ключи действительно кончились, окно говорит об этом своими словами.
  - Профиль, открытый сборкой до этого исправления, хранит счётчик на потолке: такой кошелёк нужно восстановить из слов заново в чистый профиль.
  - Предупреждение о том, что те же слова используются в другом кошельке, теперь появляется только из-за ключей ниже 65536.
- **Причина закрытия окна сохраняется.** Сбой пишет причину в `grin-sight\grinsight-last-failure.txt` в домашней папке пользователя (сообщение, место, а для сбоя ниже Rust — код исключения и смещение); из кошелька там ничего нет. Повторный запрос состояния кошелька называет оба места. Окно сообщения при сбое не показывается. Поток окна в Windows получает 8 МБ стека.
- Исправления окна после 0.5.3A: группы и адресная книга из «Прибора», «У меня есть слова» ведёт к восстановлению, короткий пароль в окне нового кошелька, нет бесконечного «Открываю…», имя на визитке при первом запуске.

## Проверено и не проверено

Проверено на исходном коде `ff31a7a`: автоматические тесты ядра кошелька (в том числе стандартные ключи с номерами выше 65535), моста и хоста; 292 теста окна; установщик Windows собран. На реальной машине автор подтвердил, что окно больше не закрывается при открытой адресной книге и что восстановленный кошелёк переносит выходы.

Не проверено: остальные платформы на этом коде; новые части окна между настоящими кошельками через Nostr и Tor; независимого криптографического аудита человеком не было.

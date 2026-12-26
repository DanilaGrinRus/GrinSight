# GrinSight 0.5.3A

0.5.3A follows 0.5.3. The keys, the chain, the journal and Grin's consensus are those of 0.5.3. This release brings group conversations, a new wallet made without leaving the open one, WebTunnel bridges fetched by themselves, and the fixes of a line-by-line review of the code.

## What is new since 0.5.3

- **Group conversations (first version).** "Groups" beside the contacts, in Прибор, in Лента and on a phone: tick two or more contacts, give the group a name if you like, write the first message. Every member gets each message as an ordinary encrypted message; the sender's name stands above each line. Only text: a group carries no payment and no request for money. A member who is not your contact does not get your messages, and the window says so. Who is in a group is set by your own newest message, or before you write by the first one that came; a later message of a member cannot take someone out or bring someone in.
- **A new wallet without leaving the open one.** On a computer "+" and "Another wallet" open a small window over the open wallet: a name, the password, 12, 18 or 24 words, three of them typed back, then "Go to it now" (without the page of the password) or "Stay here". "I have the words of a wallet" leads to the page of restoring, as before. A phone keeps the old way.
- **WebTunnel by itself.** The check of the connection tries WebTunnel last. With no bridge line of your own the wallet asks the Tor Project's service for WebTunnel bridges for your country through a CDN, as Tor Browser does: the provider sees the CDN, not `bridges.torproject.org`. When Tor works another way, fresh WebTunnel bridges are taken through it for the next time, at most once a day.
- **What to check.** In the first-start window and in the question "Set up Tor and Nostr automatically?": "Check all", or ticks for Tor directly, obfs4, Snowflake and WebTunnel.
- **Wallets from the archive.** After a clean installation the page of the password lists the wallets of the archive folders beside the data folder, with their date and network; "Bring back the ticked" or "Bring back all" moves them in with their rollback guards. The list of wallets is always open: one press opens a wallet.
- **The name on the contact card** is asked while it is still "wallet", with "Do not ask again", and kept between launches.
- **The address book** in its own window and in "All contacts" looks like the people of Лента: avatar, last line, count; a press opens the conversation.
- **Moving the profile.** The address book can be saved with your message key, in a sealed file only and for the wallet's password; on another device the key is taken from the book for that wallet's password.
- **Signs typed with Alt** and the number pad on Windows («╙╓», «♥») now reach a field: the window library dropped them.
- **Лента.** The exchange's consents stand in front of the exchange window; the stream no longer squeezes to the left while a new block is checked. A calm state after a block, and the cards and the setup from the header.
- **Gate (MEMO)** in the send window: how to send to Gate, a field for the MEMO, and a payment that does not match it is not sent.

## Security and robustness (review of 0.5.3)

- The onion service: a refusal of a full service is written in a task of its own (at most 16 at once); a connection is held at most 120 s; two requests a connection; a request has 15 s to arrive; only the method of a stranger's request is shown; folded headers and a second Content-Length or Transfer-Encoding are refused.
- Tor: node, release and update connections take a stream paired to the program; the listener another program could reach first is gone. More special address ranges are refused. The release check and the updater share one Tor state folder.
- The store reads a damaged tail no further than one record.
- The wallet says when keys of its words appear on the chain that it did not give out: another wallet uses the same words.

## Tested, and not

Tested: automated tests of the core, the wallet, the bridge, the onion service, Tor, the store, the chain process, the tips and the release client; 288 window tests and 396 layout tests, among them the new wallet window, groups, the archive, the ways to check and Alt signs.

Not tested: WebTunnel through the CDN and through Tor on a real network; groups between real wallets over Nostr; bringing a wallet back from a real installer archive; the new wallet window switching on a real machine; no independent human cryptographic audit.

---

# GrinSight 0.5.3A (русский)

0.5.3A идёт за 0.5.3. Ключи, цепь, журнал и консенсус Grin те же, что в 0.5.3. В выпуске групповые чаты, новый кошелёк без выхода из открытого, мосты WebTunnel, которые кошелёк берёт сам, и исправления построчного разбора кода.

## Что нового с 0.5.3

- **Групповые чаты (первая версия).** «Группы» рядом с контактами — в «Приборе», в «Ленте» и на телефоне: отметьте двух и больше контактов, по желанию дайте группе имя и напишите первое сообщение. Каждый участник получает каждое сообщение как обычное зашифрованное сообщение; над строкой — имя отправителя. Только текст: в группе нет платежей и просьб о деньгах. Участник не из ваших контактов ваших сообщений не получает, и окно об этом пишет. Состав группы задаёт ваше последнее сообщение, а до него — первое пришедшее; позднее сообщение участника не может никого исключить или добавить.
- **Новый кошелёк без выхода из открытого.** На компьютере «+» и «Другой кошелёк» открывают маленькое окно поверх открытого кошелька: имя, пароль, 12, 18 или 24 слова, три из них по записи, затем «Перейти сейчас» (без страницы пароля) или «Остаться здесь». «У меня есть слова кошелька» ведёт на страницу восстановления, как раньше. На телефоне — прежний путь.
- **WebTunnel сам.** Проверка подключения пробует WebTunnel последним. Если своей строки моста нет, кошелёк спрашивает мосты WebTunnel для вашей страны у службы Tor Project через CDN, как Tor Browser: провайдер видит CDN, а не `bridges.torproject.org`. Когда Tor работает другим способом, свежие мосты WebTunnel берутся через него на следующий раз, не чаще раза в день.
- **Что проверять.** В окне первого запуска и в вопросе «Настроить Tor и Nostr автоматически?»: «Проверить все» или галочки — Tor напрямую, obfs4, Snowflake, WebTunnel.
- **Кошельки из архива.** После чистой установки страница пароля показывает кошельки из папок-архивов рядом с папкой данных, с датой и сетью; «Вернуть отмеченные» или «Вернуть все» переносит их вместе с защитой от отката. Список кошельков всегда раскрыт: кошелёк открывается одним нажатием.
- **Имя на визитке** спрашивается, пока там «кошелёк», с «Больше не спрашивать», и сохраняется между запусками.
- **Адресная книга** в своём окне и во «Всех контактах» выглядит как «Люди» в «Ленте»: аватар, последняя строка, счётчик; нажатие открывает переписку.
- **Перенос профиля.** Адресную книгу можно сохранить с ключом сообщений — только в запечатанный файл и по паролю кошелька; на другом устройстве ключ берётся из книги по паролю того кошелька.
- **Знаки, набранные через Alt** и цифровую клавиатуру в Windows («╙╓», «♥»), теперь попадают в поле: библиотека окон их отбрасывала.
- **Лента.** Согласия биржи стоят поверх окна биржи; лента больше не сжимается влево, пока проверяется новый блок. Спокойное состояние после блока, карточки и настройка из шапки.
- **Gate (MEMO)** в окне отправки: как отправить на Gate, поле для MEMO; платёж, не совпадающий с MEMO, не отправляется.

## Безопасность и устойчивость (разбор 0.5.3)

- Onion-сервис: отказ занятого сервиса пишется в отдельной задаче (не больше 16 сразу); соединение держится не дольше 120 с; два запроса на соединение; на приход запроса — 15 с; из чужого запроса показывается только метод; свёрнутые заголовки и второй Content-Length или Transfer-Encoding отвергаются.
- Tor: соединения с нодами, проверка выпусков и обновления берут поток, спаренный с программой; слушателя, которого другая программа могла занять первой, больше нет. Отвергается больше особых диапазонов адресов. Проверка выпусков и загрузчик держат одну папку состояния Tor.
- Хранилище читает повреждённый хвост не дальше одной записи.
- Кошелёк сообщает, когда на цепи появились ключи его слов, которых он не выдавал: те же слова использует другой кошелёк.

## Проверено и нет

Проверено: автоматические тесты ядра, кошелька, моста, onion-сервиса, Tor, хранилища, процесса цепи, подтверждений вершины и клиента выпусков; 288 тестов окна и 396 тестов раскладки, среди них окно нового кошелька, группы, архив, выбор способов проверки и знаки через Alt.

Не проверено: WebTunnel через CDN и через Tor в настоящей сети; группы между настоящими кошельками через Nostr; возврат кошелька из настоящего архива установщика; переход в новый кошелёк из маленького окна на настоящей машине; независимого криптографического аудита человеком не было.

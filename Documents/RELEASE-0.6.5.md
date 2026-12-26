# GrinSight 0.6.5

[Скачать / Download](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5) · [0.6.4 → 0.6.5](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.4...v0.6.5)

<a id="ru"></a>
## Русский

Исправления безопасности и более простой интерфейс. Советуем обновиться всем, а тем, кто принимает платежи через Tor, сразу.

### Главное

- **Испорченный платёж останавливал кошелёк.** Человек, который знает ваш адрес, мог прислать через Tor испорченный запрос, и открытый кошелёк переставал работать до нового входа. То же мог сделать испорченный Slatepack. Монеты и ключи так получить нельзя. Теперь кошелёк отклоняет такие данные и работает дальше.
- **Linux: платежи по адресу через Tor.** Ни приём, ни отправка не работали: Tor отказывался от папки кошелька из-за прав доступа. Исправлено. То же исправление действует на macOS, но там мы его не проверяли.

### Проще пользоваться

- **Контакт добавляется одной кнопкой.** Вставили визитку, нажали «Добавить», и человеку можно писать. Адрес для платежей появится, когда он подтвердит свою визитку ответом. Шесть слов по-прежнему дают отметку «Сверен», без неё платежи от этого человека сами не принимаются.
- **Платёж без лишних вопросов.** Выберите человека и введите сумму. Кошелёк сам возьмёт работающий способ и покажет его, поменять можно на том же экране.
- **«События» вместо нескольких журналов.** Плитка «Ждут вас» всегда на главной: в ней платежи, визитки и запросы. Рядом открываются принятые и отклонённые решения, они видны до закрытия кошелька.
- **Главная не моргает.** Баланс и состояния остаются на месте, пока добавляется новый блок.
- **Плитки «Касса» и «Для майнеров».** Их включают в списке плиток на главной.
- **Доска.** В объявлении можно указать вид сделки: онлайн за криптовалюту, онлайн-бартер или офлайн-бартер. Пока контактов нет, кошелёк предлагает опубликовать свой или посмотреть опубликованные.
- **Связь настраивается в одном месте,** в центре связи. Кошелёк больше не уговаривает вернуться на Tor.
- **Узкие телефоны.** В беседе видно имя собеседника, а надписи на кнопках больше не обрезаются.
- **Помощь** дополнена разделами «Касса» и «Для майнеров».
- **Иконки рисуются иначе.** На некоторых компьютерах с Windows они пропадали. Если у вас они всё ещё не видны, напишите нам.

### Что изменилось в приватности

Если в новом кошельке выбрать «Только платежи по адресу» (это стандартный режим) или «Работать напрямую», доска и биржа OrkoSwap подключатся сразу и увидят ваш IP. Раньше каждая спрашивала отдельно. Экран выбора говорит об этом, выключить каждую можно в центре связи. В уже созданном кошельке прежний выбор сохранится.

### Касса, сделки и майнеры

- Новый заказ не получит ту же сумму, что и заказ, оплата которого ещё не дошла до блока.
- Разрешение на автоприём проверяется ещё раз прямо перед подписью.
- Длинные списки заказов и сделок открываются целиком.
- Когда контакт переезжает, кошелёк убирает его прежний адрес, чтобы на него не заплатили по ошибке.
- Команда на главном экране никого не выбирает, если рядом с именем стоит незнакомое слово.
- Раздел майнера не показывает даты и «Получено», пока кошелёк отстаёт от сети.

### Биржа и прямая почта

- Заявка с неясным ответом больше не закрывает торговлю навсегда, а прежний перевод не подтверждает новый вывод.
- Если биржа отказала в депозите или до неё не дошёл запрос, монеты освобождаются сразу.
- Пауза по требованию биржи не длится дольше часа.
- Один собеседник или посторонний не займёт все места прямой почты и не раздует очередь.

### Отправка без Tor

- Нода, которая запрашивала платёж сразу после извещения, иногда получала отказ, и отправка могла задержаться на несколько минут. Исправлено.

### Проверка цепи

- В подробностях синхронизации видно, проверены ли выходы, которые появились после встроенного доказательства. Если доказательство устарело, кошелёк так и скажет.
- Предел таких выходов поднят. При нынешней скорости сети его хватит примерно до июля 2027 года.

### Окно, восстановление и копии

- Пароль другого кошелька, набранный сразу после щелчка по нему, больше не попадает в строку команд.
- Ошибка в пароле при восстановлении не стирает введённые слова, а на телефоне их не стирает и смена числа слов.
- Файл переноса больше не блокируется навсегда из-за ответа, получение которого никто не подтвердил.
- Контакты из копии возвращаются все, даже если адресная книга не приняла один из них.
- Оспоренный неподписанный платёж можно закрыть в «Ждут вас», он не запрещает отправку.
- На Android снова виден список монет, если их очень много.
- Если Tor не запустился, один платёж больше не задерживает остальные на несколько минут.
- На доске работают теги и места на японском, китайском, корейском и других языках без заглавных букв.

### Файлы на диске

- На Linux и macOS файл ключа и папки прямой почты закрыты для других пользователей компьютера, а ссылку на их месте кошелёк не примет. Папки прямой почты прежних версий закроются при первом запуске.
- На Linux файл обновления, окно сохранения и папка загрузок открываются только проверенным путём.
- Прямая почта принимает сведения о внешнем адресе только от того сервера, который спросила.

Эти изменения предложил [whiteblackman](https://github.com/whiteblackman), спасибо.

### Обновление

Профиль 0.6.4 открывается как есть. Формат профиля не менялся.

### Проверка и ограничения

Тесты кошелька, цепи, доставки и интерфейса проходят на Windows и Linux, код для Android собирается. Вход в Mainnet проверен на Windows с пустым кошельком. Вживую пока не проверены обмен визитками одной кнопкой между двумя кошельками, автоприём в кассе, выплата пула, сделка со вторым человеком и восстановление на телефоне: начните с маленькой суммы. Независимого аудита не было.

Известное ограничение: посторонний может на время занять места приёма через Tor, и платежи по адресу не пройдут, пока он не отключится. Украсть монеты так нельзя. Примите платёж через Nostr или Slatepack.

<a id="en"></a>
## English

Security fixes and a simpler interface. We advise everyone to update, and those who receive payments over Tor to do it now.

### Most important

- **A malformed payment stopped the wallet.** A person who knows your address could send a malformed request over Tor, and an open wallet stopped working until the next sign-in. A malformed Slatepack could do the same. Coins and keys cannot be taken this way. The wallet now refuses such data and keeps working.
- **Linux: payments to an address over Tor.** Neither receiving nor sending worked: Tor refused the wallet's folder because of its access rights. Fixed. The same fix applies on macOS, but we have not tested it there.

### Easier to use

- **One button adds a contact.** Paste a contact card, press “Add”, and you can write to the person. The address for payments appears once they confirm their card with a reply. The six words still give the “Contact verified” mark, and without it nothing from this person is accepted by itself.
- **Payments without extra questions.** Choose a person and enter the amount. The wallet takes a way that works and shows it; you can change it on the same screen.
- **“Events” instead of several journals.** The “Waiting for you” tile is always on the main screen, with payments, cards and requests. Your accepted and declined decisions open next to it and stay until the wallet is closed.
- **The main screen no longer blinks.** The balance and the states stay in place while a new block is added.
- **“Point of sale” and “For miners” tiles.** Turn them on in the list of home tiles.
- **Board.** A listing can name the kind of deal: online for crypto, online barter or offline barter. While you have no contacts, the wallet offers to publish yours or to see the published ones.
- **The connection is set up in one place,** the network center. The wallet no longer urges you to go back to Tor.
- **Narrow phones.** A conversation shows the name of the other person, and labels on buttons are no longer cut off.
- **Help** has new sections about the point of sale and for miners.
- **Icons are drawn differently.** On some Windows computers they disappeared. If you still do not see them, please tell us.

### What changed in privacy

If you choose “Address payments only” (the standard mode) or “Work directly” in a new wallet, the board and the OrkoSwap exchange connect at once and see your IP. Each used to ask separately. The screen where you choose says so, and you can turn each off in the network center. An existing wallet keeps its earlier choice.

### Point of sale, deals and miners

- A new order never gets the same sum as an order whose payment has not reached a block yet.
- The permission for automatic acceptance is checked once more right before signing.
- Long lists of orders and deals open in full.
- When a contact moves, the wallet takes out the former address so that nobody pays it by mistake.
- A command on the main screen picks nobody if there is an unknown word next to the name.
- The miner section shows no dates and no "Received" while the wallet is behind the network.

### Exchange and direct mail

- An order with an unclear answer no longer closes trading for good, and an earlier transfer does not confirm a new withdrawal.
- When the exchange refuses a deposit or the request did not reach it, the coins are released at once.
- A pause asked for by the exchange lasts no longer than an hour.
- One contact or a stranger can no longer take every place of direct mail or swell its queue.

### Sending without Tor

- A node that asked for a payment right after the announcement was sometimes refused, and sending could be delayed by several minutes. Fixed.

### Chain verification

- The synchronization details show whether the outputs newer than the built-in proof are verified. If the proof is out of date, the wallet says so.
- The limit on such outputs is higher. At the present pace of the network it lasts until about July 2027.

### Window, restoring and copies

- The password of another wallet, typed right after clicking it, no longer lands in the command line.
- A mistake in the password no longer erases the words typed for restoring; on a phone, neither does changing the number of words.
- The transfer file is no longer blocked for good by a reply whose receipt nobody confirmed.
- All contacts come back from a copy, even if the address book refuses one of them.
- A contested unsigned payment can be closed under “Waiting for you” and does not block sending.
- On Android the list of coins shows again when there are very many of them.
- When Tor does not start, one payment no longer holds the others back for minutes.
- Tags and places on the board work in Japanese, Chinese, Korean and other scripts without capital letters.

### Files on disk

- On Linux and macOS the key file and the folders of direct mail are closed to other users of the computer, and the wallet refuses a link in their place. Direct mail folders made by earlier versions are closed at the first start.
- On Linux the update file, the save window and the downloads folder are opened only by a checked path.
- Direct mail takes its outside address only from the server it asked.

These changes were proposed by [whiteblackman](https://github.com/whiteblackman), thank you.

### Updating

A 0.6.4 profile opens as it is. The profile format has not changed.

### Checks and limits

The tests of the wallet, chain, delivery and interface pass on Windows and Linux, and the Android code builds. Sign-in on Mainnet was checked on Windows with an empty wallet. Exchanging cards with one button between two wallets, automatic acceptance at the point of sale, a pool payout, a deal with a second person and recovery on a phone have not been tried live yet: start with a small amount. There has been no independent audit.

Known limit: a stranger can occupy the places for receiving over Tor for a while, and payments to your address do not arrive until they disconnect. Coins cannot be stolen this way. Receive the payment over Nostr or as a Slatepack.

# GrinSight 0.6.5T

[Скачать / Download](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5T) · [0.6.5 → 0.6.5T](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.5...v0.6.5T)

<a id="ru"></a>
## Русский

Кошелёк стал проще, на Android он не теряет связь после сворачивания и быстрее догоняет сеть.

### Android и загрузка

- **Свёрнутый кошелёк остаётся на связи.** После возврата в программу часто появлялось «Служба кошелька остановилась. Войдите снова». Android приостанавливал свёрнутое окно, а служба принимала это за обрыв. Теперь она ждёт. Если Android сам закроет службу, войти придётся снова.
- **Пропущенные блоки загружаются быстрее.** Кошелёк просит их пачками и не превышает предел, после которого узел Grin отключает соседа. По расчёту 8000 блоков с девяти узлов займут около 2,5 минуты вместо 4. На медленном телефоне разница может быть меньше.

### Простой вид

Новый вид включён сразу. Прежний возвращается одним нажатием: «Настройки → Оформление → Подробный». Вид меняет только то, что показано на экране. Ни одну настройку он не включает и не выключает.

- **Главная.** Резерв и созревающие монеты открываются нажатием на сумму. Кнопки «Отправить» и «Получить» не сдвигаются, когда заканчивается проверка цепи.
- **«Получить» на одном экране:** код, адрес и честное состояние приёма. Если платежи на адрес не приходят, окно так и скажет.
- **Настройки и центр связи.** Редкие строки собраны под «Ещё настройки». Центр связи сначала говорит, что работает, а при поломке предлагает «Исправить».

### Платежи понятнее

- **Платёж подтверждают, а не подписывают.** Состояния написаны обычными словами: «Ждём ответа до…», «В пути», «Почти готово». Визитки, приглашения и объявления по-прежнему подписывают.
- **Видно, кто подтвердит.** Перед отправкой контакту сказано, сделает ли это кошелёк сам, когда придёт ответ.
- **«Отправить этот через Tor».** Если получатель или реле увидят ваш IP, окно скажет об этом до последнего шага. Кнопка рядом отправит через Tor только этот платёж. Она видна, если у контакта есть адрес и Tor готов.

### Новое окно для Mac

Окно для Mac написано заново на SwiftUI, с системными меню, полями и списками. Кошелёк, связь и ядро платежей прежние. Нужны Apple silicon и macOS 14 или новее. Для Mac на Intel есть отдельный пакет с прежним окном, от macOS 11. Для Apple silicon с macOS 11–13 остаётся версия 0.6.5.

- Платежи, люди, группы, доска, биржа, касса, выплаты майнерам и GlauxMail есть и в новом окне.
- Системные уведомления выключены, пока вы их не включите. Имён и сумм в них нет.
- Пока нет графика цены на бирже, добавления контактов списком и подсказок места на доске. Слова и ключи в новом окне не копируются в буфер.

### Темы

Четыре темы: «Сияние», тёмно-зелёный «Лес», светлый «День» и прежняя «ЧБ и мёд». «Изумруд и лёд» заменён «Лесом». Тема по умолчанию прежняя.

### Tor в странах с блокировками

- Новый вид моста: meek. Он медленный, но иногда проходит там, где другие закрыты.
- Обновлены адреса Snowflake. Кошелёк больше не обращается к серверу, у которого оказался чужой сертификат.

### Исправлено

- Точка проверки сохраняется, даже если папка «Загрузки» недоступна: кошелёк спросит, куда её положить.
- Длинная переписка в свёрнутом окне Android не вытесняет запрос платежа.

### Обновление

На Mac плитки главной, размер и место окна не переносятся, остальные настройки сохраняются.

Профиль 0.6.5 открывается как есть, и его можно снова открыть в 0.6.5. Формат профиля не менялся. Темы «Лес» и «День» прежняя версия не знает и покажет «Сияние».

### Проверка и ограничения

Тесты кошелька, цепи, доставки и интерфейса проходят. Вживую пока не проверены: возврат из свёрнутого окна на телефоне, скорость загрузки, мост meek из Китая, отправка одного платежа через Tor и новое окно на настоящем Mac. Новые фразы на восьми языках не проверяли носители. Независимого аудита не было.

Известное ограничение прежнее: посторонний может на время занять места приёма через Tor, и платежи по адресу не пройдут, пока он не отключится. Украсть монеты так нельзя. Примите платёж через Nostr или Slatepack.

<a id="en"></a>
## English

The wallet is simpler, and on Android it keeps its connection after being minimised and catches up with the network faster.

### Android and downloading

- **A minimised wallet stays connected.** Returning to the app often showed “The wallet service stopped. Sign in again”. Android suspends a minimised window, and the service took that for a broken connection. Now it waits. If Android closes the service itself, you still have to sign in again.
- **Missed blocks download faster.** The wallet asks for them in bursts and stays below the limit at which a Grin node drops its neighbour. By calculation, 8000 blocks from nine nodes take about 2.5 minutes instead of 4. On a slow phone the difference may be smaller.

### Simple view

The new view is on from the start. One press brings the former one back: Settings → Appearance → Detailed. The view changes only what the screen shows. It turns no setting on or off.

- **Main screen.** The reserve and maturing coins open by a press on the amount. Send and Receive stay in place when the chain check ends.
- **Receive on one screen:** the code, the address and the true state of receiving. If payments to the address are not arriving, the window says so.
- **Settings and the network center.** Rare rows are gathered under “More settings”. The network center first says what works and offers “Fix it” when something is broken.

### Clearer payments

- **You confirm a payment instead of signing it.** States are in plain words: “Waiting for a reply until…”, “On its way”, “Almost done”. Contact cards, invitations and listings are still signed.
- **You see who confirms.** Before a payment to a contact, the window says whether the wallet will do it by itself when the reply arrives.
- **“Send this one over Tor”.** If the recipient or the relay will see your IP, the window says so up to the last step. The button beside it sends only this payment over Tor. It appears when the contact has an address and Tor is ready.

### A new window for the Mac

The Mac window is written anew in SwiftUI, with the system's own menus, fields and lists. The wallet, the connection and the payment core are the same. It needs Apple silicon and macOS 14 or later. A Mac with an Intel processor has a package of its own with the former window, from macOS 11. For Apple silicon with macOS 11–13, version 0.6.5 remains.

- Payments, people, groups, the board, the exchange, the till, miner payouts and GlauxMail are all there.
- System notifications are off until you turn them on. They carry no names or sums.
- Not there yet: a price chart on the exchange, adding contacts as a list, and place suggestions on the board. Words and keys are not copied to the clipboard in the new window.

### Themes

Four themes: Aurora, the dark green Forest, the light Day and the former B/W and Honey. Forest replaces Emerald and Ice. The default theme is the same.

### Tor where it is blocked

- A new kind of bridge: meek. It is slow, but sometimes gets through where the others are closed.
- Snowflake addresses are updated. The wallet no longer contacts a server that turned out to have somebody else's certificate.

### Fixed

- A checkpoint is saved even when the Downloads folder is unavailable: the wallet asks where to put it.
- A long conversation in a minimised Android window no longer pushes out a payment request.

### Updating

On the Mac the home tiles and the size and place of the window are not carried over; the other settings are kept.

A 0.6.5 profile opens as it is and can be opened in 0.6.5 again. The profile format has not changed. The former version does not know the Forest and Day themes and shows Aurora.

### Checks and limits

The tests of the wallet, chain, delivery and interface pass. Not yet tried live: returning from a minimised window on a phone, download speed, the meek bridge from China, sending one payment over Tor, and the new window on a real Mac. No native speaker has checked the new phrases in eight languages. There has been no independent audit.

The known limit remains: a stranger can occupy the places for receiving over Tor for a while, and payments to your address do not arrive until they disconnect. Coins cannot be stolen this way. Receive the payment over Nostr or as a Slatepack.

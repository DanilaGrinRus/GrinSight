# GrinSight 0.6.6

[Скачать / Download](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.6) · [0.6.5T → 0.6.6](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.5T...v0.6.6)

<a id="ru"></a>
## Русский

Главное окно стало уже и спокойнее, баланс больше не пропадает при новом блоке, а рядом с курсом появился калькулятор.

### Mac: нужна macOS 26

Пакеты для Mac теперь требуют **macOS 26**. Их два: для Apple silicon и для Intel, оба с новым окном SwiftUI. На прежних системах (Apple silicon с macOS 14–15, Intel с macOS 11–15) остаётся [версия 0.6.5T](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5T): она сообщит о выходе 0.6.6, но на прежней системе новая программа не запустится.

### Главная

- **Баланс не пропадает.** Пока кошелёк проверяет новый блок или ждёт ответа, на экране остаётся последняя известная сумма. Пока ничего не найдено, показан ноль и слова «Ищем ваши GRIN».
- **Правая часть сворачивается.** В простом виде она свёрнута сразу, у края окна есть ручка. «Ждут вас» видно всегда.
- **Окно открывается меньше** и помнит свой размер.
- **Курс переворачивается** нажатием: USDT или BTC. Значок рядом показывает, сколько стоят ваши GRIN, комиссию сети и калькулятор.
- **Время синхронизации** в шапке видно целиком на всех языках.
- На плитках теперь «Касса» и «Для майнеров».

### Отправка

- Значок рядом с полем «Кому» открывает весь список контактов.
- Платёж можно начать без адреса: кошелёк сделает текст Slatepack, вы передадите его сами.

### Доска и биржа

- На доске есть вкладка «Люди»: те, кто опубликовал свой контакт.
- Кнопка подключения спрашивает на месте, перейти на Tor или на прямое соединение, и не уводит в центр связи.
- В окне биржи есть калькулятор. Он считает по стакану, во что обойдётся покупка или продажа нужного количества GRIN и до какой цены сдвинется рынок. Комиссия биржи в расчёт не входит, заявок он не создаёт.

### Настройки и темы

- В простом виде настройки помещаются на одной странице.
- «Проверить файлы» показывает, где лежат файлы кошелька. Папку можно открыть, а кошелёк удалить целиком: с паролем и отметкой, что слова записаны.
- Окна темы «День» стали тёплыми, без жёстких рамок.

### Медведь

Рядом с балансом живёт медведь. Во время первой проверки он показывает, чем занят кошелёк, новый блок падает на своё место, а подготовленный платёж улетает самолётиком. Сценки отключаются в «Оформлении».

### Исправлено

- Монеты с отметкой «не тратить» могли дважды войти в сумму или выпасть из неё, пока кошелёк догонял сеть.
- «Подтвердить сейчас» обещало несколько секунд, даже когда блок задерживался на минуты. Теперь в таком случае сказано, чего ждёт кошелёк.
- Окно Mac: когда на объявление отвечал новый человек, открытая беседа могла смениться, а черновик оставался. Теперь беседа остаётся на месте.
- Окно Mac: двойное нажатие Return отправляло сообщение дважды.
- Запрос GRIN в переписке предупреждает, если платёж на ту же сумму уже ушёл другим путём: через Tor, вручную или через GlauxMail.
- После автоматической отправки контакту больше не открывается снова вопрос «Как отправить GRIN».
- Визитку, на которую не ответили, можно отправить ещё раз, даже если ваши или его данные с тех пор изменились.
- Посторонний не может спрятать объявления доски за потоком мусора: кошелёк читает дальше, до настоящих.
- «Назад» в отправке закрывает список контактов или возвращает на шаг, введённая сумма не теряется.
- Работа без Tor больше не показана в отправке как неисправность.
- Окно Mac: сделка, оплаченная другим каналом того же человека, привязывается к платежу, а уведомление «Вы получили» приходит, когда деньги уже в блоке.
- Окно Mac: объявление с недопустимой меткой не исчезает вместе с вашим текстом.
- Значок программы больше не меняется после нажатий на медведя.

### Обновление

Профиль 0.6.5T открывается как есть, и его можно снова открыть в 0.6.5T. Формат профиля не менялся. Прежняя версия не знает размера окна, свёрнутой части, валюты курса и выключателя сценок: вернувшись в неё, эти четыре выбора вы потеряете.

### Проверка и ограничения

Тесты кошелька, цепи, доставки и интерфейса проходят. Код проверен в три круга: по модулям, по сценариям и заново целиком. Независимого аудита не было. Новые фразы на восьми языках не проверяли носители. Окно Mac на Intel вживую не смотрели.

В окне Mac пока нет курса с калькулятором, строки «Без адреса» в первом шаге отправки, списка файлов и сценок.

Известное ограничение прежнее: посторонний может на время занять места приёма через Tor, и платежи по адресу не пройдут, пока он не отключится. Украсть монеты так нельзя. Примите платёж через Nostr или Slatepack.

<a id="en"></a>
## English

The main window is narrower and calmer, the balance no longer disappears when a block arrives, and there is a calculator beside the price.

### Mac: macOS 26 is required

The Mac packages now need **macOS 26**. There are two, for Apple silicon and for Intel, both with the new SwiftUI window. For earlier systems (Apple silicon with macOS 14–15, Intel with macOS 11–15), [version 0.6.5T](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5T) remains: it will announce 0.6.6, but the new program does not start on an earlier system.

### Main screen

- **The balance stays.** While the wallet checks a new block or waits for an answer, the last known amount remains on the screen. Until anything is found you see a zero and the words “Looking for your GRIN”.
- **The right part folds.** In the simple view it is folded from the start, with a handle at the edge of the window. “Waiting for you” is always in sight.
- **The window opens smaller** and remembers its size.
- **The price turns over** at a press: USDT or BTC. The sign beside it shows what your GRIN are worth, the network fee and a calculator.
- **The sync time** in the header is shown whole in every language.
- The tiles now have Point of sale and For miners.

### Sending

- The sign beside “Whom” opens the whole list of contacts.
- A payment can start without an address: the wallet makes a Slatepack text and you pass it on yourself.

### Board and exchange

- The board has a People tab: those who have published their contact.
- The connection button asks on the spot whether to switch to Tor or to a direct connection, and does not take you to the network center.
- The exchange window has a calculator. It walks the order book and tells what buying or selling an amount of GRIN comes to, and to what price the market would move. The exchange's fee is not included, and no order is created.

### Settings and themes

- In the simple view the settings fit on one page.
- “Check files” shows where the wallet's files are. You can open the folder, or delete the whole wallet with its password and a mark that the words are written down.
- The windows of the Day theme are warm and have no hard frames.

### The bear

A bear lives beside the balance. During the first check it shows what the wallet is busy with, a new block falls into its place, and a prepared payment flies off as a paper plane. The scenes can be switched off in Appearance.

### Fixed

- Coins marked “not to be spent” could be counted twice, or drop out of the total, while the wallet was catching up.
- “Confirm now” promised a few seconds even when the block was minutes late. In that case the window now says what the wallet waits for.
- Mac window: when a new person replied to a listing, the open conversation could change while the draft stayed. The conversation now stays in place.
- Mac window: pressing Return twice sent a message twice.
- A request for GRIN in a conversation warns you when a payment of the same sum has already gone another way: over Tor, by hand or through GlauxMail.
- After an automatic payment to a contact, the question “How to send GRIN” no longer opens again.
- A contact card that got no answer can be sent once more, even if your details or theirs have changed since.
- A stranger cannot hide the board's listings behind a flood of junk: the wallet reads on until it reaches the real ones.
- Back in the send window closes the list of contacts or returns one step, and the amount you typed is kept.
- Working without Tor is no longer shown as a fault in the send window.
- Mac window: a deal paid through the same person's other channel is linked to its payment, and “You received” is announced once the money is in a block.
- Mac window: a listing with a tag the board does not allow no longer disappears together with your text.
- The program's icon no longer changes after pressing the bear.

### Updating

A 0.6.5T profile opens as it is and can be opened in 0.6.5T again. The profile format has not changed. The former version does not know the size of the window, the folded part, the currency of the price or the switch of the scenes: going back to it, you lose these four choices.

### Checks and limits

The tests of the wallet, chain, delivery and interface pass. The code was reviewed in three rounds: by module, by scenario, and once more as a whole. There has been no independent audit. No native speaker has checked the new phrases in eight languages. Nobody has looked at the Mac window on Intel yet.

The Mac window does not have yet: the price with its calculator, the “Without an address” line in the first step of sending, the list of files and the scenes.

The known limit remains: a stranger can occupy the places for receiving over Tor for a while, and payments to your address do not arrive until they disconnect. Coins cannot be stolen this way. Receive the payment over Nostr or as a Slatepack.

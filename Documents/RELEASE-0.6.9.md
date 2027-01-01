# GrinSight 0.6.9

[Скачать / Download](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.9) · [0.6.8 → 0.6.9](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.8...v0.6.9)

<a id="ru"></a>
## Русский

Кошелёк проще и быстрее: старые монеты находятся за секунды, письма и платежи контактам доходят и тогда, когда Tor молчит, а главный экран собран заново.

### Восстановление

- **Старые монеты находятся за секунды.** Сведения о них теперь лежат в самой программе. В нашем замере кошелёк скачал 141 МБ вместо 690, а поиск занял 8 секунд вместо трёх минут. Каждую найденную монету он по-прежнему проверяет по цепи.
- **Дату создания кошелька называть больше не нужно.** Пакеты из-за этого больше на 24 МБ.

### Люди, письма и платежи

- **GlauxMail включён сразу** и первым несёт письма и платежи контактам. Он работает через I2P, без Tor и без чужих реле. Nostr остаётся запасным путём. Если вы выключали GlauxMail сами или выбрали «Всё через Tor», сам он не включится.
- **Если первый путь не доставил, письмо или платёж идёт вторым.** Это копия того же платежа: дважды он не проведётся. Пока хоть один путь ещё может доставить, кошелёк показывает, что платёж ждёт.
- **Добавить человека по имени.** Включите «Меня можно найти по имени», и знакомому останется найти вас и нажать «Добавить».
- **Одна беседа на человека,** какой бы дорогой ни шли письма. Она открывается рядом с деньгами, переводы видны прямо в ней.
- **Кошельки сверяются сами,** окно с шестью словами больше не всплывает. Сравнить слова вручную по-прежнему можно в карточке человека.
- Визитку и приглашение GlauxMail можно отправить человеку с доски первым сообщением.

### Главный экран

- **Главные действия стали сотами** с картинкой и подписью. На телефоне они стоят под балансом и в «Ещё». «Помощь» и «Настройки» на компьютере рядом с замком.
- **Новый фон** во всех четырёх темах: большие стеклянные соты и мелкое зерно. В «Сиянии» меньше фиолетового.
- **Вопросы ждут там, где вы их решаете:** платежи первой строкой в ленте, просьбы людей в «Людях». Числа у «Кошелька» и «Людей» показывают, сколько их.
- **Состояние перевода называется одинаково** в ленте, беседе и подробностях.

### Tor и доска

- **Поиск пути Tor не замирает, пока открыта оплата,** и не обрывает платёж, который уже идёт.
- **Доска не ждёт молчащих реле.** Запасных реле стало больше.

### Mac

Один пакет для Apple silicon с macOS 26 и для Intel с macOS 15. GlauxMail, быстрый поиск монет и запасной путь платежа есть и в нём. Новый главный экран с сотами появился пока только в Windows, Linux и Android. Для более старых систем остаётся [0.6.5T](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5T), этих исправлений в ней нет.

### Обновление

Профиль 0.6.8 открывается, деньги, история и контакты те же. Обратно может не получиться: после работы в 0.6.9 прежняя версия может не открыть этот профиль.

### Проверка и ограничения

Тесты кошелька, цепи, доставки и интерфейса проходят. Изменения после 0.6.8 прочитали независимые проверяющие, находки перепроверены по коду. Платежи через GlauxMail и через реле проверены двумя кошельками в Testnet. Независимого аудита не было. Восстановление с настоящими старыми монетами, расход батареи с I2P на телефоне и поиск Tor в сетях, где его блокируют, не испытаны. Новые фразы на восьми языках не проверяли носители.

Известные ограничения:

- После перезапуска кошелёк может ещё раз спросить о платеже, который вы уже приняли или отклонили, если его копия пришла вторым путём. Дважды деньги не приходят и не уходят.
- I2P после запуска готовится две-три минуты. До этого письма ждут или идут через Nostr.
- Вставленный адрес grin1 оплачивается через Tor, даже если это адрес вашего контакта. Чтобы платёж шёл через GlauxMail, выберите самого человека.
- Если часы сбиты на дни, Tor и защищённые соединения откажут сами.
- На Linux слова могут остаться в истории буфера обмена, если её ведёт ваша система.
- Посторонний может на время занять места приёма через Tor. Примите платёж через GlauxMail, Nostr или Slatepack.

<a id="en"></a>
## English

A simpler and faster wallet: old coins are found in seconds, letters and payments to contacts arrive even when Tor is silent, and the main screen is put together anew.

### Restoring

- **Old coins are found in seconds.** What is needed to find them now comes with the program. In our measurement the wallet downloaded 141 MB instead of 690, and the search took 8 seconds instead of three minutes. Every coin found is still checked against the chain.
- **You no longer name the date the wallet was made.** The packages are 24 MB larger for it.

### People, letters and payments

- **GlauxMail is on from the start** and is the first to carry letters and payments to contacts. It works over I2P, without Tor and without other people's relays. Nostr stays in reserve. If you had switched GlauxMail off yourself or chose everything over Tor, it does not start by itself.
- **If the first way does not deliver, a letter or a payment goes the second way.** It is a copy of the same payment and cannot go through twice. While either way may still deliver it, the wallet shows that the payment waits.
- **Add a person by name.** Turn on “People can find me by name”, and a friend only has to find you and press “Add”.
- **One conversation per person,** whichever way the letters travel. It opens beside your money and shows the payments too.
- **Wallets compare themselves,** and the window with six words no longer opens by itself. You can still compare the words by hand on the person's card.
- A contact card and a GlauxMail invitation can be the first message to somebody on the board.

### Main screen

- **The main actions are now honeycomb cells** with a picture and a caption. On the phone they are under the balance and in More. On the computer Help and Settings stand beside the lock.
- **A new background** in all four themes: large cells of glass and a fine grain. Aurora has less purple.
- **Questions wait where you answer them:** payments in the first line of the feed, people's requests in People. The numbers at Wallet and People tell how many there are.
- **The state of a payment has the same name** in the feed, the conversation and the details.

### Tor and the board

- **The search for a way through Tor goes on while a payment is open** and does not break off a payment on its way.
- **The board does not wait for silent relays.** There are more relays in reserve.

### Mac

One package for Apple silicon with macOS 26 and for Intel with macOS 15. GlauxMail, the quick search for coins and the second way of a payment are in it too. The new main screen with honeycomb cells is so far only in Windows, Linux and Android. For older systems [0.6.5T](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5T) remains, without these fixes.

### Updating

A 0.6.8 profile opens with the same money, history and contacts. The way back may not work: once used in 0.6.9, a profile may not open in an earlier version.

### Checks and limits

The tests of the wallet, chain, delivery and interface pass. Independent reviewers read the changes since 0.6.8, and their findings were checked again against the code. Payments over GlauxMail and over a relay were tried with two wallets on Testnet. There has been no independent audit. Restoring with real old coins, the battery use of I2P on a phone and the search for Tor in networks that block it have not been tried. No native speaker has checked the new phrases in eight languages.

Known limits:

- After a restart the wallet may ask once more about a payment you have already accepted or declined, if its copy came the second way. No money moves twice.
- I2P needs two or three minutes after the start. Until then letters wait or go over Nostr.
- A pasted grin1 address is paid over Tor, even if it belongs to your contact. To pay over GlauxMail, choose the person.
- If the clock is days off, Tor and secure connections fail by themselves.
- On Linux the words can stay in the clipboard history if your system keeps one.
- A stranger can occupy the places for receiving over Tor for a while. Receive the payment over GlauxMail, over Nostr or as a Slatepack.

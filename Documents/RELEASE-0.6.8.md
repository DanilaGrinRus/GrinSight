# GrinSight 0.6.8

[Скачать / Download](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.8) · [0.6.7 → 0.6.8](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.7...v0.6.8)

<a id="ru"></a>
## Русский

Кошелёк спокойнее: новый блок больше не меняет статус ваших платежей, Tor настраивается сам, а отправить текстом теперь три нажатия. Весь код прочитан построчно в два круга, найденное исправлено.

### Платежи

- **Новый блок не меняет статус платежей.** Раньше, пока кошелёк принимал блок, полученные платежи на несколько секунд становились неподтверждёнными. Теперь он помнит, до какого блока всё проверено. Подпись и биржа по-прежнему ждут полной проверки.
- **Slatepack в три нажатия:** «Отправить», сумма, «Скопировать Slatepack». Получатель, сумма и комиссия на одной странице. Так можно заплатить контакту, на адрес grin1 или вообще без имени.
- **«Вставить» на главном экране.** Кошелёк сам узнаёт адрес, визитку, платёж или ответ и открывает нужное окно. Буфер обмена он читает только по вашему нажатию.
- **В строке прямого платежа по Tor видно, сколько секунд отправитель ещё ждёт.**
- **Каждая отправка в сеть Grin идёт через Tor своей цепочкой**, поэтому выходной узел не свяжет две ваши отправки между собой.
- **После обновления кошелька недавние платежи не теряются**, оплаченный заказ кассы не открывается снова, а отправка без сдачи не мешает новым.

### Tor

- **Кошелёк сам берёт мосты всех видов** и пробует первыми те, что работают в вашей стране. Выбор способа, галочки и свои мосты убраны в «Вручную».
- **Есть запасной путь за мостами**, если служба Tor закрыта: общий список на GitHub и jsDelivr. Из него берутся только открытые мосты Tor Browser.
- **Изменившийся мост снова работает.** Раньше Tor помнил старые настройки моста Snowflake или meek и новые не использовал вовсе.
- **«Не использовать Tor»** включается одним выключателем на первой странице.

### Восстановление и второй кошелёк

- **Можно назвать месяц, когда кошелёк был создан.** Тогда он не скачивает то, что было раньше: в нашем замере 141 МБ вместо 580. Если дата неверна, полный поиск запускается кнопкой «Найти монеты».
- **Второй кошелёк на том же устройстве берёт уже скачанные данные цепи** у первого и проверяет их сам.
- **После создания кошелёк один раз спрашивает, записать ли слова.** Пока они не записаны, деньги он не принимает и говорит об этом прямо.

### Доска и биржа

- **Доска видна сразу:** объявления с прошлого раза показываются до подключения, с пометкой, когда они сохранены. На диске лента зашифрована. Одно молчащее реле больше ничего не задерживает и не стирает.
- **Вывод GRIN с OrkoSwap через Tor** на свой адрес или на чужой grin1. Для своего адреса кошелёк сам примет только заказанную сумму.
- **Заявка из калькулятора одним нажатием.** На биржу она уходит только после вашей проверки.
- **Биржа называет причину**, если запрос ждёт или отклонён, и не теряет то, что вы подтвердили.

### Безопасность и надёжность

- **Неверные часы устройства не останавливают кошелёк.** Время он берёт у трёх независимых источников и советует поправить часы.
- **Память защищена от враждебных реле:** непрочитанных сообщений хранится не больше заданного предела.
- **Полный диск назван сразу**, а не выглядит зависанием. Неудачная смена подключения не возвращает прежнее соединение.
- **Платёж с ветки, которую сеть бросила, не остаётся подтверждённым.**
- **Старые файлы убираются сами:** прежние части цепи и распакованные копии переносной версии для Windows.
- Скрытых файлов с настройками проверки цепи больше нет. Если такой файл включал дополнительную проверку, кошелёк неделю говорит, что её больше нет.

### Вид

- Углы сот мягче, значки в шапке одинаковые, первая страница проще.
- Android: поиск по имени Goblin больше не занимает весь экран, «Назад» закрывает верхнее окно.

### Mac

Один пакет для Apple silicon с macOS 26 и для Intel с macOS 15. Калькулятор биржи, вывод через Tor, новый поиск Tor и Slatepack в три нажатия есть и в окне Mac. Для более старых систем остаётся [0.6.5T](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5T), этих исправлений в ней нет.

### Обновление

Профиль 0.6.7 открывается, деньги, история и контакты те же. Обратно может не получиться: после работы в 0.6.8 версия 0.6.7 может не открыть этот профиль. Файл переноса из 0.6.8 прежние версии тоже могут не принять. Обновление прямо из версий 0.4.8 и 0.4.9 убрано: скачайте пакет и установите его поверх.

### Проверка и ограничения

Тесты кошелька, цепи, доставки и интерфейса проходят. Весь код прочитали несколько проверяющих в два круга, находки перепроверены по коду. Независимого аудита не было. Поиск Tor не испытан в сетях, где Tor блокируют. Вывод с биржи через Tor не проверен на настоящем счёте. Новые фразы на восьми языках не проверяли носители.

Известные ограничения:

- Если часы сбиты на дни, Tor и защищённые соединения откажут сами.
- На Linux слова могут остаться в истории буфера обмена, если её ведёт ваша система.
- Посторонний может на время занять места приёма через Tor. Примите платёж через Nostr или Slatepack.

<a id="en"></a>
## English

A calmer wallet: a new block no longer changes the status of your payments, Tor sets itself up, and paying as text takes three presses. All of the code was read line by line in two rounds, and what was found is fixed.

### Payments

- **A new block does not change the status of payments.** While the wallet took a block in, received payments used to turn unconfirmed for some seconds. It now remembers up to which block everything was checked. Signing and the exchange still wait for the full check.
- **A Slatepack in three presses:** “Send”, the amount, “Copy the Slatepack”. The recipient, the amount and the fee are on one page. You can pay a contact, a grin1 address or nobody in particular.
- **“Paste” on the main screen.** The wallet recognises an address, a card, a payment or a reply and opens the right window. It reads the clipboard only when you press.
- **A direct payment over Tor shows how many seconds the sender still waits.**
- **Each transaction goes to the Grin network over a Tor circuit of its own**, so an exit cannot link two of yours.
- **Recent payments survive an update of the wallet.** A paid till order does not open again, and a payment without change does not block new ones.

### Tor

- **The wallet gets bridges of every kind by itself** and first tries those that work in your country. Choosing a way, the ticks and your own bridges are under “By hand”.
- **There is a second way to bridges** when the Tor service is blocked: a public list on GitHub and jsDelivr. Only the open bridges of Tor Browser are taken from it.
- **A bridge with new settings is no longer hidden by what Tor remembers of the old ones.** A Snowflake or meek entrance that had changed was not used at all.
- **“Do not use Tor”** is one switch on the first page.

### Restoring and a second wallet

- **You can name the month the wallet was made.** It then does not download what is older: 141 MB instead of 580 in our measurement. If the date is wrong, “Find coins” searches everything.
- **A second wallet on the same device takes the chain data** the first has downloaded, and checks it itself.
- **After a wallet is made it asks once whether to write down the words.** Until they are written down it takes no money, and says so.

### Board and exchange

- **The board is there at once:** listings of the last time are shown before the connection, with the time they were saved. The feed is encrypted on the disk. One silent relay no longer delays or erases anything.
- **Withdrawing GRIN from OrkoSwap over Tor**, to your own address or to another grin1. For your own address the wallet accepts by itself only the sum you ordered.
- **An order from the calculator in one press.** It goes to the exchange only after you have checked it.
- **The exchange names the reason** when a request waits or is refused, and does not lose what you have confirmed.

### Security and reliability

- **A wrong clock of the device does not stop the wallet.** It takes the time from three independent sources and advises you to set the clock.
- **Memory is protected against hostile relays:** unread messages are kept only up to a limit.
- **A full disk is named at once** and does not look like a hang. A failed change of the connection does not bring the earlier one back.
- **A payment of a branch the network has left does not stay confirmed.**
- **Old files are removed by themselves:** earlier parts of the chain and unpacked copies of the Windows portable version.
- There are no hidden files with settings of the chain check any more. If such a file had turned on an extra check, the wallet says for a week that it is gone.

### Look

- Softer corners of the cells, equal icons in the header, a simpler first page.
- Android: the search by a Goblin name no longer takes the whole screen, and “Back” closes the window on top.

### Mac

One package for Apple silicon with macOS 26 and for Intel with macOS 15. The exchange calculator, withdrawing over Tor, the new search for Tor and the Slatepack in three presses are in the Mac window too. For older systems [0.6.5T](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5T) remains, without these fixes.

### Updating

A 0.6.7 profile opens with the same money, history and contacts. The way back may not work: once used in 0.6.8, a profile may not open in 0.6.7. Earlier versions may not take a transfer file of 0.6.8 either. Updating straight from 0.4.8 and 0.4.9 is gone: download the package and install it over the old one.

### Checks and limits

The tests of the wallet, chain, delivery and interface pass. Several reviewers read all of the code in two rounds, and their findings were checked again against the code. There has been no independent audit. The search for Tor has not been tried in networks that block Tor. Withdrawing from the exchange over Tor has not been tried on a real account. No native speaker has checked the new phrases in eight languages.

Known limits:

- If the clock is days off, Tor and secure connections fail by themselves.
- On Linux the words can stay in the clipboard history if your system keeps one.
- A stranger can occupy the places for receiving over Tor for a while. Receive the payment over Nostr or as a Slatepack.

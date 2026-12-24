# GrinSight 0.6.4

[Скачать / Download](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.4) · [0.6.3 → 0.6.4](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.3...v0.6.4)

<a id="ru"></a>
## Русский

### Касса принимает оплату без нажатия

Раньше каждую оплату нужно было принять кнопкой. Теперь можно включить «Принимать без нажатия…» и ввести пароль. Кошелёк примет платёж через Tor сам, если его сумма точно равна сумме открытого заказа. Любой другой платёж по-прежнему ждёт вас.

- После блокировки или нового входа автоприём нужно включить заново.
- «Оплачен» появляется только после подтверждений в цепи.
- Если покупатель передумал, заказ можно открыть снова. Без оплаты он откроется сам примерно через десять минут.

### Раздел для майнеров

Включите его в настройках. GrinSight не майнит и не запускает майнеры. Он принимает то, что вам платит пул.

- **Выплаты:** ваш адрес с QR, автоприём от выбранной суммы, список полученного и сохранение в файл.
- **Пулы и программы:** настройки 2Miners, Grinium, lepool и G2Pool, инструкции для iPollo G1, lolMiner и GMiner.
- **Доход:** расчёт по вашей скорости, мощности и цене за свет. Сложность сети кошелёк берёт из проверенной цепи.

Автоприём выплат выключен, пока вы не включите его паролем. Отправителя платежа через Tor кошелёк проверить не может, поэтому примет платёж от любого, кто знает адрес. Потратить ваши монеты так нельзя. Автоприём кассы и автоприём выплат одновременно не работают.

### Что исправлено

Мы прошли все сценарии от кнопки до ядра и исправили 32 ошибки. Самые заметные:

- Оплата заказа, принятая на главном экране, теперь засчитывается заказу в кассе.
- Команда вроде «send 5 to Anna» больше не выбирает другой контакт, а сумма «1 000» не превращается в 1.
- Контакт с подписанной визиткой теряет отметку «проверен», если его адрес сменили.
- «Оплатить» в сделке открывается сразу с получателем, а «Попросить оплату» находит контакт. Нужна визитка собеседника, принятая в этой версии.
- Сделка не предлагает оплатить ещё раз, пока созданный платёж к ней привязывается.
- Платёж, пришедший после срока или отмены, больше не остаётся «предварительным» навсегда.
- Slatepack можно вставить вместе с сообщением, в котором он пришёл.
- Если подпись открыть не удалось или контакт нельзя удалить, кошелёк говорит почему.
- Отклонённое объявление остаётся в черновике.
- В китайском, японском и корейском больше не пропадают знаки.

### Обновление

Профиль 0.6.3 открывается как есть. Если в кассе есть заказ, который принят автоматически или открыт снова, версия 0.6.3 не прочитает список заказов. Если вы приняли визитку на доске, 0.6.3 не прочитает и доску этого профиля. Сам кошелёк в ней откроется.

### Проверка и ограничения

Тесты кошелька, цепи, доставки и интерфейса проходят на Windows и Linux, код для Android собирается. Вживую автоприём оплаты и настоящая выплата пула через Tor пока не проверены: начните с маленькой суммы. Команды для майнеров взяты со страниц пулов и авторов программ, на оборудовании мы их не запускали. Переводы, кроме русского и английского, сделаны автоматически. Независимого аудита не было.

Известное ограничение: три пустых запроса через Tor могут на 40 секунд занять место для ручного приёма. Украсть монеты так нельзя, открытых заказов кассы это не касается.

<a id="en"></a>
## English

### The till accepts payments without a tap

Until now every payment had to be accepted with a button. You can now turn on automatic acceptance in the till with your password. The wallet then accepts a Tor payment by itself when its sum is exactly that of an open order. Any other payment still waits for you.

- Turn it on again after every lock or sign-in.
- "Paid" appears only after confirmations in the chain.
- If the buyer changes their mind, you can open the order again. An unpaid order opens again by itself after about ten minutes.

### A section for miners

Turn it on in the settings. GrinSight does not mine and does not start miners. It receives what a pool pays you.

- **Payouts:** your address with a QR code, automatic acceptance from a sum you choose, a list of what came, and saving to a file.
- **Pools and programs:** settings for 2Miners, Grinium, lepool and G2Pool, instructions for iPollo G1, lolMiner and GMiner.
- **Income:** an estimate from your speed, power and electricity price. The network difficulty comes from the chain your wallet verified.

Automatic acceptance of payouts stays off until you turn it on with your password. The wallet cannot verify who sends a Tor payment, so it accepts one from anyone who knows the address. Nobody can spend your coins this way. The till and the payouts cannot accept automatically at the same time.

### What is fixed

We followed every scenario from the button to the core and fixed 32 faults. The most visible ones:

- A payment for an order that you accept on the main screen now counts for that order in the till.
- A command such as "send 5 to Anna" no longer picks another contact, and the sum "1 000" does not become 1.
- A contact with a signed card loses its "verified" mark if its address was changed.
- "Pay" in a deal opens with the recipient filled in, and "Ask for payment" finds the contact. It needs a card of the other person accepted in this version.
- A deal does not offer to pay again while the payment you made is being linked to it.
- A payment that comes after its deadline or after a cancel no longer stays "preliminary" for ever.
- A Slatepack can be pasted together with the message it came in.
- When signing cannot be opened or a contact cannot be deleted, the wallet says why.
- A refused listing stays in your draft.
- Chinese, Japanese and Korean texts no longer lose characters.

### Updating

A 0.6.3 profile opens as it is. If the till has an order that was accepted automatically or opened again, 0.6.3 cannot read the list of orders. If you accepted a contact card on the board, 0.6.3 cannot read the board of this profile either. The wallet itself still opens there.

### Checks and limits

The tests of the wallet, chain, delivery and interface pass on Windows and Linux, and the Android code builds. Automatic acceptance and a real pool payout over Tor have not been tried live yet: start with a small amount. The miner commands come from the pages of the pools and the authors; we did not run them on hardware. Translations other than Russian and English were made automatically. There has been no independent audit.

Known limit: three empty Tor requests can occupy the places for manual acceptance for 40 seconds. Coins cannot be stolen this way, and open orders of the till are not affected.

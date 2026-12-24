# GrinSight 0.6.2

[Скачать / Download](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.2) · [0.5.6 → 0.6.2](https://github.com/DanilaGrinRus/GrinSight/compare/v0.5.6...v0.6.2)

<a id="ru"></a>
## Русский

> **Касса и сделки на доске в 0.6.2 не работают.** Исправлено в [0.6.3](RELEASE-0.6.3.md#ru).

**Перед обновлением сохраните слова восстановления и копию профиля.** Обычный профиль 0.5.6 открывается как есть. Если вы восстановите кошелёк из файла переноса с прежними платежами, версия 0.5.6 этот профиль уже не откроет.

### Платежи

- **Одно поле «Кому».** Введите имя или вставьте адрес, кошелёк сам выберет способ доставки. Другие способы остались под ссылкой. Первыми стоят те, кому вы платили недавно.
- **Платёж контакту ждёт до 7 дней** вместо 15 минут. Получатель может открыть кошелёк позже. Отправителю кошелёк закрывать нельзя, пока не пришёл ответ: иначе платёж не подписать.
- **Ход платежа по шагам.** Видно, что уже сделано и чей сейчас ход. Если нужна ваша подпись, рядом есть кнопка «Проверить и подписать».
- **Вставка и QR из картинки.** Вставьте любой текст или выберите картинку с кодом: кошелёк скажет, что это — адрес, визитка, счёт, платёж или приглашение. Сам он ничего не отправляет. Чтение картинок есть на Windows и Linux.
- **Без Tor** отправка стала надёжнее: платёж объявляется сети повторно, пока его не увидят другие ноды.

### Восстановление

- **Файл переноса `.gst` теперь можно не только создать, но и восстановить.** Нужны слова, файл и его пароль. Вернутся контакты, переписка, группы и прошлые платежи, настройки — по желанию. Монеты кошелёк находит по словам.
- **Проверка копии.** Кошелёк скажет, читается ли файл и от этого ли он кошелька, и запомнит дату.

### Касса и сделки

- **Режим кассы** для продавца включается в «Настройки → Операции». Покупатель видит сумму и QR, продавец принимает платёж и следит за подтверждениями. Цену можно задать в USDT или BTC, продажи сохраняются в таблицу. По умолчанию режим выключен.
- **Сделки на доске.** В переписке по объявлению можно записать условия, заплатить и привязать платёж. «Оплачен» появляется только после подтверждений в цепи.
- **Объявления:** отметка «Продано», повторная публикация, черновик и сохранённый поиск. В новом кошельке доска и биржа включены сразу.

### Понятное состояние

- На главной коротко сказано, как дела: «Всё работает», «Есть неполадки» или ход сверки. Работа без Tor неполадкой не считается, это ваш выбор.
- Каждая неполадка названа, с причиной и советом. Отчёт об ошибке не содержит адресов и сумм.

### Контакты

- Перед принятием новой визитки кошелёк показывает, что она изменит у сохранённого контакта.
- Контакт может переехать на новую личность, если переезд подписан старым и новым ключом.

### Языки

Интерфейс переведён на **турецкий и испанский**, вместе с уведомлениями на Android и названиями мест на доске. Всего языков девять. Носители языка новые переводы пока не проверяли: если увидите ошибку, напишите нам.

### Безопасность

Собственный код проверен по частям, каждую находку перепроверяли второй раз по коду. Исправлено 62 ошибки, из них одна серьёзная: после переноса установленной программы кошелёк с визитками v2 мог не найтись, хотя данные были целы. Способа украсть деньги или подсунуть кошельку поддельную цепь не найдено. **Независимого аудита не было.** Из кода убраны 22 тысячи неиспользуемых строк.

**RISC Zero.** 15 декабря в RISC Zero 3.1.0 и более ранних нашли критическую ошибку: доказательство можно подделать ([GHSA-2hwm-f3w3-mqh4](https://github.com/risc0/risc0/security/advisories/GHSA-2hwm-f3w3-mqh4)). GrinSight 0.5.6 и новее принимает только те доказательства, которые встроены в выпуск, и сначала сверяет их контрольную сумму, поэтому чужую подделку отбросит. Но сама квитанция сейчас не доказывает историю до блока 4 149 868: за неё отвечают файлы выпуска и наш отдельный пересчёт. На исправленную версию перейдём, когда заново создадим доказательства. Если у вас 0.5.5 или старше, обновитесь.

**Зависимости** сверены с базой RustSec от 23 декабря: ни одна из 19 записей об уязвимостях и ненадёжном коде в программах не достижима.

### Чего пока нет

- На Android нет чтения QR из картинки. Сканера камерой нет ни в одной сборке.
- Файл переноса не содержит слов восстановления, доски, биржи и ключа GlauxMail.
- Восстановленный из файла старый входящий платёж может стоять в истории дважды: из копии и как монета, найденная в цепи. Баланс при этом верный.

**Поставка.** Windows x64, macOS Apple Silicon, Linux x86_64 в двух изданиях и Android ARM64. [Проверить скачанный файл](https://github.com/DanilaGrinRus/GrinSight/blob/v0.6.2/Documents/VERIFY_RU.md).

<a id="en"></a>
## English

> **The till and the deals of the board do not work in 0.6.2.** Fixed in [0.6.3](RELEASE-0.6.3.md#en).

**Before upgrading, save your recovery words and a copy of your profile.** An ordinary 0.5.6 profile opens as it is. If you restore a wallet from a transfer file that holds earlier payments, version 0.5.6 can no longer open that profile.

### Payments

- **One "To" field.** Type a name or paste an address and the wallet picks the delivery method. Other methods are behind a link. People you paid recently come first.
- **A payment to a contact waits up to 7 days** instead of 15 minutes, so the recipient can open their wallet later. The sender must keep the wallet open until the reply arrives, otherwise the payment cannot be signed.
- **Payments shown in steps.** You see what is done and whose turn it is. When your signature is needed, "Review and sign" is right there.
- **Paste anything, or read a QR code from a picture.** The wallet tells you what it is: an address, a contact card, an invoice, a payment or an invitation. It never sends anything by itself. Reading pictures works on Windows and Linux.
- **Sending without Tor** is more reliable: a payment is announced again until other nodes have seen it.

### Recovery

- **A `.gst` transfer file can now be restored, not only created.** You need your words, the file and its password. Contacts, messages, groups and past payments come back, settings on request. The wallet finds your coins from the words.
- **Checking a copy.** The wallet tells you whether the file can be read and belongs to this wallet, and remembers the date.

### Till and deals

- **Till mode** for sellers is under Settings → Operations. The buyer sees the amount and a QR code; the seller accepts the payment and watches its confirmations. Prices can be set in USDT or BTC, and sales can be saved as a spreadsheet. It is off by default.
- **Deals on the board.** In a conversation about a listing you can write down the terms, pay and link the payment. "Paid" appears only after confirmations on the chain.
- **Listings:** mark as sold, publish again, one draft and saved searches. In a new wallet the board and the exchange are on from the start.

### A state you can read

- The main screen says it in a few words: "Everything works", "There are problems", or how far the check has got. Working without Tor is your choice and not a problem.
- Every problem is named with its cause and advice. The error report holds no addresses or amounts.

### Contacts

- Before you accept a new contact card, the wallet shows what it would change in the saved contact.
- A contact can move to a new identity when both the old and the new key have signed the move.

### Languages

The interface is now also in **Turkish and Spanish**, including Android notifications and place names on the board. That makes nine languages. Native speakers have not reviewed the new translations yet, so please tell us about mistakes.

### Security

Our own code was reviewed part by part, and every finding was checked a second time against the code. 62 faults were fixed. One was serious: after an installed copy was moved, a wallet with v2 contact cards might not be found, although its data was intact. No way to steal money or to feed the wallet a forged chain was found. **There has been no independent audit.** 22 thousand unused lines were removed.

**RISC Zero.** On 15 December a critical flaw was published in RISC Zero 3.1.0 and earlier: a proof can be forged ([GHSA-2hwm-f3w3-mqh4](https://github.com/risc0/risc0/security/advisories/GHSA-2hwm-f3w3-mqh4)). GrinSight 0.5.6 and later accept only the proofs built into the release and compare their checksum first, so a forged one is refused. For now, though, the receipt by itself does not prove the history up to block 4,149,868: that rests on the release files and on our separate recomputation. We will move to the fixed version once the proofs have been made again. If you use 0.5.5 or older, please update.

**Dependencies** were checked against the RustSec database of 23 December: none of the 19 vulnerability and unsoundness entries can be reached in our programs.

### Not there yet

- Android cannot read a QR code from a picture. No build scans with the camera.
- A transfer file does not hold the recovery words, the board, the exchange or the GlauxMail key.
- An old incoming payment restored from a file may appear twice in the history: from the copy and as a coin found on the chain. The balance is correct.

**Packages.** Windows x64, macOS on Apple silicon, Linux x86_64 in two editions, and Android ARM64. [Verify your download](https://github.com/DanilaGrinRus/GrinSight/blob/v0.6.2/Documents/VERIFY_EN.md).

# GrinSight 0.6.7

[Скачать / Download](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.7) · [0.6.6 → 0.6.7](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.6...v0.6.7)

<a id="ru"></a>
## Русский

В этой версии закрыты ошибки, связанные с безопасностью. **Обновитесь.** Кошелёк также быстрее находит дорогу через Tor, а кнопки стали сотами.

Большую часть ошибок нашёл и подробно описал whiteblackman. Спасибо.

### Безопасность и платежи

- **Чужая визитка не притворится вашим контактом.** Раньше составленная с умыслом визитка могла сохраниться под тем же именем, что и знакомый вам человек, и платёж по имени ушёл бы не туда.
- **Новые монеты получают случайный номер ключа.** Кошелёк, восстановленный из слов, или второй кошелёк с теми же словами больше не выдают ключи по одному и тому же счёту. Обычный grin-wallet находит такие монеты в основном счёте. Автоприём, кроме того, записывает занятые номера и не выдаёт один номер дважды.
- **Вернувшаяся монета.** Если уже потраченная монета снова появилась в цепи, кошелёк предупреждает и тратит её первой, чтобы её не забрала старая транзакция.
- **Непрошедший платёж не уйдёт сам второй раз.** В редком случае, после глубокой смены цепи или когда его монету создали заново, такой платёж мог снова отправиться без вопроса. Если вы уже заплатили ещё раз, получатель получил бы деньги дважды. Теперь кошелёк ждёт вашего решения: отправить его или вернуть деньги себе.
- **Две копии кошелька.** Если монету платежа уже потратила другая копия, кошелёк говорит, что это мог быть тот же платёж, и советует спросить получателя, прежде чем платить снова.
- **Доказательство оплаты проверяется строже.** Адрес, подпись которого может подделать кто угодно, больше не принимается.
- **Подпись другой стороны сверяется полностью** ещё до того, как кошелёк потратит свою. Раньше платёж мог застрять на последнем шаге.
- **Отменённый приём не отвечает повторно**, а ответ, который ещё уходит через Nostr, останавливается.
- **Окно на компьютере запирается само**, если им не пользоваться 15 минут. Кошелёк при этом работает: начатые платежи завершаются, новые принимаются, выплаты майнеру и касса не выключаются. Срок меняется в «Настройки» → «Безопасность»: 5, 15, 30, 60 минут или «Никогда».
- **Файл нельзя сохранить в папку самого кошелька.** Файл с неудачным именем мог помешать кошельку открыться.
- Усилены проверки данных, которые приходят от узлов сети.

### Люди

- **Добавить человека — одно нажатие, без пароля и без сверки слов.** «Поделиться собой» даёт ссылку на одного человека, на 7 дней, или QR с экрана, на 10 минут. Он нажимает «Добавить», у вас он появляется сам. Одновременно быть в сети не нужно.
- **Платежи от него принимаются без вопроса**, если включён автоприём. Так будет, пока ключ и адрес те же, что были проверены.
- **Кошелёк говорит, откуда знает человека:** «Проверен при встрече», «Проверен по ссылке», «Данные совпадают» или «Шесть слов совпали». «Проверен при встрече» видит тот, кто показывал экран.
- **Если по ссылке пришёл кто-то ещё**, автоприём останавливается, и кошелёк спрашивает, кто из них ваш человек.
- **Чего это не ловит:** если посредник подменил саму ссылку, кошелёк не заметит. От этого защищает встреча или сравнение шести слов голосом: оно осталось в карточке человека.
- Для сайта и доски остаётся визитка с постоянным кодом. По ней каждого вы принимаете сами.

### Первый запуск

- **До главного экрана два шага:** «Создать кошелёк» и пароль. Мастера настройки больше нет.
- **24 слова кошелёк просит при первом «Получить».** Пока они не записаны, он не показывает адрес и не берёт деньги ни одним путём, поэтому потерять можно только пустой кошелёк. Старых кошельков это не касается.

### Копия контактов и истории

- **Копия обновляется сама.** 24 слова возвращают деньги, но не контакты и переписку. Выберите папку один раз, и кошелёк будет сам хранить в ней свежую копию.
- **Её открывают ваши 24 слова**, другой пароль не нужен. У кого есть и файл, и слова, тот прочтёт и переписку: храните их отдельно.
- Копия не затирает чужой файл и копию другой установки. Объявлений доски, входа на биржу и сетевых настроек в ней нет.
- Файл переноса со своим паролем остался.

### Новые версии

- **Кошелёк сам скачает обновление и проверит подпись**, когда вы нажмёте «Скачать обновление». Качает он тем же путём, каким работает: через Tor или напрямую. Устанавливаете вы сами. На Android остаётся ссылка.

### Точка цепи

- **Одна точка вместо четырёх файлов.** `base.gszkr` доказывает заголовки, ядра, непотраченные монеты и их баланс до своего блока. Она сделана на исправленной RISC Zero 3.2.0.
- **Встроена точка блока 4 169 700**, [она опубликована](https://github.com/DanilaGrinRus/GSZKR/releases/tag/point-4169700) вместе со всеми доказательствами, из которых собрана. Внешней проверки её программ ещё не было. Лучшую цепь, старые траты и зрелость наград кошелёк проверяет сам, без точки.
- **Прежние точки не принимаются.** Они сделаны на версии, где доказательство можно подделать. Старые файлы остаются на диске и не читаются. Сохранить, выбрать или раздать теперь можно только один файл `.gszkr`.
- **Цепь кошелёк проверяет сам.** Точка действует, только когда её блок найден на лучшей проверенной цепи.
- **Можно назвать источник новых точек:** программу на этом компьютере, устройство дома или адрес в интернете, на любом устройстве и через Tor. По умолчанию источника нет.
- **Проверить точку без кошелька** можно программой `verify-point`, [как это сделать](VERIFY_RU.md#point).

### Слова для восстановления

Скопированные слова остаются в буфере минуту, чтобы их можно было вставить, и потом стираются. Раньше они исчезали сразу, как закрывалось окно. Если скопировать не удалось, Windows-версия скажет об этом.

### Tor

- **Поиск быстрее.** Если способ молчит, рядом начинается следующий. Способ, который Tor сам считает застрявшим, уступает очередь.
- **Кошелёк ищет сам.** Когда Tor несколько минут не отвечает, кошелёк пробует другие разрешённые вами способы Tor. На прямое соединение он не переходит, вставленные вами мосты не меняет. Выключатель есть в настройках мостов.
- **Мосты WebTunnel кошелёк запрашивает сам**, если Tor не открылся. Запрос идёт мимо Tor, и сеть, через которую он проходит, видит ваш IP. Отключить это можно галочкой в настройках мостов, выбор сохраняется. Со своими мостами и при работе без Tor запросов нет.
- **Tor, пропавший во время работы, больше не считается рабочим.** Кошелёк замечает это примерно через три минуты.
- **Кошельком можно пользоваться, пока он ищет.** В шапке стоит «Ищу Tor», ход поиска с медведем открывается по нажатию.
- **Один вопрос вместо окна настройки**, и только если не открылся ни один способ: искать дальше, вставить свой мост или работать без Tor.
- **Понятнее при сбое.** Кошелёк отдельно говорит о неверных часах, об отсутствии интернета и о сети, которая блокирует Tor.

### Связь и доска

- **Одно подключение на реле вместо отдельного на каждый контакт.** Письмо проверяется сразу, чужое не хранится, для остальных есть предел памяти. Поток чужих писем больше не занимает память кошелька.
- Приглашения в контакты не теряются, когда на реле много писем или когда список приглашений полон.
- Одно испорченное приглашение GlauxMail больше не отключает прямую связь со всеми.
- Запрос GlauxMail на оплату, на который не ответили неделю, уходит с экрана. Старые письма освобождают место, только когда ящик полон.
- Объявление на доске нельзя навсегда забить чужими ответами. Беседу можно удалить, а ожидающего собеседника отклонить; сам кошелёк ваши беседы не убирает.
- Раздача доказательств цепи не останавливается из-за одного медленного клиента.

- **Сбои, которые кошелёк чинит сам, больше не пугают в шапке.** Он называет их, только если не справился за отведённый срок, от 20 секунд до 5 минут. В «Неполадках» они видны сразу.
- **Два кошелька дома.** Узлы сети принимают одно соединение с одного интернет-адреса, и второй кошелёк мог не найти ни одного. Теперь кошелёк не держит лишние узлы, чаще пробует снова, называет причину, а в запасе у него есть список публичных узлов.

### Биржа и доска

- **Нажатие на строку стакана заполняет заявку**: сторону, цену и количество. Отправляете её вы сами, после проверки.
- **Новый калькулятор.** «По стакану» считает, во что обойдётся сумма по нынешним заявкам, «По своей цене» — по вашей. Считает в обе стороны и переносит результат в заявку.
- **Проверка заявки больше не пропадает**, пока биржа обновляет данные.
- **Доска проще:** три вкладки, поиск и фильтры списком. Объявление раскрывается нажатием, один автор не занимает всю ленту.

### Сеть Grin

- **Первая загрузка не останавливается**, когда узлы присылают один и тот же кусок цепи в разном виде. Раньше кошелёк мог ждать около 12 часов.
- **Молчащие узлы заменяются**, если другие показывают более длинную цепь. Раньше кошелёк мог остаться на старом блоке.
- **Узел, который не подтвердил названную высоту цепи, больше не мешает отправке.**
- **Один узел не занимает всю очередь загрузки**, а испорченное сообщение не обрывает чтение остальных.

### После долгого перерыва

- **Кошелёк, который не открывали больше недели, сам догонит цепь.** Старые блоки хранят немногие узлы. Если рядом таких нет, он соберёт нынешнее состояние заново у обычных.
- **Старые платежи остаются подтверждёнными** после обновления начальной точки.
- **Неверное слово при восстановлении не стирает остальные.**
- **Повреждённый файл контактов не запирает кошелёк:** рядом хранится вторая копия.

### Вид

- Кнопки действий стали объёмными сотами и проседают при нажатии. Вкладки и переключатели прежние.
- Медведь виден при любом размере окна.

### Mac

Один пакет для Apple silicon и для Intel. На Apple silicon нужна macOS 26, на Intel macOS 15 или новее. Для более старых систем остаётся [0.6.5T](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5T), этих исправлений в ней нет. Исправления кошелька и связи вошли и в окно Mac, но сот, сценок, нового калькулятора и новой доски в нём нет. Нажатие на строку стакана работает и там.

### Обновление

Профиль 0.6.6 открывается, деньги, история и контакты те же. При первом запуске кошелёк заново проверяет заголовки и сверяет монеты с новой точкой; пока это идёт, платить нельзя. При первом входе профиль получает книгу контактов, поэтому вход один раз дольше обычного. Профиль без вернувшейся монеты и без остановленного платежа и после этого открывается в 0.6.6, но выданные там и здесь личные ссылки перестают действовать, а уровни «по ссылке» и «при встрече» пропадают. Файл переноса из 0.6.7 прежние версии могут не открыть. Если в кошельке появлялась вернувшаяся монета или платёж с пометкой «сам не отправится», 0.6.6 может не открыть и его профиль.

### Проверка и ограничения

Тесты кошелька, цепи, доставки и интерфейса проходят. Изменения прочитали несколько независимых проверяющих, находки перепроверены по коду. Независимого аудита не было. Новый поиск Tor не испытан в сетях, где Tor блокируют. Новые фразы на восьми языках не проверяли носители.

Известные ограничения:

- На Linux слова могут остаться в истории буфера обмена, если её ведёт ваша система.
- Посторонний может на время занять места приёма через Tor, хотя молчащие соединения кошелёк теперь закрывает. Примите платёж через Nostr или Slatepack.

<a id="en"></a>
## English

This version closes errors that concern security. **Please update.** The wallet also finds its way through Tor faster, and the buttons have become honeycomb cells.

Most of the errors were found and described in detail by whiteblackman. Thank you.

### Security and payments

- **A stranger's card cannot pass for your contact.** A card made on purpose could be saved under the same name as somebody you know, and a payment by name would have gone to the wrong person.
- **New coins get a random key number.** A wallet restored from its words, or a second wallet with the same words, no longer hands out keys by the same count. The ordinary grin-wallet finds these coins in its main account. Automatic receiving also writes down the numbers it has taken and never gives one out twice.
- **A coin that comes back.** If a coin you had spent appears on the chain again, the wallet warns you and spends it first, so that the old transaction cannot take it.
- **A failed payment does not go out a second time by itself.** In a rare case, after a deep change of the chain or when its coin was made anew, such a payment could be sent again without a question. If you had already paid once more, the recipient would have got the money twice. Now the wallet waits for your decision: send it, or take the money back.
- **Two copies of a wallet.** If another copy has already spent the coin of a payment, the wallet says that it may have been the same payment, and advises you to ask the recipient before you pay again.
- **Payment proofs are checked more strictly.** An address whose signature anybody can make is no longer accepted.
- **The other side's signature is compared in full** before the wallet spends its own. A payment could get stuck at the last step.
- **A cancelled receipt does not answer again**, and a reply still on its way over Nostr is stopped.
- **On a computer the window locks by itself** when it is not used for 15 minutes. The wallet goes on working: payments under way are finished, new ones are received, and miner payouts and the point of sale stay on. Change the time in Settings → Security: 5, 15, 30, 60 minutes or “Never”.
- **A file cannot be saved into the wallet's own folder.** With an unlucky name it could keep the wallet from opening.
- Data that comes from nodes of the network is checked more strictly.

### People

- **One press adds a person, with no password and no words to compare.** “Share your contact” gives a link for one person, good for 7 days, or a QR code on the screen, good for 10 minutes. They press “Add”, and they appear in your wallet by themselves. You need not be online at the same time.
- **Their payments are accepted without a question** if automatic receiving is on. This holds while the key and the address are the ones that were checked.
- **The wallet says how it knows a person:** “Verified in person”, “Verified by link”, “Details match” or “Six words match”. “Verified in person” is seen by the one who showed the screen.
- **If somebody else comes by the link**, automatic receiving stops and the wallet asks which of them is your person.
- **What this does not catch:** if a go-between replaced the link itself, the wallet will not notice. Meeting in person or comparing the six words by voice protects from that; the comparison is still on the person's page.
- For a website or the board there is still a card with a permanent code. You let in each person yourself.

### The first launch

- **Two steps to the main screen:** “Create a wallet” and a password. The setup wizard is gone.
- **The wallet asks you to write down the 24 words at the first “Receive”.** Until then it shows no address and takes no money in any way, so only an empty wallet can be lost. This does not concern wallets you already have.

### A copy of contacts and history

- **The copy renews itself.** The 24 words bring back the money, but not contacts and messages. Choose a folder once, and the wallet keeps a fresh copy there by itself.
- **Your 24 words open it**; no other password is needed. Whoever has both the file and the words reads your messages too: keep them apart.
- The copy does not replace a file of somebody else or the copy of another installation. Listings of the board, the exchange sign-in and network settings are not in it.
- The transfer file with a password of its own is still there.

### New versions

- **The wallet downloads the update and checks its signature** when you press “Download the update”. It goes the way the wallet works: through Tor or directly. You install it yourself. On Android the link remains.

### The point of the chain

- **One point instead of four files.** `base.gszkr` proves headers, kernels, unspent coins and their balance up to its block. It was made with the fixed RISC Zero 3.2.0.
- **The point of block 4,169,700 is built in.** [It is published](https://github.com/DanilaGrinRus/GSZKR/releases/tag/point-4169700) with every proof it is made of. Its programs have had no outside review yet. The best chain, old spends and the maturity of rewards are checked by the wallet itself, without the point.
- **Earlier points are not accepted.** They were made with a version whose proofs can be forged. The old files stay on the disk and are not read. Only one `.gszkr` file can be saved, chosen or shared now.
- **The wallet checks the chain itself.** The point is in force only when its block is found on the best chain the wallet has checked.
- **You can name a source of new points:** a program on this computer, a device at home or an address on the internet, on any device and over Tor. By default there is no source.
- **You can check a point without a wallet** with the program `verify-point`, [here is how](VERIFY_EN.md#point).

### Recovery words

Copied words stay on the clipboard for a minute so that you can paste them, and are then erased. They used to vanish as soon as the window closed. If copying fails, the Windows version tells you.

### Tor

- **A faster search.** When one way is silent, the next one starts beside it. A way that Tor itself calls stuck gives up its turn.
- **The wallet searches by itself.** When Tor has not answered for several minutes, the wallet tries the other ways of Tor you allow. It does not go over to a direct connection and does not change bridges you pasted. There is a switch in the bridge settings.
- **The wallet asks for WebTunnel bridges by itself** if Tor does not open. The request goes without Tor, and the network that carries it sees your IP. A checkbox in the bridge settings turns this off, and the choice is kept. With your own bridges, or without Tor, nothing is asked for.
- **A Tor that goes away while the wallet runs is no longer called working.** The wallet notices it in about three minutes.
- **You can use the wallet while it searches.** The header says “Looking for Tor”; a press opens the progress with the bear.
- **One question instead of a setup window**, and only when no way opened: keep looking, paste your own bridge or work without Tor.
- **Clearer when it fails.** The wallet tells apart a wrong clock, a missing internet connection and a network that blocks Tor.

### Connection and board

- **One connection per relay instead of one for every contact.** A letter is checked at once, a stranger's is not kept, and the rest has a memory limit. A flood of strangers' letters no longer fills the wallet's memory.
- Contact requests are not lost when a relay holds a lot of mail or when the list of requests is full.
- One broken GlauxMail invitation no longer takes away the direct connection with everybody.
- A GlauxMail payment request that nobody answered for a week leaves the screen. Old letters give up their place only when the mailbox is full.
- A listing on the board cannot be filled up for ever with strangers' replies. You can remove a conversation and decline a person who waits; the wallet does not remove your conversations by itself.
- Sharing chain proofs does not stop because of one slow client.

- **Failures the wallet mends by itself no longer alarm you in the header.** It names them only if it has not managed in time, from 20 seconds to 5 minutes. In “Problems” they are seen at once.
- **Two wallets at home.** Nodes of the network take one connection from an internet address, and a second wallet could find none. The wallet no longer keeps more nodes than it needs, tries again sooner, says why, and has a list of public nodes in reserve.

### Exchange and board

- **A press on a row of the order book fills in the order**: side, price and quantity. You still review it and place it yourself.
- **A new calculator.** “By the order book” counts what an amount costs at the present orders, “At my own price” counts at yours. It works both ways and carries the result into the order.
- **The review of an order no longer vanishes** while the exchange's data is read again.
- **A simpler board:** three tabs, a search, and filters as a list. A press opens a listing, and one author cannot fill the whole feed.

### The Grin network

- **The first download no longer stops** when nodes send the same piece of the chain in different forms. The wallet could wait for about 12 hours.
- **Silent nodes are replaced** when others show a longer chain. The wallet could stay on an old block.
- **A node that does not prove the height it claims no longer holds up sending.**
- **One node cannot take the whole download queue**, and a broken message does not stop the reading of the others.

### After a long break

- **A wallet not opened for more than a week catches up by itself.** Few nodes keep old blocks. If none is at hand, it collects the present state anew from ordinary ones.
- **Old payments stay confirmed** when the starting point is renewed.
- **One wrong word at a restore no longer erases the others.**
- **A damaged contacts file does not lock the wallet:** a second copy is kept beside it.

### Look

- Action buttons are raised honeycomb cells and sink when pressed. Tabs and switches are as before.
- The bear is in sight in a window of any size.

### Mac

There is one package for Apple silicon and for Intel. Apple silicon needs macOS 26, Intel macOS 15 or later. For earlier systems [0.6.5T](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5T) remains, without these fixes. The Mac window has the fixes of the wallet and the connection, but not the cells, the scenes, the new calculator and the new board. A press on a row of the order book works there too.

### Updating

A 0.6.6 profile opens with the same money, history and contacts. At the first start the wallet checks the headers again and compares the coins with the new point; until that is done it cannot pay. The first unlock gives the profile its book of contacts, so once it takes longer than usual. A profile without a coin that has come back and without a stopped payment still opens in 0.6.6 afterwards, but personal links given out stop working and the levels “by link” and “in person” are gone. Earlier versions may not open a transfer file made by 0.6.7. If a spent coin has come back in the wallet, or a payment is marked “not sent by itself”, 0.6.6 may not open its profile either.

### Checks and limits

The tests of the wallet, chain, delivery and interface pass. Several independent reviewers read the changes, and their findings were checked again against the code. There has been no independent audit. The new search for Tor has not been tried in networks that block Tor. No native speaker has checked the new phrases in eight languages.

Known limits:

- On Linux the words can stay in the clipboard history if your system keeps one.
- A stranger can occupy the places for receiving over Tor for a while, although the wallet now closes silent connections. Receive the payment over Nostr or as a Slatepack.

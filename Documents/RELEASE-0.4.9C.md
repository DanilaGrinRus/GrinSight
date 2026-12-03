# GrinSight 0.4.9C

## English

0.4.9C follows 0.4.9B on Windows, Android, Linux and macOS. It is mostly about the phone, and it adds several wallets, orders on the exchange and a calmer state mark.

### Phone

- A new layout: four sections at the bottom (Wallet, Payments, Contacts, More). The header keeps the wallet's name, the count of problems, the state mark and the lock; the mark opens where the wallet stands with the chain. Windows come up from the bottom edge as wide as the screen.
- Under the latest payments the main screen has a row of ways, one press each: the exchange, the board, the outputs, the connection. A module the build does not have takes no place in the row. The exchange button that stood beside Send and Receive moved there.
- The system Back key closes the newest window, returns from a section to the wallet, and leaves the app only on a second press.
- The 24 words are typed on keys the window draws itself: when the words are checked, when a wallet is restored and when one is deleted. No field of the system is focused, so the phone's keyboard, which suggests and may remember, does not come up. The word is offered from the wallet's own list by its first letters. For pasting, the phone's keyboard can be chosen on the restore page, with a warning.
- Screenshots are allowed unless the owner switches them off under Settings → Security. Never captured, whatever is chosen: the page of the password, making and restoring a wallet, "Password and words", the private key of another coin, the form that signs in to the exchange and its withdrawal form, which asks for a 2FA code. Such a page is covered until Android has said that the window is closed to capture; no length of time takes the cover away. A start is closed whatever an earlier run left behind.
- The phone's keyboard goes away after the password and no longer covers the next screen.

### Several wallets

- The password page lists the wallets on the device and offers a new one. Each has its own password, its own 24 words and its own chain data; the others stay on the device, locked. On the phone and on the computer.

### Exchange

- An exchange window with the order book, the tape of trades, buy and sell forms, own orders and funds. A limit order is shown before it is sent exactly as it will go, and an own order can be cancelled.
- A wallet that works without Tor reaches the exchange directly only with a permission of its own, asked separately.
- On the phone the exchange is on the main screen and under More, and is shown before the module is switched on; pressing it asks for the consent the module needs.

### Payments and the state mark

- A payment that is not finished is stopped from its own line in the lists: "Cancel the payment", which asks first, or, once it is signed, "Take this payment back", which opens the window with the amount and the fee.
- For the seconds the wallet takes a new block in, the mark says "NEW BLOCK", not "CATCHING UP": only soon after the wallet stood at the tip, a block or two behind a tip the nodes still agree on, with the network time still confirmed. A signature can be agreed to at that moment, and the wallet signs when the block is in: that payment and no other, and only while its window stays open. A lost agreement of the nodes, a lost time or a comparison the wallet asks for is said at once, as before.
- The mark no longer flickers between "CHECKING" and "CATCHING UP" while the chain process is busy.
- A long text in an input field stays in sight: the field scrolls with the cursor.

### Checked

- Automated tests, among them new ones: the phone bar and its sections; the Back key; a secret page is covered until the window is closed to screenshots; wallet words on the wallet's own keys; a new block is not catching up; a signature asked while a block comes in is made when the block is in and dropped when it is more than a block; a payment stopped from its own line; the ways on the phone's main screen; the exchange status has one key for whether the exchange can be used; an agreement ahead of a block is to one payment; the cover over a secret waits for the system's word; the question before a cancellation on a narrow phone.
- Several wallets with the real wallet process on the computer: the next folder, both listed, each password opens only its own wallet.
- Exchange orders against a stand-in exchange: a lost answer to an order is told as unknown and not repeated; a partial fill and own trades are read.
- The APK on an Android emulator (x86_64). The release build, installed over 0.4.9B with a wallet in it: the same password opens the same wallet; a secret page is closed, the system says so, and the page is shown; leaving it opens the window again. Test builds on the way to it: making a wallet with the words checked on the wallet's own keys; the four ways on the main screen, each to its window; screenshots, closed on the page of the password, while a wallet is made and in "Password and words", open elsewhere, with the switch on by default; restoring from 24 words, a second wallet and the way back to the first, deleting a wallet, the exchange under More and its window, the board, and the mark on a new block of the main network ("NEW BLOCK" for about three seconds between two "VERIFIED"); and, with the system's word made impossible to write, a secret page that stays covered and says so after four seconds.
- An external audit of revision `677d572` named two findings that held the release back and eight low ones. A second check of revision `3e5ef43` found both of the two closed, six of the low ones closed and two closed in part, both in the checking tools: the check of the setup's files does not know a build without the exchange, and three cases of breakage script 81 need the wallet crate's lock resolved anew. It added two low ones, left for the next release: an agreement given ahead of a block has no age limit of its own (it is for one payment and goes with its window, but a long pause before the next look at the chain does not end it), and the check of visible names now reports the two earlier installers kept as files. The two: an agreement given ahead of a block was kept as "sign what the window holds", so a window closed and opened on another payment could inherit it; and the cover over a secret page went away 400 ms after the window asked to be closed to screenshots, without the system's word. The low ones: the calm mark over a comparison the wallet asks for, the withdrawal form with its 2FA code, the question before a cancellation on a narrow screen, and five stale checks (two chain tests, breakage scripts, the list of the setup's files, a test locator, a test that read CRLF differently).

### Not checked

- The APK on a real phone.
- The cancel button on a payment's line and a signature agreed to while a block comes in, on a device with money: only automated tests pressed them.
- The private key of another coin and the forms of the exchange (sign-in, withdrawal), closed to screenshots: automated tests only.
- An order on the live exchange: only the owner signs in to OrkoSwap.
- Several wallets: deleting one of several, and wallets of different networks side by side.
- The wallet's own keys for words do not take letters from a keyboard attached to the phone.
- Left open from the audit's observations, none of them a finding: the Java and the Rust reader of the wallet choice file differ on files the wallet never writes; on Android the window does not wait a second time for the previous wallet process to be gone after asking it to stop; advisories exist for some dependencies and were not traced to the code that is reached; a rebuilt Windows package is not byte-identical.
- The wallet crate's own lock file asks for a version of `uuid` the offline crate set does not hold, so its tests do not run by themselves offline. The wallet is built and tested under the locks of the bridge and the host. Three cases of breakage script 81 were run with that lock resolved anew in a disposable copy.
- No independent human cryptographic audit.

## Русский

0.4.9C идёт за 0.4.9B на Windows, Android, Linux и macOS. Выпуск в основном про телефон; кроме того, в нём несколько кошельков, ордера на бирже и более спокойная метка состояния.

### Телефон

- Новая раскладка: внизу четыре раздела («Кошелёк», «Операции», «Переписка», «Ещё»). В шапке остаются имя кошелька, число проблем, метка состояния и замок; метка открывает, где кошелёк стоит относительно цепи. Окна выезжают снизу во всю ширину экрана.
- Под последними операциями на главном экране — ряд переходов в одно нажатие: биржа, доска, выходы, связь. Модуль, которого в сборке нет, места в ряду не занимает. Кнопка биржи, стоявшая рядом с «Отправить» и «Получить», переехала туда.
- Системная кнопка «Назад» закрывает верхнее окно, возвращает из раздела к кошельку и выходит из приложения только со второго нажатия.
- 24 слова набираются клавишами, которые рисует само окно: при проверке слов, при восстановлении и при удалении кошелька. Системное поле не получает фокус, поэтому клавиатура телефона, которая подсказывает и может запоминать, не поднимается. Слово подставляется из списка самого кошелька по первым буквам. Для вставки на странице восстановления можно выбрать клавиатуру телефона — с предупреждением.
- Скриншоты разрешены, пока владелец не выключит их в «Настройки → Безопасность». Всегда закрыты для снимков: страница пароля, создание и восстановление кошелька, «Пароль и слова», приватный ключ другой монеты, форма входа на биржу и её форма вывода, которая просит код 2FA. Такая страница прикрыта, пока Android не сообщил, что окно закрыто для снимков; никакое время ожидания заслонку не снимает. Запуск закрыт, что бы ни осталось от прошлого запуска.
- Клавиатура телефона уходит после ввода пароля и больше не закрывает следующий экран.

### Несколько кошельков

- Страница пароля показывает кошельки на устройстве и предлагает новый. У каждого свой пароль, свои 24 слова и свои данные цепи; остальные остаются на устройстве закрытыми. На телефоне и на компьютере.

### Биржа

- Окно биржи со стаканом, лентой сделок, формами покупки и продажи, своими ордерами и средствами. Лимитный ордер показывается до отправки таким, каким уйдёт; свой ордер можно снять.
- Кошелёк, работающий без Tor, ходит к бирже напрямую только с отдельным разрешением.
- На телефоне биржа стоит на главном экране и в «Ещё» и видна до включения модуля; нажатие спрашивает согласие, которое нужно модулю.

### Платежи и метка состояния

- Незавершённый платёж останавливается из своей строки в списках: «Отменить платёж» с вопросом или, если он уже подписан, «Отозвать этот платёж» — окно с суммой и комиссией.
- Пока кошелёк несколько секунд принимает новый блок, метка говорит «НОВЫЙ БЛОК», а не «ДОГОНЯЕТ»: только вскоре после вершины, при отставании на один-два блока от вершины, о которой ноды по-прежнему согласны, и с подтверждённым временем сети. Подпись в этот момент можно подтвердить, и кошелёк подпишет, когда блок встанет: именно этот платёж и только пока открыто его окно. Потеря согласия нод или времени показывается сразу, как раньше.
- Метка больше не мигает между «ПРОВЕРЯЕТСЯ» и «ДОГОНЯЕТ», пока процесс цепи занят.
- Длинный текст в поле ввода не уходит из вида: поле прокручивается за курсором.

### Проверено

- Автоматические тесты, в том числе новые: нижняя панель телефона и её разделы; кнопка «Назад»; секретная страница прикрыта, пока окно не закрыто для снимков; слова кошелька на его собственных клавишах; новый блок — не «догоняет»; подпись, запрошенная во время блока, делается, когда блок встал, и снимается, если это больше чем блок; платёж останавливается из своей строки; переходы на главном экране телефона; согласие, данное до блока, относится к одному платежу; заслонка секрета ждёт слова системы; вопрос перед отменой на узком телефоне; в состоянии биржи один ключ о том, можно ли ей пользоваться.
- Несколько кошельков с настоящим процессом кошелька на компьютере: следующая папка, оба в списке, каждый пароль открывает только свой кошелёк.
- Ордера с подставной биржей: потерянный ответ на ордер показывается как неизвестный и не повторяется; частичное исполнение и свои сделки читаются.
- APK на эмуляторе Android (x86_64). Выпускная сборка, поставленная поверх 0.4.9B с кошельком: тот же пароль открывает тот же кошелёк; секретная страница закрыта, система это подтверждает, и страница показана; при выходе с неё окно снова открывается. Тестовые сборки на пути к ней: создание кошелька с проверкой слов клавишами кошелька; четыре перехода на главном экране, каждый в своё окно; скриншоты — закрыты на странице пароля, при создании кошелька и в «Пароль и слова», открыты в остальном, переключатель по умолчанию включён; восстановление по 24 словам, второй кошелёк и возврат к первому, удаление кошелька, биржа в «Ещё» и её окно, доска, метка на новом блоке основной сети («NEW BLOCK» около трёх секунд между двумя «VERIFIED»); и секретная страница, которая остаётся под заслонкой и через четыре секунды говорит об этом, когда слово системы записать невозможно.
- Внешний аудит ревизии `677d572` назвал два замечания, из-за которых выпуск был остановлен, и восемь низких. Повторная проверка ревизии `3e5ef43` признала оба главных закрытыми, шесть низких закрытыми и два закрытыми частично, оба в проверочных инструментах: проверка состава установщика не знает сборку без биржи, а трём случаям сценария поломок 81 нужен заново разрешённый lock-файл крейта кошелька. Она добавила два низких, оставленных до следующего выпуска: у согласия, данного до прихода блока, нет собственного срока (оно относится к одному платежу и уходит вместе с окном, но долгая пауза до следующего взгляда на цепь его не снимает), а проверка видимых имён теперь сообщает о двух прежних установщиках, сохранённых файлами. Два главных: согласие, данное до прихода блока, хранилось как «подписать то, что в окне», и окно, закрытое и открытое на другом платеже, могло его унаследовать; заслонка над секретной страницей снималась через 400 мс после просьбы закрыть окно для снимков, без слова системы. Низкие: спокойная метка поверх сравнения, которого просит кошелёк, форма вывода с кодом 2FA, вопрос перед отменой на узком экране и пять устаревших проверок (два теста цепи, сценарии поломок, список файлов установщика, локатор теста, тест, иначе читавший CRLF).

### Не проверено

- APK на настоящем телефоне.
- Кнопка отмены в строке платежа и подпись, подтверждённая во время нового блока, на устройстве с деньгами: их нажимали только автоматические тесты.
- Приватный ключ другой монеты и формы биржи (вход, вывод), закрытые для скриншотов: только автоматические тесты.
- Ордер на живой бирже: вход в OrkoSwap делает только владелец.
- Несколько кошельков: удаление одного из нескольких и кошельки разных сетей рядом.
- Клавиши кошелька для слов не принимают буквы с подключённой к телефону клавиатуры.
- Осталось открытым из наблюдений аудита (ни одно не замечание): чтение файла выбора кошелька в Java и в Rust расходится на файлах, которых кошелёк не пишет; на Android окно не ждёт второй раз выхода прежнего процесса кошелька после просьбы остановиться; для части зависимостей есть записи RustSec, достижимость затронутого кода не прослежена; пересобранный пакет Windows не совпадает побайтно.
- Собственный lock-файл крейта кошелька требует версию `uuid`, которой нет в офлайн-наборе, поэтому его тесты сами по себе офлайн не запускаются. Кошелёк собирается и проверяется под lock-файлами моста и хоста. Три случая сценария поломок 81 прогнаны с заново разрешённым lock-файлом в одноразовой копии.
- Независимого криптографического аудита человеком не было.

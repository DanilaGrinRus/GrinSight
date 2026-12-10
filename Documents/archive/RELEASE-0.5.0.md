# GrinSight 0.5.0

## English

0.5.0 follows 0.4.9C on Windows, Android, Linux and macOS. Contacts get most of it: what a contact sent stands in the conversation with them, a contact card is passed without the website, the message key can be carried to another wallet, and the board says when a reply came.

### Contacts and messages

- A payment a contact sent stands in the conversation with them, next to what was sent to them: "You received … GRIN", with its state. The wallet process keeps who sent which payment in an encrypted file of its own, next to the board's and the exchange's. It is not part of the 24 words: a wallet restored from them shows these payments without their sender, and payments received before 0.5.0 are shown as before.
- "Compare the check code" opens the check itself: the six words, the comparison the wallet makes on its own, and the mark. The contact's details are one press away, under "Change the contact's details".
- A contact card is now the app's own text, `grinsight:contact?v=1&n=…&k=…&a=…`, with the same fields the website's link carried. "My contact card" copies it ("Copy the card"), saves it as `contact-<date>.txt` in the wallet's folder ("To a file"), and its QR code holds the same text and can be saved as a picture. On Android "Share" passes the text. "New contact" takes a card pasted, from a file of the wallet's folder ("From a file"), or, on a phone, from the camera through the `grinsight:` link. Links of the website made by 0.4.9 are still read, and 0.4.9 reads the new text. A QR picture is not read on a computer: no QR reader was added to the program.
- The message key (npub) can be carried to another wallet. Under "Password and words", "Show the message key" asks for the password, as the 24 words do, and shows the secret key (nsec) on a page never captured, with "Copy the key"; the clipboard is emptied in a minute. "Bring a key from another wallet" takes that key with this wallet's password and replaces this wallet's key; the old public key is kept among the previous ones. The key moves no money, but whoever has it reads and writes messages as the owner. The wallet process gives the key out and takes it in only for the profile's password; it no longer takes these two requests from the window directly. With another key of one's own every check code is another one: the "check code compared" mark comes off every contact when the key is replaced.

### Board

- A reply about a listing waits as unseen until its conversation is on screen. The count stands on the board's tile and on "Contacts" of a phone, after the board's name on its tab, and on the listing's row. A listing whose owner turned its notifications off counts none.
- On Android the wallet's service posts "New message about a listing" on a channel of its own, without the text and without the listing, where it already posted the notices of payments.

### Payments

- The "Payments" card on the main screen keeps its buttons whole and its amounts clear of the scrollbar, and a payment that has its own card no longer shows a second cancel button in the list.
- "To yourself: outputs collected" can be taken back too, with a warning to do it only if it is really needed: such a payment sends nothing to anyone.

### Text

- Text on Windows, Linux and macOS is sharper: the program's software renderer puts each letter on whole pixels and uses the font's hinting. These are two changes to Slint's renderer (version 1.19.0), kept in `Source/ui/patched/i-slint-renderer-software` with a description of each. Android draws text as before.

### Packages

- Android: one APK, arm64. The build no longer makes an x86_64 APK; the start check runs the arm64 APK on the emulator through its translation of arm64 code, as a separate step with up to three tries.
- macOS: 0.5.0 is the last release built for both processors. Its updater, on Apple silicon, looks for a package `GrinSight-<version>-macos-arm64.dmg` first and for the universal one after it. The releases after 0.5.0 are built for Apple silicon only; on a Mac with an Intel processor the updater then says that new versions are built only for Macs with Apple silicon.
- The offline crate set of the window has a new fingerprint, because the renderer crate is now the project's own copy: `da98b64d48e811f6fa793f4993c4a25b29bd952e17238dd60af9ce7e97cd78f1`.

### Checked

- Automated tests: the window (221 unit tests, 303 layout tests), the wallet core, the bridge, the wallet process (among them two wallets in one process: the message key leaves one only for its password and enters the other only for its own; a wrong password, a request made directly and a malformed key are refused), the updater (the macOS package follows the processor), the Android Java code. New layout tests: the short list keeps its buttons whole; comparing the check code opens on the check itself; a contact card goes to a file and comes back from one; the message key is shown and brought under the password; replies waiting on the board are counted where the board is reached.
- The scenario with the real wallet process, 118 steps, among them: a wrong password shows no message key; the key is shown for the password; closing drops it from the window; the wallet's own key is not taken again.
- The packages are built from one Source tree, `95f72a3802ae49b6f9f457eb5c4b4d1819c1789c`, after the full checks before a release passed (18 of 18): Windows and Linux on the build machine, Android with the offline crate set of the fingerprint above, macOS in GitHub Actions, where the same scenario of 118 steps passed on a Mac too. Each package has its build record.
- The release APK on an Android emulator through the arm64 translation: installation, the chosen processor, three starts of the app and its service, a replaced child process, the window closed to screenshots. The start check ran apart from the build: within the build the emulator exited before booting three times in a row, right after the Linux build had used WSL on the same machine; a few minutes later the same check of the committed tree passed on the first try.

### Not checked

- The APK on a real phone; the board's notice on a real phone.
- An incoming payment from a contact in the conversation, between two live wallets through a relay.
- Taking back "To yourself: outputs collected" with real money.
- Carrying the message key between two live wallets and talking to a contact under it afterwards.
- A QR code of the new card read by a phone's camera.
- The macOS updater on a Mac of either processor: only its tests ran.
- No independent human cryptographic audit.

## Русский

0.5.0 идёт за 0.4.9C на Windows, Android, Linux и macOS. Больше всего изменений у контактов: присланное контактом видно в переписке с ним, визитка передаётся без сайта, ключ сообщений можно перенести в другой кошелёк, а доска сообщает о новом ответе.

### Контакты и сообщения

- Платёж, присланный контактом, стоит в переписке с ним рядом с отправленными ему: «Вы получили … GRIN» и его состояние. Кто какой платёж прислал, процесс кошелька хранит в собственном зашифрованном файле рядом с файлами доски и биржи. В 24 слова это не входит: кошелёк, восстановленный по словам, покажет такие платежи без отправителя, а полученные до 0.5.0 показываются как раньше.
- «Сверить код» открывает саму сверку: шесть слов, сравнение, которое кошелёк делает сам, и отметку. Данные контакта — в одно нажатие, «Изменить данные контакта».
- Визитка теперь — собственный текст программы `grinsight:contact?v=1&n=…&k=…&a=…` с теми же полями, что несла ссылка сайта. «Моя визитка» копирует его («Скопировать визитку»), сохраняет файлом `contact-<дата>.txt` в папку кошелька («В файл»), а её QR-код содержит тот же текст и сохраняется картинкой. На Android «Поделиться» передаёт текст. «Новый контакт» принимает визитку вставкой, из файла папки кошелька («Из файла») или, на телефоне, с камеры через ссылку `grinsight:`. Ссылки сайта, сделанные 0.4.9, по-прежнему читаются, и 0.4.9 читает новый текст. Картинку QR на компьютере программа не читает: распознаватель QR в неё не добавлялся.
- Ключ сообщений (npub) можно перенести в другой кошелёк. В «Пароль и слова» кнопка «Показать ключ сообщений» спрашивает пароль, как для 24 слов, и показывает секретный ключ (nsec) на странице, закрытой для снимков, с кнопкой «Скопировать ключ»; буфер обмена очищается через минуту. «Принести ключ из другого кошелька» принимает этот ключ с паролем этого кошелька и заменяет его ключ; прежний открытый ключ остаётся среди прежних. Денег ключ не двигает, но у кого он есть, тот читает и пишет сообщения от имени владельца. Процесс кошелька отдаёт и принимает ключ только по паролю профиля; напрямую из окна эти два запроса больше не принимаются. Со своим новым ключом другим становится каждый код проверки: при замене ключа отметка «код сверен» снимается со всех контактов.

### Доска

- Ответ по объявлению ждёт как непросмотренный, пока его переписка не окажется на экране. Число стоит на плитке доски и на «Переписке» телефона, после названия доски на её вкладке и на строке объявления. Объявление, у которого владелец выключил уведомления, не считается.
- На Android служба кошелька показывает «Новое сообщение по объявлению» в своём канале, без текста и без объявления, там же, где уже показывала уведомления о платежах.

### Платежи

- Карточка «Операции» на главном экране не обрезает кнопки и не прячет суммы под полосой прокрутки, а у платежа со своей карточкой в списке больше нет второй кнопки отмены.
- «Себе: сбор выходов» тоже можно отозвать — с предупреждением делать это, только если очень надо: такой платёж никому ничего не отправляет.

### Текст

- На Windows, Linux и macOS текст чётче: программный отрисовщик программы ставит каждую букву на целые пиксели и использует хинтинг шрифта. Это два изменения в отрисовщике Slint (версия 1.19.0), они лежат в `Source/ui/patched/i-slint-renderer-software` с описанием каждого. На Android текст рисуется как раньше.

### Пакеты

- Android: один APK, arm64. Сборка больше не делает APK x86_64; проверка запуска гоняет arm64 APK на эмуляторе через его трансляцию кода arm64, отдельным шагом, до трёх попыток.
- macOS: 0.5.0 — последний выпуск для обоих процессоров. Его обновлялка на Apple silicon ищет сначала пакет `GrinSight-<версия>-macos-arm64.dmg`, затем universal. Выпуски после 0.5.0 собираются только для Apple silicon; на Mac с процессором Intel обновлялка тогда скажет, что новые версии собираются только для Mac с процессором Apple.
- У офлайн-набора крейтов окна новый отпечаток, потому что крейт отрисовщика теперь своя копия проекта: `da98b64d48e811f6fa793f4993c4a25b29bd952e17238dd60af9ce7e97cd78f1`.

### Проверено

- Автоматические тесты: окно (221 модульный тест, 303 теста раскладки), ядро кошелька, мост, процесс кошелька (среди них два кошелька в одном процессе: ключ сообщений уходит из одного только по его паролю и входит в другой только по своему; неверный пароль, прямой запрос и испорченный ключ отклоняются), обновлялка (пакет macOS по процессору), Java-код Android. Новые тесты раскладки: короткий список не обрезает кнопки; сверка кода открывается на самой сверке; визитка уходит в файл и возвращается из него; ключ сообщений показывается и приносится по паролю; непросмотренные ответы доски считаются там, откуда в доску попадают.
- Сценарий с настоящим процессом кошелька, 118 шагов, среди них: неверный пароль ключ не показывает; по паролю ключ показан; закрытие убирает его из окна; свой же ключ второй раз не принимается.
- Пакеты собраны из одного дерева исходников `95f72a3802ae49b6f9f457eb5c4b4d1819c1789c` после того, как прошли все проверки перед выпуском (18 из 18): Windows и Linux на сборочной машине, Android с офлайн-набором крейтов указанного выше отпечатка, macOS в GitHub Actions, где тот же сценарий из 118 шагов прошёл и на Mac. У каждого пакета есть квитанция сборки.
- Выпускной APK на эмуляторе Android через трансляцию arm64: установка, выбранный процессор, три запуска приложения и службы, замена дочернего процесса, окно закрыто для снимков. Проверка запуска шла отдельно от сборки: внутри сборки эмулятор три раза подряд закрывался до загрузки сразу после того, как сборка Linux пользовалась WSL на той же машине; через несколько минут та же проверка закоммиченного дерева прошла с первой попытки.

### Не проверено

- APK на настоящем телефоне; уведомление доски на настоящем телефоне.
- Входящий платёж контакта в переписке между двумя живыми кошельками через реле.
- Отзыв «Себе: сбор выходов» с настоящими деньгами.
- Перенос ключа сообщений между двумя живыми кошельками и переписка с контактом под ним после переноса.
- QR-код новой визитки, считанный камерой телефона.
- Обновлялка macOS на Mac любого процессора: только её тесты.
- Независимого криптографического аудита человеком не было.

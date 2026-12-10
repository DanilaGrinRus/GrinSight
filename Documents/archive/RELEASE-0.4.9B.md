# GrinSight 0.4.9B

## English

0.4.9B follows 0.4.9A on Windows, Android and Linux, and macOS has a package again (its last one was 0.4.8A). It finishes what 0.4.9A left open in the chain process and at sign-in.

### Chain

- The state is collected anew about once a week. The wallet follows the chain from the state it collected at an archive block, keeps every block applied since, and applies them all again at each start; left alone, the file of blocks and the start grew for as long as the data lived. Now, once the network's archive block is a week (14 archive intervals, 10 080 blocks) above the state, the wallet collects the state there as well: in a folder of its own, from the same nodes and with the same checks as the first time, while it goes on working from the old one. The blocks above the new archive block are then taken over from the old file and applied to the new state, each under its verified header with its roots checked. Only when both states stand at one block does the new one take over, and only then are the old files removed.
- A wallet that still reads blocks below the new archive block, or looks there for a sent transaction, keeps the old state in place until it has read past them.
- This costs one download of the state (about 60 MB on the main network today) roughly once a week while the wallet is open, and for some seconds both states are in memory.

### Sign-in

- The main window no longer waits for the chain process. At a start that process applies its kept blocks and answers nothing meanwhile; the window used to ask it a question on the way to the balance and stood on "Opening…" for all of that time. The balance is the wallet's own record: it is read first and shown at once, the scale above it shows that the chain is still being checked, and sending waits for the check as before.
- A question about the checkpoint status now waits for the chain process five seconds at most, like every other question, instead of holding the wallet process for as long as the chain process is busy.

### Interface

- "Cancel the payment" on a waiting payment to a contact asks "Cancel this payment?" first. The question stays with its payment while the list is refreshed.
- The board's feed is re-read only while the main page is on screen.

### Build

- The Android build script no longer depends on the PowerShell version. Under PowerShell 7.5 and later it left an empty `DOCS_RS` variable behind, and the Skia bindings were then built with symbol names the library does not have; such an APK does not start. The published 0.4.9A APK was built with Windows PowerShell 5.1 and is not affected.

### Checked

- Automated tests, among them new ones: a newer state takes over the blocks that follow it and ends at the same roots; the program against a node of the Grin node's own code collects the state anew, holds it back under a wallet that reads below it, puts it in place, removes the old files and starts from it again; a status question does not wait for a busy chain process; the first read of an opening does not ask the chain process; cancelling asks first.
- The chain process on the main network without a wallet, with the threshold lowered to 720 blocks for the trial: at block 4 131 748 it collected the state anew at 4 128 480 beside the one at 4 127 760 (308 segments), took 3 268 blocks over, put the new state in place and removed the old files, 94 seconds from the start of the program; a restart found the new state and reached the tip in 15 seconds. `Source\run-live-blocks-test.ps1 -Network main -RollAfter 720` repeats the trial.

### Not checked

- A week passing in a running wallet: the trial lowered the threshold instead of waiting.
- The macOS package on anyone's own Mac: it was built and put through the package checks (106 of 106) on GitHub's machine only.
- The APK on a real phone; the new start and the weekly collection on a live wallet with funds.
- No independent human cryptographic audit.

## Русский

0.4.9B идёт за 0.4.9A на Windows, Android и Linux, и у macOS снова есть пакет (прошлый был 0.4.8A). Выпуск доделывает то, что 0.4.9A оставил в процессе цепи и при входе.

### Цепь

- Состояние собирается заново примерно раз в неделю. Кошелёк ведёт цепь от состояния, собранного на архивном блоке, хранит все применённые с тех пор блоки и при каждом запуске применяет их снова; сами по себе файл блоков и время запуска росли всё время, пока жили данные. Теперь, когда архивный блок сети уходит на неделю (14 архивных интервалов, 10 080 блоков) выше состояния, кошелёк собирает состояние и там: в отдельной папке, у тех же узлов и с теми же проверками, что в первый раз, продолжая работать от прежнего. Блоки выше нового архивного блока затем берутся из прежнего файла и применяются к новому состоянию, каждый под своим проверенным заголовком и со сверкой корней. Новое состояние занимает место прежнего, только когда оба стоят на одном блоке, и только после этого прежние файлы удаляются.
- Пока кошелёк читает блоки ниже нового архивного блока или ищет там отправленную транзакцию, прежнее состояние остаётся на месте.
- Цена: одна загрузка состояния (сейчас около 60 МБ в основной сети) примерно раз в неделю, пока кошелёк открыт; несколько секунд в памяти находятся оба состояния.

### Вход

- Главное окно больше не ждёт процесс цепи. При запуске этот процесс применяет сохранённые блоки и ни на что не отвечает; окно по пути к балансу задавало ему вопрос и всё это время стояло на «Открываю…». Баланс — собственная запись кошелька: он читается первым и показывается сразу, шкала над ним показывает, что цепь ещё проверяется, а отправка, как и раньше, ждёт проверки.
- Вопрос о состоянии контрольной точки теперь ждёт процесс цепи не дольше пяти секунд, как любой другой, и не держит процесс кошелька всё время, пока процесс цепи занят.

### Интерфейс

- «Отменить платёж» у ожидающего платежа контакту сначала спрашивает «Отменить этот платёж?». Вопрос остаётся при своём платеже, пока список обновляется.
- Лента доски перечитывается, только пока на экране главная страница.

### Сборка

- Скрипт сборки Android больше не зависит от версии PowerShell. Под PowerShell 7.5 и новее он оставлял пустую переменную `DOCS_RS`, и привязки Skia собирались с именами символов, которых в библиотеке нет; такой APK не запускается. Опубликованный APK 0.4.9A собран в Windows PowerShell 5.1, его это не касается.

### Проверено

- Автоматические тесты, в том числе новые: более новое состояние принимает блоки, идущие за ним, и приходит к тем же корням; программа против узла на коде ноды Grin собирает состояние заново, придерживает его, пока кошелёк читает ниже, ставит на место, удаляет прежние файлы и запускается с него; вопрос о состоянии не ждёт занятый процесс цепи; первое чтение при входе не спрашивает процесс цепи; отмена сначала спрашивает.
- Процесс цепи в основной сети без кошелька, с порогом, сниженным для пробы до 720 блоков: на блоке 4 131 748 он собрал состояние заново на 4 128 480 рядом с состоянием на 4 127 760 (308 сегментов), перенёс 3 268 блоков, поставил новое состояние на место и удалил прежние файлы, 94 секунды от запуска программы; после перезапуска нашёл новое состояние и дошёл до вершины за 15 секунд. Пробу повторяет `Source\run-live-blocks-test.ps1 -Network main -RollAfter 720`.

### Не проверено

- Неделя работы настоящего кошелька: в пробе порог снижали, а не ждали.
- Пакет macOS на чьём-либо своём Mac: он собран и прошёл проверки пакета (106 из 106) только на машине GitHub.
- APK на настоящем телефоне; новый вход и еженедельный сбор на живом кошельке с деньгами.
- Независимого криптографического аудита человеком не было.

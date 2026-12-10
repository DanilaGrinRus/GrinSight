# GrinSight 0.5.3

0.5.3 follows 0.5.2C. The keys, the chain, the journal and Grin's consensus are those of 0.5.2C; this release is about the first start, wallets with names, a clearer view of the first check, the board, the Windows installer and a cleaner code base.

## What is new since 0.5.2C

- **A first start before any wallet.** On a device with no wallet the program asks the language, then "Do you already know Grin?". Who says no reads three short cards: Grin has no addresses (and what `grin1…` is), what makes Grin private and what Tor does and does not give, the three ways to pay. One window of choices follows: everything through Tor, everything directly, or by service (payments and messages, blocks); bridges first where Tor is blocked; a Nostr key in one click and whether to publish the contact; whether blocks load while Tor is checked; Mainnet or Testnet under More. Then "Create a wallet" or "I have the words".
  - The answers are kept until the first unlock of the new wallet, also across a restart, and answer the questions of that unlock themselves.
  - After that unlock a window shows the three ways to pay as they stand on this wallet: the Nostr key and the contacts, its `grin1` key and whether Tor takes payments, text by hand; each opens its own window. It is shown once. The first window of 0.5.2C then begins at the board.
- **Wallets with names.** A wallet can be given a name; its folder keeps its number, and the window says "Savings (2)". The name in the header opens a menu, on a computer in both interfaces and on a phone: rename the wallet, open another, add one.
- **Deleting a wallet** asks for its password once the owner has ticked that the words are written down; the words no longer have to be typed.
- **Switching wallets from the Feed** no longer shows the page of the password: the new wallet's password is asked over the Feed and the settings stay.
- **The first check, step by step.** Until the first VERIFIED the details list the steps (a Grin node, headers, the network state, blocks to the tip, the tip confirmed by public nodes, the wallet at the tip), each with the time it was reached; the step in progress has its own running time and what it has got so far ("288 of 308 pieces"), and the whole run its total. The time of this opening stands beside the mark on the main screen until VERIFIED and stays there as the time it took. A line of the chain process with "; " inside brackets is no longer cut in two, and long numbers do not break across lines.
- **Feed.** Payment lines no longer blink grey with every new block.
- **Board.** Switched off, it is one tidy card with its three points and the button. While Tor is still starting it says it waits for Tor instead of "no relay answered". "Ask the relays again" reads the listings now instead of at the next read.
- **Windows installer: a clean installation.** Where GrinSight data is found, a page offers to keep everything (the default), to move it all to an archive folder beside it (wallets can be brought back by renaming the folder), or to delete it all for good after a second warning about the 24 words. Folders in use are never moved: nothing changes unless every folder can be renamed. A silent setup and an update never show the page.
- **Inside.** The browser (PWA) version of the wallet was removed from the code. Large files were split into modules (the window, the wallet core, the chain process, the bridge). A debug log by part can be switched on with `GRINSIGHT_LOG` (`chain=debug,tor=info`, `all=info`); it never writes secrets. `vendor/grin` keeps upstream's `p2p/src/conn.rs` again. The documents of `Source/docs` are sorted by kind.

## Tested, and not

Tested: automated tests of the core, the wallet, the bridge, the host (179), the chain process (261), delivery, the board and the exchange; 281 window tests and 383 layout tests, among them the first start, the three ways, the name menu and the answers kept across a restart; the installer's contract test, with the rules of the clean installation; at build time the packages pass the wallet scenario (125 checks).

Not tested: the clean-installation page by hand on a machine with old data; the first start on a real empty Android phone; Tor bridges on a real ARM64 phone; GlauxMail between two real networks; no independent human cryptographic audit.

---

# GrinSight 0.5.3 (русский)

0.5.3 идёт за 0.5.2C. Ключи, цепь, журнал и консенсус Grin те же, что в 0.5.2C; этот выпуск — про первый запуск, кошельки с именами, понятный ход первой проверки, доску, установщик Windows и порядок в коде.

## Что нового с 0.5.2C

- **Первый запуск до кошелька.** На устройстве без кошелька программа спрашивает язык, потом «Ты уже знаком с Grin?». Кто ответит «нет», читает три короткие карточки: в Grin нет адресов (и что такое `grin1…`), что делает Grin приватным и что даёт и не даёт Tor, три способа заплатить. Дальше одно окно выбора: всё через Tor, всё напрямую или по службам (платежи и сообщения, блоки); начинать с мостов, где Tor заблокирован; ключ Nostr в один клик и публиковать ли контакт; грузить ли блоки, пока проверяется Tor; Mainnet или Testnet в «Ещё». Затем «Создать кошелёк» или «У меня есть слова».
  - Ответы хранятся до первого входа в новый кошелёк, в том числе после перезапуска, и сами отвечают на вопросы этого входа.
  - После этого входа окно показывает три способа заплатить так, как они стоят на этом кошельке: ключ Nostr и контакты, его ключ `grin1` и принимает ли Tor платежи, текст вручную; каждый открывает своё окно. Показывается один раз. Первое окно из 0.5.2C после этого начинается с доски.
- **Кошельки с именами.** Кошельку можно дать имя; папка сохраняет номер, а окно пишет «Сбережения (2)». Имя в шапке открывает меню — на компьютере в обоих интерфейсах и на телефоне: переименовать кошелёк, открыть другой, добавить.
- **Удаление кошелька** спрашивает пароль, когда владелец отметил, что слова записаны; вводить слова больше не нужно.
- **Смена кошелька из «Ленты»** больше не выбрасывает на страницу пароля: пароль нового кошелька спрашивается поверх «Ленты», настройки сохраняются.
- **Первая проверка по шагам.** До первого «ПРОВЕРЕНО» в «Подробнее» виден список шагов (нода Grin, заголовки, состояние сети, блоки до вершины, вершина подтверждена публичными нодами, кошелёк на вершине), у каждого — время, когда он пройден; у текущего — свой счётчик и что уже получено («288 из 308 частей»), у всего запуска — общий. Время с входа стоит рядом с меткой на главном экране до «ПРОВЕРЕНО» и остаётся как итог. Строка процесса цепи с «; » внутри скобок больше не режется надвое, длинные числа не переносятся посередине.
- **Лента.** Строки платежей больше не мигают серым на каждом новом блоке.
- **Доска.** Выключенная — одна аккуратная карточка с тремя пунктами и кнопкой. Пока Tor запускается, доска пишет «ждём Tor», а не «ни одно реле не ответило». «Запросить у релеев заново» читает объявления сразу, не дожидаясь очередного чтения.
- **Установщик Windows: чистая установка.** Если найдены данные GrinSight, страница предлагает оставить всё (по умолчанию), убрать всё в папку-архив рядом (кошелёк вернуть — переименовать папку обратно) или удалить всё навсегда после второго предупреждения про 24 слова. Занятые папки не трогаются: если хоть одну нельзя переименовать, не меняется ничего. Тихая установка и обновление эту страницу не показывают.
- **Внутри.** Браузерная (PWA) версия кошелька убрана из кода. Большие файлы разнесены по модулям (окно, ядро кошелька, процесс цепи, мост). Журнал отладки по частям включается переменной `GRINSIGHT_LOG` (`chain=debug,tor=info`, `all=info`) и никогда не пишет секретов. В `vendor/grin` снова исходный `p2p/src/conn.rs`. Документы `Source/docs` разложены по видам.

## Проверено и нет

Проверено: автоматические тесты ядра, кошелька, моста, хоста (179), процесса цепи (261), доставки, доски и биржи; 281 тест окна и 383 теста раскладки, среди них первый запуск, три способа, меню имени и ответы, пережившие перезапуск; проверка договорённостей установщика с правилами чистой установки; при сборке пакеты проходят сценарий кошелька (125 проверок).

Не проверено: страница чистой установки вручную на машине со старыми данными; первый запуск на настоящем пустом телефоне Android; мосты Tor на настоящем телефоне ARM64; GlauxMail между двумя настоящими сетями; независимого криптографического аудита человеком не было.

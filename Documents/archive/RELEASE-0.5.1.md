# GrinSight 0.5.1

## English

0.5.1 follows 0.5.0 on Windows, Android, Linux and macOS. A wallet now receives by itself unless its owner says otherwise, GlauxMail works as a direct way without Tor that finds its own address, and the main window puts the chat and the exchange in one block with the modules in a window of their own.

### Payments

- Unattended receive is on by default. A profile whose owner never chose switches it on as soon as the chain can authenticate range proofs, the same condition as the switch. Before, a new wallet waited for "Accept" in its window for every incoming payment, by Tor or by Nostr; on a phone with the window closed nobody saw it, and a Tor sender does not wait long. Switching it off is a choice the wallet keeps; a profile whose earlier choice cannot be told from its saved state is treated as having chosen.
- The send form keeps at most nine places after the point as the amount is typed or pasted, and has "Send all", a percentage of what can be spent and the buttons 10 % and 25 %. They fill the amount; nothing is sent by them.

### GlauxMail

GlauxMail is the direct connection between two wallets, without Tor and without relays: the contact sees the owner's IP address. It is now on every system, not only on Windows.

- "Enable listener" no longer needs an IP and a port. The wallet picks a port once and looks for an address a contact can reach: a public IPv4 address of the computer, a port it opens on the home router (UPnP, then NAT-PMP; renewed while it listens and closed when it stops), a public IPv6 address, and the local network. The sheet says which one was found, and warns when the provider shares one outside address among many customers. Setting the address by hand is still there.
- An invitation may carry up to three more addresses besides the first, under the same signature (a `glaux4:` card). With one address and no signal key the card stays `glaux3:` and 0.5.0 still reads it; 0.5.0 does not read a `glaux4:` card.
- Contacts in the same local network find each other: the wallet calls out every half minute to a local multicast group with a tag only those who know its contact key recognise, changed every five minutes, and an address signed by that key.
- NAT punching: when no address of a contact answers, the two wallets agree over Nostr and connect directly over UDP. Each learns its outside UDP address from a STUN server (Cloudflare and Google unless the owner names up to three of their own). The signals travel on a Nostr identity of their own, made from the GlauxMail keys, so a contact does not learn the main npub; a signal counts only from the key the contact's own signed invitation names. Payments and messages go over the punched path with the same checks as over TCP.

### Main window

- The block under the payments holds the chat and, on a tab of its own, the exchange. The lower block is gone; a tile with the GRIN price on the exchange opens a window with the board, the exchange and the swaps.
- A contact with new messages is lit with their count in the lists and among the recent ones, which come first. "Recent contacts" shows as many as the card has room for, not two.
- A reply about a listing shows a notice in the window. On Android the wallet's service read its events only while a payment was awaited, so the board's notice never came; it reads them always now.
- "To a file" of the contact card and of a QR picture opens the system's "Save as" window (on Android the place picker) instead of writing into the wallet's folder.
- On a phone, a "Receiving details" tile on the wallet screen opens the address, the message key and the delivery choice, which were only under "More".

### Chain

- A segment of the state that passed the node's check but could not be applied here is asked again from another peer, or from the same one after a timeout, instead of stopping the archive; the segments already taken stay. Three unreadable copies of one piece, from whatever sources, still stop the collection as a fault, so a fault of this program does not turn into traffic without end. (Measured by Codex with two TCP peers: one forced unreadable rangeproof segment taken from the second peer, the tip reached and the next block taken, no archive restart.)
- When the computer sleeps or the phone freezes the process, requests to the network are no longer all late at once on waking: a gap of more than twice the answer timeout gives them a fresh wait, so peers are not dropped with a growing pause for a silence that was the program's own.
- Fixes of an audit made with Codex: a new header chain after a reorganisation is prepared in a file of its own and replaces the old one only when it is complete; a short heavy branch keeps the exact hashes it needs to roll a wallet back to the common block, also after a restart; an unreadable archive is remembered by its hash, so a restart does not ask it again; when the relay settings change, GlauxMail's signal channel and punching close with the old Nostr transport and open only with the new consent; a failed write of the unattended receive default is retried and shown under "Troubles".
- The research code of the Nostr transport that needed the crates of the original repository is gone, and the height of a starting point is computed in one place.

### Checked

- Automated tests: the window (224 unit tests, 308 layout tests), the wallet core, the bridge (among them: unattended receive comes on by itself only where the owner never chose, and an "off" survives a restart), the wallet process (113 unit tests and 44 integration tests; among them a message and a payment over a punched UDP path when no TCP address answers, a stranger refused a punched path, invitations with more addresses whose signature covers them all, the router port opened on a stand-in router and closed again, the local-network call recognised only by a contact), the chain library (113 tests; among them a piece unreadable three times stops, and a pause of the program does not make peers silent).
- The full checks before the release passed, 19 of 19 (among them the header chain, the state collected anew against a node of the Grin node's own code, the release build of the wallet process and its clippy), and the window check: unit and layout tests and 101 snapshots in each of two languages. The packages are built from one Source tree, `0ffbbd566b084881a866b84007979421bf9cd388` (commit `50063c3`): Windows and Linux on the build machine, Android with the offline crate set of fingerprint `da98b64d48e811f6fa793f4993c4a25b29bd952e17238dd60af9ce7e97cd78f1`, macOS in GitHub Actions. Each package has its build record.

### Not checked

- GlauxMail between two real networks: the router port on a real router, NAT punching through real NATs, IPv6 reachability.
- On Android the wallet does not yet hold the Wi-Fi multicast lock, so it may not hear contacts calling in the local network; it calls out itself.
- Unattended receive switching on by itself on a real phone, and a payment received with the window closed.
- The "Save as" window on macOS: compiled and tested in GitHub Actions only.
- No independent human cryptographic audit.

## Русский

0.5.1 идёт за 0.5.0 на Windows, Android, Linux и macOS. Кошелёк теперь принимает платежи сам, если владелец не решил иначе; GlauxMail стал прямым путём без Tor, который сам находит адрес; на главном экране переписка и биржа стоят в одном блоке, а модули открываются в отдельном окне.

### Платежи

- Автоприём включён по умолчанию. Профиль, владелец которого не выбирал, включает его сам, как только цепь может подтвердить range proof, — по тому же условию, что и переключатель. Раньше новый кошелёк ждал «Принять» в окне для каждого входящего платежа по Tor и по Nostr; на телефоне со свёрнутым окном этого никто не видел, а отправитель по Tor ждёт недолго. Выключение — выбор, который кошелёк помнит; профиль, по сохранённому состоянию которого прежний выбор не определить, считается выбравшим.
- Форма отправки оставляет не больше девяти знаков после запятой при вводе и вставке, и в ней есть «Отправить всё», процент от доступного и кнопки 10 % и 25 %. Они только заполняют сумму, сами ничего не отправляют.

### GlauxMail

GlauxMail — прямое соединение двух кошельков без Tor и без ретрансляторов: контакт видит IP-адрес владельца. Теперь он есть на всех системах, а не только на Windows.

- «Включить приём» больше не требует IP и порта. Кошелёк один раз выбирает порт и ищет адрес, по которому до него дозвонится контакт: публичный IPv4 компьютера, порт на домашнем роутере (UPnP, затем NAT-PMP; продлевается, пока идёт приём, и закрывается при остановке), публичный IPv6 и локальную сеть. В окне написано, что найдено, и есть предупреждение, если провайдер выдаёт один внешний адрес многим клиентам. Указать адрес вручную по-прежнему можно.
- В приглашении, кроме первого адреса, может быть ещё до трёх под той же подписью (визитка `glaux4:`). С одним адресом и без ключа сигналов визитка остаётся `glaux3:`, и 0.5.0 её читает; визитку `glaux4:` 0.5.0 не читает.
- Контакты в одной локальной сети находят друг друга: раз в полминуты кошелёк сообщает в локальную группу рассылки метку, которую узнает только знающий его ключ контакта (она меняется каждые пять минут), и адрес, подписанный этим ключом.
- Пробивка NAT: если ни один адрес контакта не отвечает, кошельки договариваются через Nostr и соединяются напрямую по UDP. Свой внешний UDP-адрес каждый узнаёт у STUN-сервера (Cloudflare и Google, если владелец не указал до трёх своих). Сигналы идут под отдельным Nostr-ключом, выведенным из ключей GlauxMail, поэтому контакт не узнаёт основной npub; сигнал принимается только от ключа, названного в подписанном приглашении самого контакта. Платежи и сообщения идут по пробитому пути с теми же проверками, что и по TCP.

### Главный экран

- В блоке под платежами — переписка и на отдельной вкладке биржа. Нижнего блока больше нет; плитка с ценой GRIN на бирже открывает окно с доской, биржей и свопами.
- Контакт с новыми сообщениями подсвечен с их числом в списках и среди недавних, где такие идут первыми. «Недавние» показывают столько контактов, сколько помещается в карточку, а не два.
- Ответ по объявлению показывает уведомление в окне. На Android служба кошелька читала его события только в ожидании платежа, поэтому уведомление доски не приходило; теперь читает всегда.
- «В файл» у визитки и у картинки QR открывает системное окно «Сохранить как» (на Android — выбор места), а не пишет в папку кошелька.
- На телефоне плитка «Реквизиты» на главном экране открывает адрес, ключ сообщений и способ доставки, которые раньше были только в «Ещё».

### Цепь

- Кусок состояния, прошедший проверку узла, но не применившийся здесь, запрашивается у другого пира или у того же после тайм-аута, а не останавливает сборку архива; уже принятые куски сохраняются. Три нечитаемые копии одного куска, от каких угодно источников, по-прежнему останавливают сборку с ошибкой, чтобы ошибка программы не превращалась в бесконечный трафик. (Замер Codex на двух TCP-пирах: один принудительно нечитаемый сегмент rangeproof получен у второго пира, вершина достигнута, следующий блок принят, перезапусков архива нет.)
- Если компьютер уснул или телефон заморозил процесс, после пробуждения запросы в сеть не просрочиваются все разом: разрыв больше двух сроков ожидания ответа даёт им свежий срок, и пиров не отключают с растущей паузой за молчание, которое было у самой программы.
- Исправления аудита, сделанного с Codex: новая цепь заголовков после реорганизации готовится в отдельном файле и заменяет прежнюю только целиком; короткая тяжёлая ветка хранит точные хеши, нужные для отката кошелька к общему блоку, и после перезапуска; нечитаемый архив запоминается по хешу, чтобы после перезапуска его не запрашивали снова; при смене настроек релеев канал сигналов и пробивка GlauxMail закрываются вместе со старым транспортом Nostr и открываются только по новому согласию; сбой записи автоприёма по умолчанию повторяется и виден в «Неполадках».
- Убран исследовательский код транспорта Nostr, которому нужны были крейты исходного репозитория, а высота стартовой точки считается в одном месте.

### Проверено

- Автотесты: окно (224 модульных теста, 308 тестов вёрстки), ядро кошелька, мост (среди них: автоприём включается сам только там, где владелец не выбирал, и «выключено» переживает перезапуск), процесс кошелька (113 модульных и 44 интеграционных теста; среди них сообщение и платёж по пробитому UDP-пути, когда ни один TCP-адрес не отвечает, отказ чужому в пробитом пути, приглашения с несколькими адресами под одной подписью, порт на подставном роутере открыт и снова закрыт, сигнал в локальной сети узнаёт только контакт), библиотека цепи (113 тестов; среди них остановка на третьей нечитаемой копии и пауза программы, которая не делает пиров молчащими).
- Полные проверки перед выпуском прошли, 19 из 19 (среди них цепь заголовков, сборка состояния заново против узла с кодом самого Grin, выпускная сборка процесса кошелька и clippy), и проверка окна: модульные тесты, тесты вёрстки и по 101 снимку на двух языках. Пакеты собраны из одного дерева Source `0ffbbd566b084881a866b84007979421bf9cd388` (коммит `50063c3`): Windows и Linux на сборочной машине, Android с офлайн-набором крейтов с отпечатком `da98b64d48e811f6fa793f4993c4a25b29bd952e17238dd60af9ce7e97cd78f1`, macOS в GitHub Actions. У каждого пакета есть запись о сборке.

### Не проверено

- GlauxMail между двумя настоящими сетями: порт на настоящем роутере, пробивка через настоящие NAT, доступность по IPv6.
- На Android кошелёк пока не держит блокировку групповой рассылки Wi-Fi, поэтому может не слышать контакты в локальной сети; сам он о себе сообщает.
- Самостоятельное включение автоприёма на настоящем телефоне и платёж, полученный со свёрнутым окном.
- Окно «Сохранить как» на macOS: только сборка и тесты в GitHub Actions.
- Независимого криптографического аудита человеком не было.

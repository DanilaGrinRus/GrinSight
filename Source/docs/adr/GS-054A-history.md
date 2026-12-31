# GrinSight 0.5.4A · проверка цепи и восстановление / Chain checks and recovery

> С 0.6.8 файлы `range-policy-v1.*`, `native-policy-v1.txt`, `native-individual-v1.txt`, `native-required-v1` и `compact-v1.*` не читаются и удаляются при запуске (`node/strict.rs`). Кто включал более строгую проверку, неделю видит об этом сообщение. Переменных `GRINSIGHT_M6_CONTROL` и `GRINSIGHT_GENESIS_PREFETCH_PEERS` больше нет.
>
> С 0.6.7 файлы `range-pending-v1.*` и комплект `bundled-4149868` не читаются: выходы берутся из точки, см. [ADR-076](ADR-076-base-point.ru.md). Настройки `range-policy-v1.txt` и `native-policy-v1.txt` действуют.
>
> Since 0.6.7 `range-pending-v1.*` and `bundled-4149868` are not read. The range and native policies still apply.

## Владелец кошелька

При загрузке с обязательной парой M3/M5 узел проверяет заголовки и границу истории ядер, затем сверяет сумму всех непотраченных выходов с ядрами, эмиссией и суммарным смещением. Сверка продолжается на каждом новом блоке. После перезапуска она повторяется по локальным данным. Расходование и повторная отправка ждут совпадения проверенного состояния с выбранной вершиной и выполнения остальных проверок.

«Проверка» означает, что актуальный баланс ещё не установлен. Дождитесь её завершения и окончания поиска своих монет. Если проверка остановилась, сохраните профиль, посмотрите причину в сведениях о синхронизации, проверьте место на диске и доступность источников. Неполный поиск можно продолжить. Ручной поиск начинается с первого участка, включая ранние монеты. Для истории, контактов и переписки нужна отдельная резервная копия.

M6 проверяет доказательства диапазонов живых выходов на указанной границе. Для обнаружения ваших монет кошелёк отдельно проверяет доказательства ключами профиля. История уже потраченных к этому блоку монет в M6 не содержится.

## Wallet owner

With a required M3/M5 pair, GrinSight checks the header chain and kernel boundary. It reconciles every live output with the kernel sum, total issuance and cumulative kernel offset. The check continues block by block and runs again from local data after restart. Spending and retries wait for the verified state to match the selected tip and for the remaining checks to complete.

During verification, the current balance is still unknown. Wait for the wallet scan to finish as well. If progress stops, keep your profile, check the sync details, free space and data sources, then resume. Manual recovery starts at the first segment, including older coins. Back up local history, contacts and messages separately.

M6 covers range proofs for unspent outputs at a particular block. The wallet must still use its keys to discover which outputs belong to you. Outputs already spent before that block are outside this statement.

## Проверочные профили

Параметры читаются из отдельного каталога цепи при запуске. Применять на копии тестового профиля. Перед переходом сохранить согласованную копию закрытого профиля с историей, очередью и резервами. Старый бинарный файл не знает о новых обязательных проверках. Возврат для сравнения выполняется офлайн на исходной копии. Не совмещать её очередь с рабочей и не использовать её для повторной отправки. Удаление признака обязательной проверки не является способом восстановления.

* Без дополнительных настроек сохраняются существующие требования профиля. Для обязательной M5 отключить сверку сумм отдельно нельзя.
* Для локальной M6 положите файл `range-pending-v1.gsrpoint` и одну строку `mainnet <высота> <64 знака хеша>` в `range-pending-v1.txt`. Для встроенного комплекта вместо двух файлов нужен только `range-pending-v1.txt` с текстом `bundled-4149868`. Указание обоих источников одновременно запрещено. Данные импортируются после проверки на выбранной ветке. Предыдущая версия сохраняется, оба файла повторно проверяются при открытии.
* В `range-policy-v1.txt` режим `optional` позволяет диагностировать квитанцию отдельно. В `required` обязательно подтверждение M6 на той же ветке. В `native` обязателен последовательный проход по всем требуемым доказательствам. Первое обязательное требование сохраняется независимо от редактируемого файла. Если архив выше R и непрерывность перехода недоступна, режим required ждёт совместимую точку. Автоматическая смена архива в этом режиме ограничена высотой подтверждённой M6. При чтении блоков узел заново строит карты для импортируемой и двух сохранённых точек. Они сохраняются в памяти даже после сокращения журнала откатов и удаляются при откате ниже их высоты.
* `native-policy-v1.txt` включает независимую проверку заголовков и промежуточных корней ядер от генезиса. Первый выбор сохраняется. Отсутствующие исходные ядра придётся догрузить. До завершения проверки тратить нельзя.
* В метаданных узла `m5.excess_height` описывает исходную M5, `carried_excess_height` описывает продолжение K, `sum_height` и `sum_hash` показывают границу сверки. Статусы `native_history` и `ranges` независимы. Совпадения одного номера блока недостаточно.
* Компактный архив GSCP работает только с явно настроенным отдельным сервисом в `compact-v1.txt`. Для проверки на одной машине используйте `share 127.0.0.1:33001` у источника и `receive 127.0.0.1:33001` у получателя. Пустая конфигурация оставляет обычный PIBD. Короткие записи для поиска доступны только в тестах.

## Test profiles

Keep a closed pre-upgrade test profile for offline comparison. Older versions do not enforce the new policies. Never merge outgoing queues or publish payments from the comparison copy. Mandatory checks persist across restarts. Restore the original policy if its file is damaged.

The chain directory accepts an explicit M6 import through `range-pending-v1.txt`. Use `bundled-4149868` alone, or provide a matching `range-pending-v1.gsrpoint` and a line containing the network, decimal height and full hexadecimal block hash. Range policy options are `optional`, `required` and `native`. Required receipt coverage needs a compatible archive and sufficient block history. Native range verification and native kernel history are independent. The latter is enabled by `native-policy-v1.txt` and requires the full raw kernel sequence. An unavailable source leaves mandatory checks pending.

See [the verification contract](ADR-054A-history-sums.ru.md).

## Баланс и резерв / Balance and reservations

На экране знак «—» при проверке означает, что доступный остаток ещё не подтверждён. Ранее известная сумма сопровождается высотой. Сохранённые резервы и блокировки остаются в журнале. Предварительная история блокирует создание черновика с выбором входов. При потере кворума с уже проверенной историей можно подготовить ручной черновик. Подпись и отправка всё равно требуют действительного допуска.

A dash during verification means the available balance is unknown. An earlier amount is labelled with its block height. Existing reservations and locks remain in the journal. Provisional history prevents input reservation. With locally checked history, a manual draft can still be prepared during a quorum outage. Signing and submission require current authorization.

В поле `balance` метода `paycore.wallet.chain_status` признак `current` относится к моменту запроса. Высоту локальной записи указывает `tip_height` того же ответа. Значение `false` не отменяет резерв. При сопоставлении ответов `paycore.wallet.chain_status` и `paycore.chain.checkpoint_control` с действием `status` требуется одинаковая пара `verified_cursor` из высоты и 32 байтов хеша. Поля `current`, `incomplete`, `signing_wait` и проверка при подписании остаются самостоятельными ограничениями.

The `balance` field of `paycore.wallet.chain_status` includes `current`; the height is `tip_height` of the same reply. Treat a stale amount as historical. A matching `verified_cursor` in the wallet and checkpoint status replies identifies a common height and block hash. It does not replace the wallet search, signing or submission checks.

## Статус локальной проверки 15.12.2026

Проверены тестовая миграция host 0.5.4 → 0.5.4A, восстановление выходов до HF1, переходы 4 144 219 → 4 146 480 → 4 149 868 → 4 149 869 и следующий блок с откатом, повторным применением и открытием. На 4 149 868 независимо проверены все 354 151 доказательство живых выходов. Сверка сумм с закреплённой библиотекой Grin 5.5.2 прошла. Для пересчёта исходных ядер от генезиса в стенде недостаёт интервала 1 605…4 143 197. Квитанция и самостоятельная проверка заголовков этот пробел не закрывают. Обязательный независимый режим ожидает данные.

Windows x64 test hosts passed the upgrade and recovery scenarios. The public replay covered a rollback, reapplication and restart. The full native kernel sequence, external mixed-peer operation and platform packages still require separate validation. This is a local test result.

# GrinSight 0.5.4A · Кандидат / Release candidate

[Русский](#ru) · [English](#en) · [0.5.4](RELEASE-0.5.4.md) · [История / Changelog](../CHANGELOG.md)

<a id="ru"></a>
## Что меняется после 0.5.4

**Идёт подготовка выпуска.** Эта страница описывает изменения в исходниках. Установочные файлы опубликованной версии находятся на [странице 0.5.4](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.4).

### Синхронизация

- Кошелёк пробует недавно работавшие узлы Grin одновременно с поиском новых. Если пир отвечает медленно, можно продолжить загрузку с другими пирами.
- Чтобы убедиться, что цепь свежая, кошелёк сравнивает ответы разных групп подключённых пиров с локально проверенной цепью. Если данных недостаточно, в резерве остаются публичные API Grin.
- Часы проверяются отдельно. При прямом подключении используются защищённые запросы времени NTS, затем при необходимости HTTPS. Через Tor кошелёк запрашивает время по HTTPS через тот же маршрут.
- У главного окна и Центра связи общие условия готовности. Статус «Проверено» учитывает и состояние цепи, и завершение поиска монет. Если после восстановления поиск ещё идёт, дождитесь его окончания.

### Что проверяет новая точка

В 0.5.4 встроенное доказательство относилось к истории заголовков до блока **4 134 220**. В 0.5.4A стандартный комплект для Mainnet относится к блоку **4 149 868**.

| Название | На какой вопрос отвечает |
| --- | --- |
| История заголовков (M3) | К какой проверенной истории и к какому блоку можно привязать продолжение цепи? |
| История ядер (M5) | Какую накопленную сумму криптографических данных транзакций использовать для сверки состояния? Ядро — сохраняемая в цепи часть транзакции. |
| Доказательства диапазона (M6) | Проверены ли ограничения на скрытые суммы непотраченных выходов в состоянии на этом блоке? Файл встроен. Его применение зависит от режима проверки профиля и совпадения ветви. |

**Зачем нужна сверка сумм?** Для профиля с обязательной парой M3 и M5 кошелёк сверяет все непотраченные выходы с ядрами, выпущенными монетами и общим смещением ключей, предусмотренным Grin. Он повторяет проверку при продвижении по блокам и после перезапуска. Несовпадение не позволяет считать такое состояние готовым к трате.

**Нужно ли переносить старые монеты?** Обновление точки само по себе этого не требует. Если монета появилась до первого изменения правил Grin и ещё не потрачена, кошелёк по-прежнему может искать её старым способом. Для поиска нужны ваши ключи и данные о выходах. M6 не содержит список ваших монет и историю уже потраченных выходов.

Можно сохранить все доступные проверенные точки или выбрать нужные. Экспорт точек не заменяет резервную копию кошелька.

### Платежи, связь и оформление

- Доработаны ручной приём платежей через Nostr и повторные ответы после обрыва. Перед повторной оплатой проверьте исходную операцию.
- Исправлены выбор сохранённого моста WebTunnel и проверка реле. GlauxMail получил встроенный маршрутизатор I2P.
- Доска и биржа лучше обрабатывают прерванные запросы и запоздавшие ответы.
- Обновлены значок приложения, ввод пароля и продолжение прерванной настройки подключения. На Android доработаны фоновая служба и экспорт файлов.

**При обновлении.** Если раньше вы скрыли историю, старые записи снова станут видны. Скрыть их можно заново для каждого кошелька. История платежей сохраняется.

**Перед импортом M5.1.** Ручной импорт пары файлов заголовков и истории дерева ядер (.gsz и .gsk51) необратим для этого профиля. После активации кошелёк не вернётся к M5 при ошибке. Сохраните оба исходных файла вместе для восстановления. Для обычного обновления импорт не требуется.

При поиске монет кошелёк сверяет найденный выход с ключами. Случайное совпадение у чужого выхода больше не прерывает поиск. Для прямого маршрута вернулось предупреждение о передаче IP с возможностью отмены. Обновление сверки вершины начинается заранее, пока действует предыдущий результат.

**Границы выпуска.** Для автоматического запуска со встроенной парой M5.1 и фонового обновления архива каждые 10 080 блоков (GS‑11) нужны отдельные тестовые сборки. Версия для iPhone собирается без биржи. Публикация в App Store в этот выпуск не входит.

### Что уже проверили

На сохранённых публичных данных Mainnet для блока 4 149 868 сверили историю заголовков, ядер и доказательства диапазона. На этом блоке в сети было **354 151** непотраченных выходов, в том числе **10 877** до первого хардфорка. Это общее количество выходов в сети. Сколько из них принадлежит конкретному человеку, кошелёк узнаёт только при поиске своими ключами.

| Проверка | Результат |
| --- | --- |
| Проверка диапазонов | Проверили доказательства для всех 354 151 непотраченных выходов группами до 64 штук. Результат совпал с M6. |
| Сравнение со штатным Grin | Совпали суммы выходов и ядер. Проверка отклонила изменённые суммы и смещение ключей. |
| Перезапуск и откат | Применили 3 389 блоков после архивного состояния. После перезапуска, отката и повторного применения данные совпали с контрольным расчётом на блоке 4 149 869. |
| Старая точка и резерв | После обновления открылся якорь на блоке 4 149 869. Повреждение одной копии допускает восстановление из второй. С двумя повреждёнными копиями проверка остановилась. |
| Старые монеты | На искусственном примере кошелёк нашёл выход до первого хардфорка, сохранил его при перезапуске и смог использовать в тестовой транзакции. |

Проверяли код из дерева `Source` с идентификатором `b67a12dc561a76eeb4ea1dcb689917ddd211e844`. Установка поверх 0.5.4 и проверка готовых пакетов на устройствах — отдельный этап.

<a id="en"></a>
## Changes since 0.5.4

**Release preparation is in progress.** This page describes the source changes. For published packages, see [0.5.4](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.4).

### Sync

- The wallet tries recently responsive Grin nodes while looking for new ones. Other peers can take over when one is slow.
- To check freshness, it compares answers from different groups of connected peers against the locally verified chain. Public Grin APIs remain available as a fallback.
- Time is checked separately. Direct connections use authenticated NTS time queries with HTTPS as a fallback. Tor connections use HTTPS over the same Tor route.
- The home screen and Connection Centre apply the same readiness checks. **Verified** takes account of both chain state and coin discovery. After a restore, wait for the scan to finish.

### What the new checkpoint checks

In 0.5.4 the bundled proof covered headers through Mainnet block **4,134,220**. The standard 0.5.4A set refers to block **4,149,868**.

| Name | Question it answers |
| --- | --- |
| Header history (M3) | Which checked history and endpoint can the wallet build on? |
| Kernel history (M5) | Which cumulative cryptographic sum should the wallet use to reconcile state? A kernel is a part of a transaction that remains in the chain. |
| Range proofs (M6) | Were the hidden amounts of outputs unspent at that block checked against the permitted range? Use of the bundled file depends on profile policy and a matching branch. |

**Why reconcile sums?** When a profile requires M3 and M5, the wallet checks all unspent output commitments against the kernels, issued coins and cumulative kernel offset defined by Grin. It repeats the check as blocks arrive and after restart. A mismatch prevents spending from that state.

**Do I need to move older coins?** A change of checkpoint alone does not require moving coins. The wallet can still look for unspent outputs from before Grin’s first hard fork using the earlier format. It needs your keys and output data to recognise them. M6 does not list your coins or cover outputs already spent at that block.

You can save all available verified checkpoints or select individual ones. Keep separate backups of your wallet.

### Payments, connectivity and appearance

- Manual Nostr payment receipt and repeated responses after disconnection have been revised. Check the existing payment before paying again.
- Saved WebTunnel bridge selection and relay checks have been fixed. GlauxMail includes an I2P router.
- Classifieds and the exchange handle interrupted requests and late replies.
- The app icon, password entry and resuming interrupted network setup have been updated. Android includes changes to background service behaviour and file exports.

**On upgrade.** Entries you previously hid will be visible again. You can hide them again for each wallet. Your payment history is preserved.

**Before importing M5.1.** Manually importing the pair of header and kernel tree history files (.gsz and .gsk51) is irreversible for that profile. Once activated, the wallet cannot fall back to M5 on an error. Keep both original files together for recovery. A regular upgrade needs no import.

The wallet checks candidate outputs against its keys. An accidental match on someone else’s output no longer interrupts discovery. You can cancel before enabling a direct connection that discloses your IP. The wallet starts the next tip check while the previous result is still valid.

**Scope.** Automatic startup with the embedded M5.1 pair and background archive updates every 10,080 blocks (GS‑11) require special test builds. The separate iPhone port excludes the exchange. This release does not include an App Store launch.

### What we checked

We checked the header and kernel history and range proofs against saved public Mainnet data for block 4,149,868. There were **354,151** unspent outputs across the network, including **10,877** from before the first hard fork. The wallet still needs to scan with your keys to identify your share.

| Check | Result |
| --- | --- |
| Range proofs | We verified all 354,151 unspent outputs’ range proofs in batches of up to 64. The result matched M6. |
| Comparison with standard Grin | The output and kernel sums matched. The checks rejected altered sums and an incorrect kernel offset. |
| Restart and rewind | We applied 3,389 blocks following the archive. After restart, rewind and replay, the results matched the control calculation at block 4,149,869. |
| Prior checkpoint and spare | The upgraded profile reopened its anchor at block 4,149,869. With one damaged copy it recovered from the other. Verification stopped when both copies were damaged. |
| Older coins | In a synthetic test the wallet found a pre-fork output, retained it across restart and used it in a test transaction. |

These checks cover the `Source` tree `b67a12dc561a76eeb4ea1dcb689917ddd211e844`. Upgrades from 0.5.4 and device checks of the final packages are separate steps.

# Документы исходного кода

Код описан в [карте папок](../README.md). Здесь лежат правила платёжного ядра и окна, решения с причинами и примеры файлов. Отчёты о замерах и приёмке прежних версий остались в теге [v0.6.5](https://github.com/DanilaGrinRus/GrinSight/tree/v0.6.5/Source/docs).

С чего начать: [платёжное ядро, полная редакция](<core-spec/Платёжное ядро v0.2 — спецификация (ред. 0.70, черновик).md>), затем [правила 0.4.9](<core-spec/Платёжное ядро v0.2 — спецификация (ред. 0.76, черновик).md>) и решения по нужной теме ниже.

## Спецификации

Редакции читают по порядку: каждое дополнение меняет только перечисленные в нём правила.

| Редакция | Платёжное ядро |
|---|---|
| [0.70](<core-spec/Платёжное ядро v0.2 — спецификация (ред. 0.70, черновик).md>) | Полная: все разделы и правила K до K202 |
| [0.72](<core-spec/Платёжное ядро v0.2 — спецификация (ред. 0.72, черновик).md>), [0.73](<core-spec/Платёжное ядро v0.2 — спецификация (ред. 0.73, черновик).md>), [0.74](<core-spec/Платёжное ядро v0.2 — спецификация (ред. 0.74, черновик).md>) | Дополнения для 0.4.8 |
| [0.75](<core-spec/Платёжное ядро v0.2 — спецификация (ред. 0.75, черновик).md>) | Дополнение для 0.4.8D: маршрут сети |
| [0.76](<core-spec/Платёжное ядро v0.2 — спецификация (ред. 0.76, черновик).md>) | Последняя: сеть до согласия, проверки перед подписью, доска и обмен |

| Редакция | Интерфейс |
|---|---|
| [0.13](<ui-spec/Интерфейс — решения и правила отображения (ред. 0.13, черновик).md>) | Полные правила отображения |
| [0.15](<ui-spec/Интерфейс — решения и правила отображения (ред. 0.15, черновик).md>), [0.16](<ui-spec/Интерфейс — решения и правила отображения (ред. 0.16, черновик).md>) | Дополнения для 0.4.8 |
| [0.17](<ui-spec/Интерфейс — решения и правила отображения (ред. 0.17, черновик).md>) | Дополнение для 0.4.8D |
| [0.18](<ui-spec/Интерфейс — решения и правила отображения (ред. 0.18, черновик).md>) | Последняя: дополнение для 0.4.9 |

## Решения по темам

### Платежи

- [Доставка и повтор платежа](adr/ADR-054A-delivery.ru.md) · [Срок ожидания через Nostr](adr/ADR-057-delivery-window.ru.md) · [Очередь Nostr и срок хранения ответа](adr/ADR-054A-nostr-queue.ru.md)
- [Как найти начатый платёж и продолжить его](adr/ADR-057-payment-recovery.ru.md) · [Состояние платежа после открытия профиля](adr/ADR-057-payment-status.ru.md) · [Прерванная подпись](adr/ADR-054A-interrupted-signing.ru.md)
- [Статус автоматического ответа](adr/ADR-054A-auto-receipt.ru.md) · [Возврат резерва оплаченного счёта](adr/ADR-054A-invoice-return.ru.md)
- [Касса](adr/ADR-067-till.ru.md) · [Сделки на доске](adr/ADR-068-deals.ru.md) · [Раздел майнера и автоприём через Tor](adr/ADR-068-miner.ru.md)

### Цепь и проверка истории

- [Проверка цепи и восстановление](adr/GS-054A-history.md) · [Проверка сумм и границ истории](adr/ADR-054A-history-sums.ru.md) · [История ядер M5.1](adr/ADR-M51.ru.md) · [Границы поиска старого ядра](adr/ADR-054A-kernel-coverage.ru.md)
- [Начальный заголовок](adr/ADR-header-startup.ru.md) · [Загрузка состояния и поиск старых монет](adr/ADR-056-pibd-streams.ru.md) · [Список доказательств](adr/ADR-056-pinned-points.ru.md) · [Повторная проверка журнала блоков](adr/block-journal-replay.ru.md)
- [Независимое время и выбор вершины](adr/Independent-clock.ru.md) · [Наблюдение вершины через P2P](adr/P2P-tip-observation.ru.md) · [Источник снимает заявление о блоке](adr/ADR-054A-claim-withdrawal.ru.md)
- [Единая точка цепи](adr/ADR-076-base-point.ru.md) · [Запасные узлы](adr/ADR-077-spare-nodes.ru.md) · [Обмен GSZKR через P2P](adr/GSZKR-P2P.ru.md) · [GPU-точка и якорь](adr/ADR-GPU-point.ru.md) · [Локальный API GPU-Point](adr/API-0.5.1-GPU-Point.ru.md) · [Опыт GS-11: локальный перенос архива](adr/ADR-GS11.ru.md)
- Независимая проверка заголовков в примерах на Rust: [связанные точки](../tools-audit/linked-oracle.md), [пакетные точки](../tools-audit/batch-oracle.md)
- [Поиск пиров и хранение адресов](../chain/fly-chain/PEER-BOOK-XT.ru.md) · [Узлы Grin в Tor](../chain/fly-chain/ONION-PEERS.ru.md)

### Связь и приватность

- [Единый маршрут сети](adr/ADR-0.4.8C-единый-маршрут.md) · [Маршрут после входа](adr/ADR-0.4.8D-маршрут-после-входа.md) · [Маршруты в пошаговой настройке](adr/ADR-0.5.3B-network-routing.ru.md) · [Выбор сети и восстановление доставки](adr/ADR-0.5.3B-network-recovery.ru.md)
- [Разрешения доски, биржи и приглашений](adr/ADR-0.4.9-границы-доски-и-обмена.md) · [«Работать напрямую» включает доску и биржу](adr/ADR-072-direct-covers-services.ru.md) · [Центр связи](adr/ADR-bear-center.ru.md)
- [Маршруты Tor и проверка связи](adr/ADR-054A-tor.ru.md) · [Готовность адреса Tor и запуск GlauxMail](adr/ADR-056-listener-latency.ru.md) · [GlauxMail через I2P](adr/ADR-0.5.3B-I2P-GlauxMail.ru.md)
- [Самодиагностика](adr/ADR-058-self-check.ru.md)

### Люди и доска

- [Визитка v2 и защита профиля](adr/contact-v2-profile.ru.md) · [Контракт между окном и хостом](adr/contact-v2-ui.ru.md) · [Обновление контакта визиткой](adr/ADR-064-contact-update.ru.md) · [Добавить человека одним действием](adr/ADR-071-contact-one-step.ru.md)
- [Один человек и несколько каналов](adr/ADR-054A-contact-routes.ru.md) · [Доступность каналов](adr/ADR-057-channel-availability.ru.md) · [Блокировка переписки](adr/people-message-blocks.ru.md)
- [Запросы на переписку](adr/ADR-0.5.3B-chat-requests.md) · [Вытеснение запросов](adr/ADR-054A-chat-request-displacement.ru.md) · [Группа, визитки и Nostr](adr/ADR-054A-nostr.ru.md)
- [Фотографии в объявлениях (отозвано)](adr/board-photos.ru.md) · [Ответы на объявление при прямой доске](adr/ADR-054A-board-direct-inbox.ru.md)

### Биржа OrkoSwap

- [Подтверждение и восстановление операций](adr/ADR-054A-exchange.ru.md) · [Сохранение подтверждённого состояния](adr/ADR-exchange-snapshot.ru.md)

### Файл переноса и профиль

- [Файл переноса](adr/ADR-0.5.5-transfer-file.ru.md) · [Поля кошелька](adr/transfer-wallet-fields.ru.md) · [Поля служб](adr/transfer-modules-fields.ru.md) · [Примеры файлов](test-vectors/0.5.5/README.ru.md) · [Как его проверяли](adr/transfer-acceptance-0.5.5.ru.md)
- [Проверка файла без записи](adr/ADR-059-transfer-check.ru.md) · [Восстановление из файла](adr/ADR-065-transfer-restore.ru.md) · [Настройки профиля](adr/ADR-054A-profile-settings.ru.md) · [Повторный запуск](adr/ADR-0.5.5-restart.ru.md)

### Окно

- [Главная на телефоне](adr/ADR-061-home.ru.md) · [Первый шаг «Отправить»](adr/ADR-063-send-whom.ru.md) · [Ход платежа по шагам](adr/ADR-062-payment-steps.ru.md) · [Строка «Найти или сделать»](adr/ADR-060-paste.ru.md) · [QR-код из картинки](adr/ADR-066-qr-picture.ru.md)

### Сборка и системы

- [Открытие окна на компьютере](adr/desktop-renderer.ru.md) · [Skia и Visual C++ в Windows](adr/windows-skia-crt.ru.md) · [Два комплекта для Linux](adr/linux-renderers.ru.md) · [Сетевые помощники на Android](adr/ADR-056-android-helper-start.ru.md)
- [Зависимости и совместимость](adr/Dependency-refresh-054A.ru.md) · [Сборка окна по частям](../ui/app/layout/NOTES.ru.md)
- [Проверки 0.4.9 с намеренными поломками](<adr/Проверки 0.4.9 — правила и поломки.md>)

Ссылки на папку `Проверки` в старых решениях ведут в рабочее место автора, в репозитории её нет.

# GrinSight 0.6.3

[Скачать / Download](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.3) · [0.6.2 → 0.6.3](https://github.com/DanilaGrinRus/GrinSight/compare/v0.6.2...v0.6.3)

<a id="ru"></a>
## Русский

Исправление к 0.6.2. Если вы пользуетесь кассой или сделками на доске, обновитесь.

### Что исправлено

- **Касса.** В 0.6.2 нельзя было открыть заказ: кошелёк отвечал отказом.
- **Сделки на доске.** Не сохранялись сама сделка, черновик объявления, поиски и отметка «Продано».

Ошибка была в месте, где кошелёк решает, какие запросы окна пропускать. Тесты кассы и сделок обходили его, поэтому мы её не заметили. Теперь отдельный тест сверяет запросы окна с настоящим кошельком.

Обычные платежи, контакты, объявления и биржу ошибка не затрагивала. Деньгам она не угрожала. Заказы и сделки в 0.6.2 не создавались, поэтому терять было нечего.

Профиль 0.6.2 открывается как есть. Всё, что изменилось после 0.5.6, описано в [заметках к 0.6.2](RELEASE-0.6.2.md#ru).

### Проверка

Тест создаёт заказ, оплачивает его между двумя кошельками через заглушку вместо Tor, принимает платёж и находит заказ после повторного входа. С живым покупателем и на настоящей доске касса и сделки пока не проверены. Независимого аудита не было.

<a id="en"></a>
## English

A fix for 0.6.2. If you use the till or the deals of the board, please update.

### What is fixed

- **The till.** In 0.6.2 an order could not be opened: the wallet refused.
- **Deals on the board.** The deal itself, the draft of a listing, saved searches and the "Sold" mark were not kept.

The fault was where the wallet decides which requests of its window to let through. The tests of the till and the deals went around that place, so we missed it. A separate test now checks the requests of the window against the real wallet.

Ordinary payments, contacts, listings and the exchange were not affected. No money was at risk. Orders and deals could not be created in 0.6.2, so there was nothing to lose.

A 0.6.2 profile opens as it is. Everything that changed since 0.5.6 is in the [notes for 0.6.2](RELEASE-0.6.2.md#en).

### Checks

A test opens an order, pays it between two wallets through a stand-in for Tor, accepts the payment and finds the order after signing in again. The till and the deals have not yet been tried with a live buyer or on the real board. There has been no independent audit.

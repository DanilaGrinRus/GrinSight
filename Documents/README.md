# GrinSight · Документация / Documentation

[Русский](../README.ru.md) · [English](../README.md) · [Скачать 0.6.9 / Download 0.6.9](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.9)

## Кошелёк 0.6.9 / Using 0.6.9

| Русский | English |
| --- | --- |
| [Первый запуск и обновление](HOW_IT_WORKS_RU.md) | [First launch and updates](HOW_IT_WORKS_EN.md) |
| [Восстановил кошелёк, а баланс нулевой](HOW_IT_WORKS_RU.md#recovery) | [Zero balance after restoring](HOW_IT_WORKS_EN.md#recovery) |
| [Как заплатить и что делать после обрыва](HOW_IT_WORKS_RU.md#payments) | [How to pay and handle a disconnect](HOW_IT_WORKS_EN.md#payments) |
| [Как кошелёк находит монеты](PROOFS_RU.md) | [How the wallet finds your coins](PROOFS_EN.md) |
| [Как проверить скачанный файл](VERIFY_RU.md) | [How to check a download](VERIFY_EN.md) |
| [Как проверить ZeroRisk на компьютере](VERIFY_RU.md#point) | [How to run the ZeroRisk verifier](VERIFY_EN.md#point) |
| [Формулы и границы доверия](MATHEMATICS_RU.md) | [Math and trust assumptions](MATHEMATICS_EN.md) |

## Версии / Versions

| Статус / Status | Русский | English |
| --- | --- | --- |
| 0.6.9 · Выпущена / Released | [Быстрый поиск монет, GlauxMail и новый главный экран](RELEASE-0.6.9.md#ru) | [Quick coin search, GlauxMail and a new main screen](RELEASE-0.6.9.md#en) |
| 0.6.8 · Выпущена / Released | [Спокойные платежи, Tor сам и второй круг проверки](RELEASE-0.6.8.md#ru) | [Calm payments, Tor by itself and two rounds of review](RELEASE-0.6.8.md#en) |
| 0.6.7 · Выпущена / Released | [Безопасность, поиск Tor и соты](RELEASE-0.6.7.md#ru) | [Security, finding Tor and honeycomb buttons](RELEASE-0.6.7.md#en) |
| 0.6.6 · Выпущена / Released | [Спокойная главная и калькулятор](RELEASE-0.6.6.md#ru) | [A calmer main screen and a calculator](RELEASE-0.6.6.md#en) |
| 0.6.5T · Выпущена / Released | [Простой вид и связь на Android](RELEASE-0.6.5T.md#ru) | [Simple view and a steady connection on Android](RELEASE-0.6.5T.md#en) |
| 0.6.5 · Выпущена / Released | [Безопасность и простой интерфейс](RELEASE-0.6.5.md#ru) | [Security and a simpler interface](RELEASE-0.6.5.md#en) |
| 0.6.4 · Выпущена / Released | [Майнерам и кассе](RELEASE-0.6.4.md#ru) | [For miners and the till](RELEASE-0.6.4.md#en) |
| 0.6.3 · Выпущена / Released | [Касса и сделки исправлены](RELEASE-0.6.3.md#ru) | [Till and deals fixed](RELEASE-0.6.3.md#en) |
| 0.6.2 · Выпущена / Released | [Платежи, восстановление и касса](RELEASE-0.6.2.md#ru) | [Payments, recovery and the till](RELEASE-0.6.2.md#en) |
| 0.5.6 · Выпущена / Released | [Визитки v2, связь и синхронизация](RELEASE-0.5.6.md#ru) | [Contact cards v2, connectivity and sync](RELEASE-0.5.6.md#en) |
| 0.5.5 · Выпущена / Released | [Файл переноса и платежи](archive/RELEASE-0.5.5.md#ru) | [Profile export and payments](archive/RELEASE-0.5.5.md#en) |
| 0.5.4A · Выпущена / Released | [Изменения и ограничения](archive/RELEASE-0.5.4A.md#ru) | [Changes and limitations](archive/RELEASE-0.5.4A.md#en) |
| 0.5.4 · Выпущена / Released | [Изменения и результаты проверок](archive/RELEASE-0.5.4.md#русский) | [Changes and test results](archive/RELEASE-0.5.4.md) |
| История / History | [Предыдущие версии](RELEASE_NOTES_RU.md) · [Сравнить код](../CHANGELOG.md) | [Earlier releases](RELEASE_NOTES_EN.md) · [Compare the code](../CHANGELOG.md) |

## Где посмотреть в коде / Code map

| Этап / Step | Реализация / Implementation |
| --- | --- |
| Встроенная точка / Bundled checkpoint | [Файл и квитанция / File and receipt](../Source/chain/base-point/src/lib.rs) · [Своя цепь / Own chain](../Source/chain/fly-chain/src/node/base.rs) |
| Цепь / Chain | [Заголовки / Headers](../Source/chain/headers/src/chain.rs) · [Архив / Archive](../Source/chain/state/src/archive.rs) · [Блоки / Blocks](../Source/chain/state/src/advance.rs) · [Вершина / Tip](../Source/chain/tips/src/lib.rs) |
| Баланс / Balance | [Поиск старых монет / Discovery](../Source/chain/fly-chain/src/old.rs) · [Проверка ключами / Recognition](../Source/paycore/keys/src/scan.rs) |
| Платёж / Payment | [Кошелёк / Wallet](../Source/paycore/wallet/README.md) · [Журнал / Journal](../Source/paycore/store/README.md) · [Доставка / Delivery](../Source/transport/README.md) |

## Для разработчиков / Developer resources

- [0.5.3B](archive/RELEASE-0.5.3B.md) · [0.5.3A](archive/RELEASE-0.5.3A.md) · [0.5.3](archive/RELEASE-0.5.3.md)
- [0.5.2C](archive/RELEASE-0.5.2C.md) · [0.5.2B (промежуточная / intermediate)](archive/RELEASE-0.5.2B.md) · [0.5.2A](archive/RELEASE-0.5.2A.md) · [0.5.2](archive/RELEASE-0.5.2.md) · [Проверка зависимостей 0.5.2 / Dependency report](archive/RELEASE-0.5.2-SECURITY.md)
- [Как сверять контакты / Contact verification](ADR-CONTACT-PHRASE.ru.md) · [Подпись платежей / Signing sessions](ADR-SIGNING-SESSION.md) · [Ключ доски / Board key](BOARD-KEY.ru.md)
- [Исходный код / Source](../Source/README.md) · [Спецификации / Specifications](../Source/docs/README.md) · [Сборка офлайн / Offline release inputs](OFFLINE-RELEASE-INPUTS.md) · [Схемы / Diagrams](diagrams)

## Архив / Archive

Материалы ниже относятся к указанной в них версии. С 0.5.1G история заголовков Mainnet до встроенной точки подтверждается квитанцией RISC Zero. Схема выборочной проверки относится к старым версиям.

The records below describe the versions they name. Since 0.5.1G a RISC Zero receipt covers Mainnet header history up to the bundled point. The sampling approach belongs to earlier versions.

| Documents | Release |
| --- | --- |
| [RELEASE-0.5.1G](archive/RELEASE-0.5.1G.md), [0.5.1](archive/RELEASE-0.5.1.md), [0.5.0](archive/RELEASE-0.5.0.md) | 0.5.0 – 0.5.1G |
| [RELEASE-0.4.9C](archive/RELEASE-0.4.9C.md), [0.4.9B](archive/RELEASE-0.4.9B.md), [0.4.9A](archive/RELEASE-0.4.9A.md), [0.4.8A](archive/RELEASE-0.4.8A.md), [0.4.8](archive/RELEASE-0.4.8.md) | 0.4.8 – 0.4.9C |
| [RELEASE-0.4.7A](archive/RELEASE-0.4.7A.md), [security](archive/RELEASE-0.4.7A-SECURITY.md), [platforms](https://github.com/DanilaGrinRus/GrinSight/blob/v0.6.5/Documents/archive/BUILD-0.4.7A-PLATFORMS.md), [source audit](archive/SOURCE-AUDIT-0.4.7A-2026-11-28.ru.md) and [fixes](archive/SOURCE-AUDIT-0.4.7A-FIXES.ru.md) | 0.4.7A |
| [RFC: autonomous bootstrap](archive/RFC-0.4.7A-AUTONOMOUS-BOOTSTRAP.md), [BOOTSTRAP-0.4.7A](https://github.com/DanilaGrinRus/GrinSight/blob/v0.6.5/Documents/archive/BOOTSTRAP-0.4.7A.md), [acceptance](https://github.com/DanilaGrinRus/GrinSight/blob/v0.6.5/Documents/archive/BOOTSTRAP-0.4.7A-ACCEPT.md), [tests](https://github.com/DanilaGrinRus/GrinSight/blob/v0.6.5/Documents/archive/BOOTSTRAP-0.4.7A-TESTS.md), [job bench](https://github.com/DanilaGrinRus/GrinSight/blob/v0.6.5/Documents/archive/BOOTSTRAP-0.4.7A-JOB-BENCH.md), [proofs](https://github.com/DanilaGrinRus/GrinSight/blob/v0.6.5/Documents/archive/BOOTSTRAP-PROOFS.md), [portable proof](https://github.com/DanilaGrinRus/GrinSight/blob/v0.6.5/Documents/archive/BOOTSTRAP-PORTABLE-PROOF.md), [GSHP1 two files](https://github.com/DanilaGrinRus/GrinSight/blob/v0.6.5/Documents/archive/BOOTSTRAP-GSHP1-TWO-FILES.md), [own checkpoint ADR](https://github.com/DanilaGrinRus/GrinSight/blob/v0.6.5/Documents/archive/ADR-LOCAL-CHECKPOINT.md) | 0.4.7A bootstrap |

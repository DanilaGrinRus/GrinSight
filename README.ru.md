<p align="center"><a href="README.md">English</a> · <b>Русский</b> · <a href="https://danilagrinrus.github.io/GrinSight/">Сайт</a> · <a href="https://t.me/grinsightwallet">Telegram</a></p>

<p align="center"><img src="site/app-mark.png" width="96" height="96" alt="GrinSight"></p>

# GrinSight 0.6.5

Кошелёк для **Grin** на Windows, macOS, Linux и Android. Можно получить GRIN по адресу, отправить их контакту или провести платёж обменом текстов. Отдельную полную ноду устанавливать не нужно.

[Скачать 0.6.5](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5) · [Первые шаги](Documents/HOW_IT_WORKS_RU.md) · [Проверить скачанный файл](Documents/VERIFY_RU.md) · [Все документы](Documents/README.md)

<p align="center">
  <picture>
    <source media="(max-width: 600px)" srcset="site/shot-phone-ru.png">
    <img src="site/shot-flow-ru.png" width="860" alt="GrinSight 0.6.5 с балансом, запросом на оплату и лентой операций в Testnet">
  </picture>
</p>
<p align="center">
  <a href="site/shot-flow-ru.png">На компьютере</a> ·
  <a href="site/shot-main-ru.png">Как отправить GRIN</a> ·
  <a href="site/shot-phone-ru.png">Android</a>
  <br><em>На снимках показаны учебные данные Testnet.</em>
</p>

## Что вы хотите сделать?

| Задача | С чего начать |
| --- | --- |
| Восстановить кошелёк | [Восстановление и поиск старых монет](Documents/HOW_IT_WORKS_RU.md#recovery). Сначала проверьте профиль и сеть, затем дождитесь окончания поиска. |
| Получить деньги или проверить перевод | [Три способа оплаты и статусы](Documents/HOW_IT_WORKS_RU.md#payments). Если связь прервалась, откройте существующую операцию перед повторной оплатой. |
| Понять, откуда берётся баланс | [Пример с двумя платежами](Documents/PROOFS_RU.md). Что доказывает ZeroRisk, зачем нужны пиры и как кошелёк узнаёт свои монеты. |
| Сравнить версии | [Что нового в 0.6.5](Documents/RELEASE-0.6.5.md#ru) · [Что нового в 0.6.4](Documents/RELEASE-0.6.4.md#ru) · [Исправления 0.6.3](Documents/RELEASE-0.6.3.md#ru) · [Что изменилось после 0.5.6](Documents/RELEASE-0.6.2.md#ru) · [История изменений и коммиты](CHANGELOG.md) |

## Скачать

| Система | Пакет |
|---|---|
| Windows 10/11 x64 | [Установщик](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.5/GrinSight-0.6.5-windows-x64-setup.exe) · [Переносная версия](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.5/GrinSight-0.6.5-windows-x64-portable.exe) |
| macOS 11+, Apple silicon | [DMG](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.5/GrinSight-0.6.5-macos-arm64.dmg) |
| Linux x86_64, Skia, glibc 2.39+ | [.deb](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.5/GrinSight-0.6.5-linux-amd64.deb) · [.rpm](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.5/GrinSight-0.6.5-linux-x86_64.rpm) · [.tar.gz](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.5/GrinSight-0.6.5-linux-x86_64.tar.gz) |
| Linux x86_64, совместимая, glibc 2.28+ | [.deb](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.5/GrinSight-0.6.5-linux-compat-amd64.deb) · [.rpm](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.5/GrinSight-0.6.5-linux-compat-x86_64.rpm) · [.tar.gz](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.5/GrinSight-0.6.5-linux-compat-x86_64.tar.gz) |
| Android 8+, ARM64 | [ARM64](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.5/GrinSight-0.6.5-android-arm64.apk) |

[Все файлы выпуска](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.6.5) · [SHA256SUMS.txt](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.5/SHA256SUMS.txt) · [SHA256SUMS.txt.sig](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.6.5/SHA256SUMS.txt.sig) · [Исходники тега](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.6.5.zip)

**Обновляетесь?** Сохраните слова восстановления и нужные резервные копии. Установите новую версию поверх прежней. Переносная версия Windows ищет данные в папке `data` рядом с программой. Встроенное обновление в этом выпуске отключено.

**Переход на визитки v2 необратим.** Сохраните копию профиля до перехода. Пока вы не подтвердили его в кошельке, один запуск 0.6.5 не меняет формат визиток. Профиль, восстановленный из файла переноса с прежними платежами, версия 0.5.6 уже не откроет. После подтверждения версия 0.5.5 не откроет этот профиль.

Пакеты Windows и macOS поставляются без сертификата издателя. [Инструкция по проверке](Documents/VERIFY_RU.md) объясняет, как проверить подпись списка и сравнить контрольную сумму своего файла.

## Что проверяет кошелёк

Встроенная точка Mainnet относится к блоку **4 149 868**. Кошелёк проверяет историю заголовков и ядер. Доказательство диапазонов применимо к состоянию на том же блоке, когда совпадают ветвь и режим проверки. Затем кошелёк проверяет новые блоки и ищет ваши монеты локально.

[Объяснение без формул](Documents/PROOFS_RU.md) · [Математика и границы проверки](Documents/MATHEMATICS_RU.md) · [Запуск проверяющей программы](Documents/VERIFY_RU.md#point)

## Что проверили перед выпуском

[Проверки и ограничения выпуска](Documents/RELEASE-0.6.2.md#ru). В частности, получение адресов пополнения OrkoSwap проверено только на тестовом сервере.

## Лицензия

Собственный код GrinSight распространяется по [MIT](LICENSE), документация и схемы по [CC BY 4.0](LICENSE-DOCS.md). Указывайте автора DanilaBear. [Сторонние компоненты](NOTICE.md) сохраняют свои лицензии. Пакеты со Slint распространяются целиком по GPL версии 3. [Исходники 0.6.5](https://github.com/DanilaGrinRus/GrinSight/tree/v0.6.5).

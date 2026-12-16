<p align="center"><a href="README.md">English</a> · <b>Русский</b> · <a href="https://danilagrinrus.github.io/GrinSight/">Сайт</a> · <a href="https://t.me/grinsightwallet">Telegram</a></p>

<p align="center"><img src="site/app-mark.png" width="96" height="96" alt="GrinSight"></p>

# GrinSight 0.5.4

Кошелёк для **Grin** на Windows, macOS, Linux и Android. Можно получить GRIN по адресу, отправить их контакту или провести платёж обменом текстов. Отдельную полную ноду устанавливать не нужно.

[Скачать 0.5.4](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.4) · [Первые шаги](Documents/HOW_IT_WORKS_RU.md) · [Проверить скачанный файл](Documents/VERIFY_RU.md) · [Все документы](Documents/README.md)

<p align="center">
  <img src="site/shot-flow-ru.png" width="800" alt="Главное окно GrinSight в режиме ленты, учебные данные">
</p>

## Что вы хотите сделать?

| Задача | С чего начать |
| --- | --- |
| Восстановить кошелёк | [Восстановление и поиск старых монет](Documents/HOW_IT_WORKS_RU.md#recovery). Сначала проверьте профиль и сеть, затем дождитесь окончания поиска. |
| Получить деньги или проверить перевод | [Три способа оплаты и статусы](Documents/HOW_IT_WORKS_RU.md#payments). Если связь прервалась, откройте существующую операцию перед повторной оплатой. |
| Понять, откуда берётся баланс | [Пример с двумя платежами](Documents/PROOFS_RU.md). Что доказывает ZeroRisk, зачем нужны пиры и как кошелёк узнаёт свои монеты. |
| Сравнить версии | [Что изменилось в 0.5.4](Documents/RELEASE-0.5.4.md#русский) · [История изменений и коммиты](CHANGELOG.md) · [Что готовится в 0.5.4A](Documents/RELEASE-0.5.4A.md#ru) |

## Скачать

| Система | Пакет |
|---|---|
| Windows 10/11 x64 | [Установщик](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-windows-x64-setup.exe) · [Переносная версия](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-windows-x64-portable.exe) |
| macOS 11+, Apple silicon | [DMG](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-macos-arm64.dmg) |
| Linux x86_64, glibc 2.28+ | [.deb](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-linux-amd64.deb) · [.rpm](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-linux-x86_64.rpm) · [.tar.gz](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-linux-x86_64.tar.gz) |
| Android 8+, arm64 | [APK](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-android-arm64.apk) |

[Все файлы выпуска](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.4) · [SHA256SUMS.txt](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/SHA256SUMS.txt) · [SHA256SUMS.txt.sig](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/SHA256SUMS.txt.sig) · [Исходники тега](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.5.4.zip)

**Обновляетесь?** Сохраните слова восстановления и нужные резервные копии. Установите новую версию поверх прежней. Переносная версия Windows ищет данные в папке `data` рядом с программой. Встроенное обновление в этом выпуске отключено.

Пакеты Windows и macOS поставляются без сертификата издателя. [Инструкция по проверке](Documents/VERIFY_RU.md) объясняет, как проверить подпись списка и сравнить контрольную сумму своего файла.

## Что проверяет кошелёк

Встроенное доказательство RISC Zero охватывает историю заголовков Mainnet до блока **4 134 220**. Кошелёк проверяет продолжение цепи, получает данные о непотраченных монетах и определяет ваши выходы на устройстве. Для актуального баланса нужны свежие данные сети.

[Объяснение без формул](Documents/PROOFS_RU.md) · [Математика и границы проверки](Documents/MATHEMATICS_RU.md) · [Запуск проверяющей программы](Documents/VERIFY_RU.md#point)

## Что проверили перед выпуском

Прошли 1 196 тестов, 46 пропущены. Подписанный APK ARM64 проверяли в эмуляторе. Проверки на физическом телефоне для этого выпуска не было. [Результаты по платформам и ограничения](Documents/RELEASE-0.5.4.md#русский).

## Лицензия

Собственный код GrinSight распространяется по [MIT](LICENSE), документация и схемы по [CC BY 4.0](LICENSE-DOCS.md). Указывайте автора DanilaBear. [Сторонние компоненты](NOTICE.md) сохраняют свои лицензии. Пакеты со Slint распространяются целиком по GPL версии 3. [Исходники 0.5.4](https://github.com/DanilaGrinRus/GrinSight/tree/v0.5.4).

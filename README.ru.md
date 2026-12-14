<p align="center"><a href="README.md">English</a> · <b>Русский</b> · <a href="https://danilagrinrus.github.io/GrinSight/">Сайт</a> · <a href="https://t.me/grinsightwallet">Telegram</a></p>

# GrinSight 0.5.4

[Скачать 0.5.4](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.4) · [Изменения](Documents/RELEASE-0.5.4.md#русский)

Лёгкий кошелёк Grin, который сам проверяет цепь на вашем устройстве. Он проверяет заголовки и доказательство работы, историю до точки старта (доказательством с нулевым разглашением всей истории заголовков от первого блока), состояние, от которого зависят ваши монеты, и каждый новый блок. Вершину подтверждают публичные ноды разных операторов. Своя полная нода не нужна, консенсус Grin не меняется.

<p align="center">
  <img src="site/shot-flow-ru.png" width="800" alt="Главное окно GrinSight в режиме ленты, учебные данные">
</p>

## Скачать

| Система | Пакет |
|---|---|
| Windows 10/11 x64 | [Установщик](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-windows-x64-setup.exe) · [Переносная версия](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-windows-x64-portable.exe) |
| macOS 11+, Apple silicon | [DMG](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-macos-arm64.dmg) |
| Linux x86_64, glibc 2.28+ | [.deb](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-linux-amd64.deb) · [.rpm](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-linux-x86_64.rpm) · [.tar.gz](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-linux-x86_64.tar.gz) |
| Android 8+, arm64 | [APK](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/GrinSight-0.5.4-android-arm64.apk) |

[Все файлы выпуска](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.4) · [SHA256SUMS.txt](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/SHA256SUMS.txt) · [SHA256SUMS.txt.sig](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.4/SHA256SUMS.txt.sig) · [Исходники тега](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.5.4.zip)

Пакеты не подписаны сертификатами Microsoft и Apple, поэтому Windows покажет «неизвестный издатель». Список SHA-256 подписан ключом Ed25519 автора. Встроенное обновление отключено: ставьте новую версию поверх старой, кошелёк и история сохранятся. Подпись APK та же, что у прежних выпусков.

## Что нового в 0.5.4

- **Центр связи.** Видно, как подключена каждая служба. Можно проверить мосты Tor и реле Nostr, заменить медленных пиров Grin. В новом кошельке доска включена, при обновлении сохраняется ваш выбор.
- **Платежи.** Откройте операцию, чтобы увидеть пройденные этапы. Если результат неясен, проверьте платёж перед повторной отправкой.
- **Конфиденциальность.** Кнопка с глазом или Ctrl+Shift+H на компьютере скрывает личные данные и оставляет на виду состояние связи. Перед уходом заблокируйте кошелёк.
- **Оформление.** Обновлены «Лента», «Прибор» и окно получения платежей. Доступны пять цветовых схем, включая «Сияние».

[Заметки к выпуску](Documents/RELEASE-0.5.4.md) · [Что было в 0.5.3B](Documents/RELEASE-0.5.3B.md) · [Прежние выпуски](Documents/RELEASE_NOTES_RU.md)

## Как пользоваться

1. **Выберите способ подключения.** При первом запуске выберите язык и настройки сети. Позже в Центре связи можно сменить мосты Tor и настроить маршруты для отдельных служб.
2. **Создайте или восстановите** кошелёк. Задайте пароль для этого устройства и запишите 24 слова. Переносная версия Windows хранит кошелёк в папке `data` рядом с файлом.
3. **Дождитесь «ПРОВЕРЕНО».** Первая проверка идёт дольше, повторные открытия — быстро.
4. **Получайте** по адресу `grin1` через Tor, от контактов через Nostr или вручную текстом Slatepack.
5. **Отправляйте** контакту, на адрес или вручную. Сумма, комиссия и получатель видны до подписи.
6. **Сверьте контакт** шестью контрольными словами в переписке.

## Что проверено, а что нет

Прошли 1 196 тестов, включая 484 проверки интерфейса. Пропущено 46 тестов. В Windows portable, Linux и macOS на Apple silicon упакованный кошелёк прошёл по 133 проверки.

Подписанный APK ARM64 прошёл установку и три запуска в эмуляторе, включая восстановление остановленного процесса кошелька. Сертификаты обоих APK совпадают с 0.5.3B. Хеши всех девяти файлов совпали с подписанным списком SHA-256. Windows portable 0.5.3B проверила новый пакет portable. На физическом Android-телефоне эту версию не проверяли. Пакеты для Windows и macOS без сертификатов издателя Microsoft и Apple.

Отдельной проверки требуют мосты Tor на устройстве ARM64 и GlauxMail между разными сетями.

[Как это работает](Documents/HOW_IT_WORKS_RU.md) · [Математика](Documents/MATHEMATICS_RU.md) · [RFC: доказательство истории, grin-rfcs #95](https://github.com/mimblewimble/grin-rfcs/pull/95) · [Приёмка и замеры 0.4.7A](Documents/archive/BOOTSTRAP-0.4.7A-ACCEPT.md) · [Проверка безопасности 0.5.2](Documents/RELEASE-0.5.2-SECURITY.md) · [Разбор безопасности 0.4.7A](Documents/archive/RELEASE-0.4.7A-SECURITY.md)

## Лицензия

Можно использовать, менять и распространять **с указанием автора (DanilaBear)**: собственный код GrinSight — [MIT](LICENSE); документация и схемы — [CC BY 4.0](LICENSE-DOCS.md); сторонние компоненты — под своими лицензиями, см. [NOTICE](NOTICE.md). В пакеты входит библиотека Slint под GPLv3, поэтому **пакеты целиком распространяются под GPL версии 3**; исходники доступны по тегу соответствующего выпуска.

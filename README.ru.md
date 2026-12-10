<p align="center"><a href="README.md">English</a> · <b>Русский</b> · <a href="https://danilagrinrus.github.io/GrinSight/">Сайт</a> · <a href="https://t.me/grinsightwallet">Telegram</a></p>

# GrinSight 0.5.3A

Лёгкий кошелёк Grin, который сам проверяет цепь на вашем устройстве. Он проверяет заголовки и доказательство работы, историю до точки старта (доказательством с нулевым разглашением всей истории заголовков от первого блока), состояние, от которого зависят ваши монеты, и каждый новый блок. Вершину подтверждают публичные ноды разных операторов. Своя полная нода не нужна, консенсус Grin не меняется.

<p align="center">
  <img src="site/shot-main-ru.png" width="800" alt="Главное окно GrinSight 0.5.3A в теме «Прибор», учебные данные">
</p>

## Скачать

| Система | Пакет |
|---|---|
| Windows 10/11 x64 | [Установщик](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/GrinSight-0.5.3A-windows-x64-setup.exe) · [Переносная версия](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/GrinSight-0.5.3A-windows-x64-portable.exe) |
| macOS 11+, Apple silicon | [DMG](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/GrinSight-0.5.3A-macos-arm64.dmg) |
| Linux x86_64, glibc 2.28+ | [.deb](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/GrinSight-0.5.3A-linux-amd64.deb) · [.rpm](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/GrinSight-0.5.3A-linux-x86_64.rpm) · [.tar.gz](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/GrinSight-0.5.3A-linux-x86_64.tar.gz) |
| Android 8+, arm64 | [APK](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/GrinSight-0.5.3A-android-arm64.apk) |

[Все файлы выпуска](https://github.com/DanilaGrinRus/GrinSight/releases/tag/v0.5.3A) · [SHA256SUMS.txt](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/SHA256SUMS.txt) · [SHA256SUMS.txt.sig](https://github.com/DanilaGrinRus/GrinSight/releases/download/v0.5.3A/SHA256SUMS.txt.sig) · [Исходники тега](https://github.com/DanilaGrinRus/GrinSight/archive/refs/tags/v0.5.3A.zip)

Пакеты не подписаны сертификатами Microsoft и Apple, поэтому Windows покажет «неизвестный издатель». Список SHA-256 подписан ключом Ed25519 автора. Встроенное обновление отключено: ставьте новую версию поверх старой, кошелёк и история сохранятся. Подпись APK та же, что у прежних выпусков.

## Что нового в 0.5.3A

- **Групповые чаты.** «Группы» рядом с контактами: отметьте двух и больше контактов, дайте имя, пишите. Каждый участник получает каждое сообщение зашифрованным, как обычно, с именем отправителя. Только текст, платежей в группе нет.
- **Новый кошелёк без выхода из открытого.** «+» открывает маленькое окно: имя, пароль, 12, 18 или 24 слова, три по записи, затем «Перейти сейчас» без страницы пароля.
- **WebTunnel сам.** Если своей строки моста нет, мосты WebTunnel для вашей страны запрашиваются у Tor Project через CDN, как в Tor Browser; когда Tor работает другим способом, свежие берутся через него.
- **Что проверять.** «Проверить все» или галочки: Tor напрямую, obfs4, Snowflake, WebTunnel.
- **Кошельки из архива** чистой установки, с датой: вернуть отмеченные или все. Список кошельков всегда раскрыт.
- **Мелочи.** Имя на визитке спрашивается один раз; адресная книга выглядит как «Люди» в «Ленте»; ключ сообщений можно перенести в запечатанной адресной книге; знаки через Alt в Windows попадают в поле; MEMO для Gate в окне отправки.
- **Безопасность.** Onion-сервис, соединения Tor и хранилище ужесточены после построчного разбора.

[Заметки к выпуску](Documents/RELEASE-0.5.3A.md) · [Что было в 0.5.3](Documents/RELEASE-0.5.3.md) · [Прежние выпуски](Documents/RELEASE_NOTES_RU.md)

## Как пользоваться

1. **Выберите, как подключаться.** При первом запуске программа спросит язык, коротко расскажет о Grin, если нужно, и предложит выбрать: всё через Tor, напрямую или по службам, мосты там, где Tor заблокирован, ключ Nostr. Свои мосты и прямое подключение без Tor — потом в окне «Сеть».
2. **Создайте или восстановите** кошелёк. Задайте пароль для этого устройства и запишите 24 слова. Переносная версия Windows хранит кошелёк в папке `data` рядом с файлом.
3. **Дождитесь «ПРОВЕРЕНО».** Первая проверка идёт дольше, повторные открытия — быстро.
4. **Получайте** по адресу `grin1` через Tor, от контактов через Nostr или вручную текстом Slatepack.
5. **Отправляйте** контакту, на адрес или вручную. Сумма, комиссия и получатель видны до подписи.
6. **Сверьте контакт** шестью контрольными словами в переписке.

## Что проверено, а что нет

Проверено: автоматические тесты ядра, процесса цепи, доставки, доски и биржи; 277 тестов окна и 375 тестов раскладки; при сборке пакеты Windows и Linux (Debian 10) проходят сценарий кошелька, пакет macOS собирается и проверяется на Apple silicon; подпись APK сверяется с прежними выпусками.

Не проверено: независимого криптографического аудита человеком пока не было; мосты Tor на настоящем телефоне ARM64; GlauxMail между двумя настоящими сетями.

[Как это работает](Documents/HOW_IT_WORKS_RU.md) · [Математика](Documents/MATHEMATICS_RU.md) · [RFC: доказательство истории, grin-rfcs #95](https://github.com/mimblewimble/grin-rfcs/pull/95) · [Приёмка и замеры 0.4.7A](Documents/archive/BOOTSTRAP-0.4.7A-ACCEPT.md) · [Проверка безопасности 0.5.2](Documents/RELEASE-0.5.2-SECURITY.md) · [Разбор безопасности 0.4.7A](Documents/archive/RELEASE-0.4.7A-SECURITY.md)

## Лицензия

Можно использовать, менять и распространять **с указанием автора (DanilaBear)**: собственный код GrinSight — [MIT](LICENSE); документация и схемы — [CC BY 4.0](LICENSE-DOCS.md); сторонние компоненты — под своими лицензиями, см. [NOTICE](NOTICE.md). В пакеты входит библиотека Slint под GPLv3, поэтому **пакеты целиком распространяются под GPL версии 3**; исходники доступны по тегу соответствующего выпуска.

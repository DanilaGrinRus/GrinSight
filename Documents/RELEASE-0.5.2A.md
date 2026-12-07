# GrinSight 0.5.2A

## What is new since 0.5.2

- **One main screen, Instrument.** The main screen is the Instrument design, in four tints; black and white is the default. The right block keeps the conversation alone: the exchange and the board open in windows of their own, from the buttons next to GlauxMail.
- **Incoming.** A block under the payments that is always there: three short rows (what waits for you first, then the payments of your contacts on their way), the whole list in a window, and one line when your listings have replies. The payments' column is a little wider, and the columns grow with the window up to a limit.
- **12, 18 or 24 words.** A wallet is made and restored with 12, 18 or 24 words.
- **Your contact on the board.** After a message key is made, the wallet asks whether to publish your contact; "Publish my contact" in My details asks the board first whether it is already there.
- **Keys and small things.** First steps after a new wallet; Ctrl+S sends, Ctrl+R receives, Esc closes; a double click on a contact opens the conversation; "Find coins" next to "Manage coins"; empty lists say what to do; small text is 12 px. "Always send by hand" moved from the main screen to Settings, Payments. Outgoing arrows are readable on the Emerald tint.

The chain, the keys, the delivery, the board and the exchange are those of 0.5.2; a profile of 0.5.2 opens as it was.

## Tested, and not

Tested: automated tests of the core, the chain process, delivery, the board and the exchange; 267 window tests and 363 layout tests; at build time the Windows and Linux (Debian 10) packages pass the wallet scenario, the macOS package is built and checked on Apple silicon; the APK signature is matched against earlier releases.

Not tested: Tor bridges on a real ARM64 phone; GlauxMail between two real networks; deposits and withdrawals on OrkoSwap with real funds in this build; no independent human cryptographic audit.

---

# GrinSight 0.5.2A (русский)

## Что нового с 0.5.2

- **Один главный экран — «Прибор».** Главный экран — дизайн «Прибор» в четырёх оттенках, по умолчанию чёрно-белый. В правом блоке осталась только переписка: биржа и доска открываются своими окнами кнопками рядом с GlauxMail.
- **«Входящие».** Постоянный блок под платежами: три короткие строки (сначала то, что ждёт вас, потом платежи контактов в пути), весь список отдельным окном и строка, когда на ваши объявления пришли ответы. Колонка платежей чуть шире, колонки растут вместе с окном до предела.
- **12, 18 или 24 слова.** Кошелёк создаётся и восстанавливается по 12, 18 или 24 словам.
- **Ваш контакт на доске.** После создания ключа сообщений кошелёк спрашивает, опубликовать ли ваш контакт; «Опубликовать мой контакт» в «Моих реквизитах» сначала спрашивает доску, нет ли его там уже.
- **Клавиши и мелочи.** Первые шаги после нового кошелька; Ctrl+S — отправить, Ctrl+R — получить, Esc — закрыть; двойной щелчок по контакту открывает переписку; «Найти монеты» рядом с «Управлением монетами»; пустые списки подсказывают, что сделать; мелкий текст — 12 px. «Всегда отправлять вручную» переехало с главного экрана в «Настройки», «Платежи». Исходящие стрелки читаются в оттенке «Изумруд».

Цепь, ключи, доставка, доска и биржа — те же, что в 0.5.2; профиль 0.5.2 открывается как был.

## Проверено и нет

Проверено: автоматические тесты ядра, процесса цепи, доставки, доски и биржи; 267 тестов окна и 363 теста раскладки; при сборке пакеты Windows и Linux (Debian 10) проходят сценарий кошелька, пакет macOS собирается и проверяется на Apple silicon; подпись APK сверяется с прежними выпусками.

Не проверено: мосты Tor на настоящем телефоне ARM64; GlauxMail между двумя настоящими сетями; пополнение и вывод на OrkoSwap с настоящими деньгами в этой сборке; независимого криптографического аудита человеком не было.

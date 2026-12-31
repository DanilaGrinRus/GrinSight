# Helping GrinSight · Как помочь

**Something does not work?** [Open an issue](https://github.com/DanilaGrinRus/GrinSight/issues/new/choose) in English or Russian. For a vulnerability use [a private report](https://github.com/DanilaGrinRus/GrinSight/security/policy).

**Что-то не работает?** [Откройте задачу](https://github.com/DanilaGrinRus/GrinSight/issues/new/choose) на русском или английском. Об уязвимости пишите [закрыто](https://github.com/DanilaGrinRus/GrinSight/security/policy).

## Code · Код

- The history holds the site's videos and is large. To get only what you need / История большая из-за видео сайта, так скачается только нужное:

  ```sh
  git clone --filter=blob:none https://github.com/DanilaGrinRus/GrinSight.git
  ```

- Where things are and how they are built / Где что лежит и как собирается: [Source/README.md](../Source/README.md).
- A new rule comes with a test that fails without it / Новое правило приходит с тестом, который без него падает.
- Test on Testnet only. No recovery words, keys or logs with them in the repository / Проверяйте только в Testnet. Никаких слов, ключей и журналов с ними в репозитории.
- For a large change open an issue first / Перед большой правкой сначала откройте задачу.

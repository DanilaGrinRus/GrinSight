## English

The network header-proof diagnostic (`HEADER_PROOF_HIST`) is deferred until the extension is adopted in Grin. Wallet synchronization already ran without these requests.

The wallet removes starting point import. Previously imported points and points without profile provenance are moved to `retired-points-v1` on upgrade. The wallet shows the archive path after the move. It starts from the embedded point, network genesis, or a point created by the same profile. Comparison points are available in Settings.

- Blocks spending a mining reward are applied only after its maturity is checked.
- Final payment signatures and invoice payments wait for the selected, verified chain tip.
- The wallet restarts archive collection and prefers other peers when the assembled outputs are inconsistent.
- GrinSight on Windows no longer requires Microsoft Visual C++ Redistributable.
- Following a reviewer’s finding, each sampled header and the header immediately before the checkpoint must commit to the same history as the proof (`prev_root`). Details shows a lower bound of “at least 80.95%”. [RFC review](https://github.com/mimblewimble/grin-rfcs/pull/95)

The seven packages are covered by the Ed25519-signed SHA-256 manifest. See SHA256SUMS.txt and SHA256SUMS.txt.sig in the release assets.

## Русский

Сетевая проба доказательств заголовков (`HEADER_PROOF_HIST`) убрана из поставки до принятия расширения в Grin. Кошелёк и прежде их не запрашивал.

Кошелёк закрывает импорт стартовых точек. При обновлении прежние точки из файлов и точки без отметки профиля переносятся в `retired-points-v1`. Путь виден после первого переноса. Старт возможен от встроенной точки, от первого блока сети или от точки, сделанной этим профилем. Сверка по точке сравнения доступна в настройках.

- Кошелёк применяет блок с расходом награды только после проверки её зрелости.
- Финальная подпись платежа и оплата счёта ждут выбранную проверенную вершину.
- Если состояние архива не сошлось при сборке, кошелёк начинает сбор заново и предпочитает других пиров.
- GrinSight на Windows больше не требует установки библиотек Microsoft Visual C++.
- По находке рецензента каждый заголовок выборки и заголовок перед точкой теперь должны подтверждать ту же историю, что и доказательство (сверка `prev_root`). В «Подробнее» видна нижняя оценка «не меньше 80,95 %». [Разбор RFC](https://github.com/mimblewimble/grin-rfcs/pull/95)

Все семь пакетов перечислены в манифесте SHA-256 с подписью Ed25519. Файлы SHA256SUMS.txt и SHA256SUMS.txt.sig приложены к выпуску.

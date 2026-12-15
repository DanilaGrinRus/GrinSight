# Grin v1.0.0 rewind samples

These are the three public, synthetic records from `GrinSight-v1-legacy-vectors.zip`, directory `history/`. The supplied generator used the Grin v1 key derivation and the original `grin_secp256k1zkp 0.7.4` library. The tests never regenerate the records. Each file holds a 33-byte commitment followed by a 675-byte Bulletproof. Positions, output features, block heights and headers come from the test harness. None of the records establishes inclusion in a mined chain.

| File | GRIN | SHA-256 |
| --- | ---: | --- |
| legacy.bin | 7 | `e130edd5e088a651c76c4a5769a7b437fc9dbc6c7ce176cb5ddf8f66bd9b4f70` |
| other.bin | 5 | `2d93f773a471e042c0349b405da8bafec56c5be965359caf514cba4ac3d3fbf0` |
| reward.bin | 60 | `c9b066de91e9432a3259d56f45aa8e78358e828d5341ab4cd179f96558ad8837` |

From `Source/paycore/wallet`, run `cargo test --locked --offline --release --test v1 -- --test-threads=1`. The `archive_handoff_` tests in the chain and bridge crates use the same reference wire bytes from `tests/support/v1_archive.rs`.

Все три записи синтетические. Используйте их только для автономных проверок. Команды тестов не подключаются к сети и не открывают пользовательский кошелёк. Для проверки сумм, зрелости, подписи и повторного открытия используется временный журнал в памяти.

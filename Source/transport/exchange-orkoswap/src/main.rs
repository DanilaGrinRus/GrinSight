#![forbid(unsafe_code)]

use fly_exchange_orkoswap::{Client, TorApi};
use fly_paycore_exchange_pipe::serve;
use std::{io, process::ExitCode, time::Duration};

fn main() -> ExitCode {
    if std::env::args_os().nth(1).is_some() {
        return ExitCode::from(2);
    }
    let outcome = serve(
        &mut io::stdin().lock(),
        &mut io::stdout().lock(),
        |config| {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(|_| "exchange runtime unavailable")?;
            let timeout = Duration::from_secs(u64::from(config.start_timeout_secs));
            let tor = runtime
                .block_on(fly_tor::SharedTor::bootstrap_through(
                    &config.data_dir,
                    timeout,
                    &config.tor_bridges,
                ))
                .map_err(|_| "Tor did not come up for OrkoSwap")?;
            Ok((runtime, Client::new(TorApi::new(tor))))
        },
        |(runtime, client), request| runtime.block_on(client.handle(request)),
    );
    if outcome.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    }
}

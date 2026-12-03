#![forbid(unsafe_code)]

use fly_exchange_orkoswap::{
    AccountCall, Api, Client, DirectApi, Endpoint, Failure, Reply, TorApi,
};
use fly_paycore_exchange_pipe::serve;
use std::{io, process::ExitCode, time::Duration};

/// The route the host chose at start-up. It does not change while the
/// helper runs: another route is another helper process.
enum Route {
    Tor(TorApi),
    Direct(DirectApi),
}

impl Api for Route {
    async fn fetch(&mut self, endpoint: Endpoint) -> Result<Reply, Failure> {
        match self {
            Self::Tor(api) => api.fetch(endpoint).await,
            Self::Direct(api) => api.fetch(endpoint).await,
        }
    }

    async fn account(&mut self, call: AccountCall<'_>) -> Result<Reply, Failure> {
        match self {
            Self::Tor(api) => api.account(call).await,
            Self::Direct(api) => api.account(call).await,
        }
    }
}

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
            if config.direct {
                let direct = DirectApi::new().map_err(|_| "TLS is unavailable for OrkoSwap")?;
                return Ok((runtime, Client::new(Route::Direct(direct))));
            }
            let timeout = Duration::from_secs(u64::from(config.start_timeout_secs));
            let tor = runtime
                .block_on(fly_tor::SharedTor::bootstrap_through(
                    &config.data_dir,
                    timeout,
                    &config.tor_bridges,
                ))
                .map_err(|_| "Tor did not come up for OrkoSwap")?;
            Ok((runtime, Client::new(Route::Tor(TorApi::new(tor)))))
        },
        |(runtime, client), request| runtime.block_on(client.handle(request)),
    );
    if outcome.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    }
}

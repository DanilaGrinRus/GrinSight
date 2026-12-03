//! Separate test executable. The production helper uses TorApi or DirectApi
//! and never a loopback address.
#![forbid(unsafe_code)]

use fly_exchange_orkoswap::{
    account_request, request, AccountCall, Api, Client, Endpoint, Failure, Reply,
};
use fly_paycore_exchange_pipe::serve;
use std::{io, net::Ipv4Addr, process::ExitCode, time::Duration};
use tokio::net::TcpStream;

struct Loopback(u16);

impl Api for Loopback {
    async fn fetch(&mut self, endpoint: Endpoint) -> Result<Reply, Failure> {
        tokio::time::timeout(Duration::from_secs(3), async {
            let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, self.0))
                .await
                .map_err(|_| Failure::Unavailable)?;
            request(stream, endpoint).await
        })
        .await
        .map_err(|_| Failure::Unavailable)?
    }

    async fn account(&mut self, call: AccountCall<'_>) -> Result<Reply, Failure> {
        tokio::time::timeout(Duration::from_secs(3), async {
            let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, self.0))
                .await
                .map_err(|_| Failure::Unavailable)?;
            account_request(stream, call).await
        })
        .await
        .map_err(|_| Failure::Unavailable)?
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
            let raw = std::fs::read_to_string(config.data_dir.join("fixture-port.txt"))
                .map_err(|_| "missing fixture port")?;
            let port = raw
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|&port| port != 0)
                .ok_or("invalid fixture port")?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| "fixture runtime unavailable")?;
            Ok((runtime, Client::new(Loopback(port))))
        },
        |(runtime, client), request| runtime.block_on(client.handle(request)),
    );
    if outcome.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    }
}

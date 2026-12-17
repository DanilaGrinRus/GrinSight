//! One client-only I2P router per unlocked GlauxMail instance.
//! Each instance owns its executor, private control channel and shutdown signal.
#![forbid(unsafe_code)]
mod reseed;
mod runtime;

use emissary_core::{router::Router as Engine, Config, Ntcp2Config, SamConfig};
use std::{
    io,
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::sync::{mpsc as inbox, oneshot};

#[derive(Clone)]
pub struct Channel(inbox::Sender<TcpStream>);

impl Channel {
    // The synchronous mail transport needs std sockets. Make a private pair
    // and check both ends BEFORE handing over any bytes, including HELLO.
    pub fn connect(&self) -> io::Result<TcpStream> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let client =
            TcpStream::connect_timeout(&listener.local_addr()?, Duration::from_millis(250))?;
        let (server, peer) = listener.accept()?;
        drop(listener);
        if peer != client.local_addr()? || server.local_addr()? != client.peer_addr()? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        client.set_nodelay(true)?;
        self.0
            .try_send(server)
            .map_err(|_| io::ErrorKind::NotConnected)?;
        Ok(client)
    }
}

pub struct Router {
    channel: Channel,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

impl Router {
    /// Called by the mail listener, never by the UI or the wallet pump.
    pub fn start(stopped: &AtomicBool) -> io::Result<Self> {
        if stopped.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let (tx, rx) = inbox::channel(16);
        let (stop, shutdown) = oneshot::channel();
        let (ready, wait) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("glaux-router".into())
            .stack_size(12 * 1024 * 1024)
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                runtime::INBOX.set(Some(rx));
                rt.block_on(async move {
                    tokio::select! {
                        biased;
                        _=shutdown=>{},
                        _=run(ready)=>{},
                    }
                });
                rt.shutdown_timeout(Duration::from_millis(200));
            })?;
        let router = Self {
            channel: Channel(tx),
            stop: Some(stop),
            worker: Some(worker),
        };
        while !stopped.load(Ordering::Acquire) {
            match wait.recv_timeout(Duration::from_millis(150)) {
                Ok(()) => return Ok(router),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return Err(io::ErrorKind::NotConnected.into()),
            }
        }
        Err(io::ErrorKind::Interrupted.into())
    }
    pub fn channel(&self) -> Channel {
        self.channel.clone()
    }
    pub fn running(&self) -> bool {
        !self.channel.0.is_closed()
    }
}

impl Drop for Router {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

async fn run(ready: mpsc::SyncSender<()>) {
    let routers = reseed::reseed().await;
    #[cfg(feature = "diagnostics")]
    eprintln!("I2P signed bootstrap entries={}", routers.len());
    if routers.is_empty() {
        return;
    }
    let config = Config {
        net_id: Some(2),
        allow_local: false,
        floodfill: false,
        insecure_tunnels: false,
        transit: None,
        routers,
        ntcp2: Some(Ntcp2Config {
            port: 0,
            ipv4: true,
            ipv6: false,
            ipv4_host: None,
            ipv6_host: None,
            publish: false,
            iv: rand::random(),
            key: rand::random(),
            ml_kem: None,
            disable_pq: false,
        }),
        samv3_config: Some(SamConfig {
            host: "127.0.0.1".into(),
            tcp_port: 0,
            udp_port: 0,
        }),
        refresh_interval: Some(10),
        ..Default::default()
    };
    let Ok((engine, mut events, _)) = Engine::<runtime::Runtime>::new(config, None, None).await
    else {
        return;
    };
    if ready.send(()).is_err() {
        return;
    }
    drop(ready);
    tokio::pin!(engine);
    let mut ticker = tokio::time::interval(Duration::from_secs(10));
    let mut disconnected = None;
    loop {
        tokio::select! {
            _ = &mut engine => return,
            _ = ticker.tick() => {}
        }
        while let Some(event) = events.router_status() {
            let emissary_core::events::Event::RouterStatus {
                transport,
                tunnel: _tunnel,
                ..
            } = event
            else {
                continue;
            };
            #[cfg(feature = "diagnostics")]
            eprintln!(
                "I2P connected={} tunnels={} failed={}",
                transport.num_connected_routers,
                _tunnel.num_tunnels_built,
                _tunnel.num_tunnel_build_failures
            );
            // Allow a short handover between Wi-Fi and mobile. A dead router
            // must not keep STREAM ACCEPT reporting ready indefinitely.
            if transport.num_connected_routers == 0 {
                let since = disconnected.get_or_insert_with(std::time::Instant::now);
                if since.elapsed() >= Duration::from_secs(90) {
                    return;
                }
            } else {
                disconnected = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emissary_core::runtime::TcpListener as _;
    use std::io::Write;
    #[test]
    fn cancellation_before_bootstrap_is_offline() {
        assert!(
            matches!(Router::start(&AtomicBool::new(true)),Err(err) if err.kind()==io::ErrorKind::Interrupted)
        );
    }
    #[tokio::test]
    async fn private_bridge_is_single_use_and_isolated() {
        let (tx, rx) = inbox::channel(1);
        runtime::INBOX.set(Some(rx));
        let address = (Ipv4Addr::LOCALHOST, 0).into();
        let mut server = runtime::TokioTcpListener::bind(address).await.unwrap();
        assert!(runtime::TokioTcpListener::bind(address).await.is_none());
        let channel = Channel(tx);
        let mut client = channel.connect().unwrap();
        assert!(channel.connect().is_err());
        let (mut socket, peer) = std::future::poll_fn(|cx| server.poll_accept(cx))
            .await
            .unwrap();
        assert_eq!(client.local_addr().unwrap(), peer);
        client.write_all(b"A").unwrap();
        let mut byte = [0u8];
        use emissary_core::runtime::AsyncRead;
        let n = std::future::poll_fn(|cx| std::pin::Pin::new(&mut socket).poll_read(cx, &mut byte))
            .await
            .unwrap();
        assert_eq!((n, byte), (1, [b'A']));
        drop(server);
        assert!(channel.connect().is_err());
    }
}

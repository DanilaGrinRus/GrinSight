//! An opt-in, test-only path for AutomatedTesting peers on the same emulator.
//! Both halves of each Tor stream must meet in this process. No external
//! client can choose a target. The address and the one-use tags stay in RAM.
use super::*;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

#[test]
#[ignore = "paired test streams for peer_catchup only"]
fn paired_streams() -> TestResult {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .checked()?;
    rt.block_on(run())
}

// Count bytes at delivery, even when the client closes with reads pending.
struct Meter<S> {
    inner: S,
    bytes: Arc<std::sync::atomic::AtomicU64>,
}
impl<S: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for Meter<S> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let old = buf.filled().len();
        let poll = std::pin::Pin::new(&mut self.inner).poll_read(cx, buf);
        self.bytes.fetch_add(
            buf.filled().len().saturating_sub(old) as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
        poll
    }
}
impl<S: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for Meter<S> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.inner).poll_write(cx, data)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

async fn run() -> TestResult {
    let targets: Vec<u16> = std::env::var("GS_LOCAL_PEERS")
        .checked()?
        .split(',')
        .map(|port| port.parse::<u16>())
        .collect::<Result<_, _>>()
        .checked()?;
    assert!((1..=16).contains(&targets.len()) && targets.iter().all(|p| *p >= 1024));
    let root = std::env::current_dir().checked()?.join("catchup-tor");
    std::fs::create_dir_all(&root).checked()?;
    let open = |name: &str| {
        let name = name.to_owned();
        let root = &root;
        async move {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).checked()?;
            // Keep the directory cache, never reuse introduction points whose
            // keys belonged to an earlier ephemeral service.
            let mut tag = [0u8; 8];
            getrandom::getrandom(&mut tag).checked()?;
            let state = dir.join(format!("run-{:016x}", u64::from_le_bytes(tag)));
            std::fs::create_dir(&state).checked()?;
            bring_up(&dir.join("cache"), &state, "").await.checked()
        }
    };
    let (server, client) = tokio::try_join!(open("service"), open("client"))?;
    eprintln!("Tor client and service bootstrapped");
    let mut seed = [0; 32];
    getrandom::getrandom(&mut seed).checked()?;
    let key = service_key(&seed);
    let host = tor_hscrypto::pk::HsId::from(tor_hscrypto::pk::HsIdKey::from(&key))
        .display_unredacted()
        .to_string();
    let nickname = tor_hsservice::HsNickname::new("catchup".into()).checked()?;
    let cfg = tor_hsservice::config::OnionServiceConfigBuilder::default()
        .nickname(nickname)
        .build()
        .checked()?;
    let (_service, requests) = server
        .launch_onion_service_with_hsid(cfg, key)
        .checked()?
        .checked()?;
    let mut incoming = Box::pin(tor_hsservice::handle_rend_requests(requests));
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    tokio::spawn(async move {
        let slots = Arc::new(Semaphore::new(16));
        while let Some(req) = incoming.next().await {
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                continue;
            };
            let tx = tx.clone();
            tokio::spawn(async move {
                let _permit = slot;
                let Ok(mut stream) = req
                    .accept(tor_cell::relaycell::msg::Connected::new_empty())
                    .await
                else {
                    return;
                };
                let mut id = [0; 32];
                if let Ok(Ok(_)) =
                    timeout(Duration::from_secs(12), stream.read_exact(&mut id)).await
                {
                    let _ = tx.try_send((id, stream));
                }
            });
        }
    });
    let mut local = Vec::new();
    let bytes = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(210))
        .checked()?;
    for port in targets {
        let (left, mut right) = loop {
            assert!(
                Instant::now() < deadline,
                "Tor peer pair timed out after {} streams",
                local.len()
            );
            let Ok(Ok(mut left)) =
                timeout(Duration::from_secs(35), client.connect((host.as_str(), 80))).await
            else {
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            };
            let mut tag = [0; 32];
            getrandom::getrandom(&mut tag).checked()?;
            if left.write_all(&tag).await.is_err() || left.flush().await.is_err() {
                continue;
            }
            if let Ok(Some((id, right))) = timeout(Duration::from_secs(12), rx.recv()).await {
                if tag == id {
                    break (left, right);
                }
            }
        };
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.checked()?;
        local.push(listener.local_addr().checked()?.port().to_string());
        let counted = bytes.clone();
        tokio::spawn(async move {
            if let Ok((mut a, _)) = listener.accept().await {
                if let Ok(mut b) = TcpStream::connect(("127.0.0.1", port)).await {
                    let _ = a.set_nodelay(true);
                    let _ = b.set_nodelay(true);
                    let mut left = Meter {
                        inner: left,
                        bytes: counted,
                    };
                    let _ = tokio::join!(
                        tokio::io::copy_bidirectional(&mut a, &mut left),
                        tokio::io::copy_bidirectional(&mut b, &mut right)
                    );
                }
            }
        });
    }
    println!("\nPAIRED {}", local.join(","));
    std::io::Write::flush(&mut std::io::stdout()).checked()?;
    let mut end = String::new();
    let _ = std::io::stdin().read_line(&mut end);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let delivered = bytes.load(std::sync::atomic::Ordering::Relaxed);
    eprintln!("Tor delivered bytes={delivered}");
    if let Ok(count) = std::env::var("GS_COUNT") {
        assert!(delivered >= count.parse::<u64>().checked()?.checked_mul(500).checked()?);
    }
    Ok(())
}

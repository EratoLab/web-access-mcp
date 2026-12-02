//! Per-session SOCKS5 listener. The browser supplies the original hostname and
//! the proxy connects directly to an address from the policy's checked lookup.
use super::OutboundPolicy;
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    thread,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    time::timeout,
};

pub(super) struct BrowserProxy {
    pub address: SocketAddr,
    _shutdown: oneshot::Sender<()>,
}

impl BrowserProxy {
    pub fn start(policy: OutboundPolicy) -> io::Result<Self> {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (shutdown, mut stopped) = oneshot::channel();
        thread::Builder::new()
            .name("browser-outbound".into())
            .spawn(move || {
                runtime
                    .block_on(async move {
                        let listener = TcpListener::from_std(listener)?;
                        let policy = Arc::new(policy);
                        let mut connections = tokio::task::JoinSet::new();
                        loop {
                            tokio::select! {
                                _ = &mut stopped => return Ok::<(), io::Error>(()),
                                Some(_) = connections.join_next() => {},
                                result = listener.accept(), if connections.len() < 128 => {
                                    let (client, _) = result?;
                                    connections.spawn(serve(client, policy.clone()));
                                }
                            }
                        }
                    })
                    .unwrap_or_else(|e| log::warn!("Browser proxy stopped: {e}"));
                runtime.shutdown_background();
            })?;
        Ok(Self {
            address,
            _shutdown: shutdown,
        })
    }
}

async fn serve(mut client: TcpStream, policy: Arc<OutboundPolicy>) -> io::Result<()> {
    let upstream = timeout(Duration::from_secs(30), connect(&mut client, policy)).await;
    let Ok(Ok(mut upstream)) = upstream else {
        client.write_all(&[5, 2, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Ok(());
    };
    client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
    Ok(())
}

async fn connect(client: &mut TcpStream, policy: Arc<OutboundPolicy>) -> io::Result<TcpStream> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid SOCKS5 request");
    if client.read_u8().await? != 5 {
        return Err(invalid());
    }
    let mut methods = vec![0; usize::from(client.read_u8().await?)];
    client.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        client.write_all(&[5, 255]).await?;
        return Err(invalid());
    }
    client.write_all(&[5, 0]).await?;
    let mut command = [0; 3];
    client.read_exact(&mut command).await?;
    if command != [5, 1, 0] {
        return Err(invalid());
    }
    let host = match client.read_u8().await? {
        1 => Ipv4Addr::from(client.read_u32().await?).to_string(),
        3 => {
            let mut name = vec![0; usize::from(client.read_u8().await?)];
            client.read_exact(&mut name).await?;
            String::from_utf8(name).map_err(|_| invalid())?
        }
        4 => format!("[{}]", Ipv6Addr::from(client.read_u128().await?)),
        _ => return Err(invalid()),
    };
    let port = client.read_u16().await?;
    let addresses = tokio::task::spawn_blocking(move || policy.resolve(&host, port)).await??;
    TcpStream::connect(addresses.as_slice()).await
}

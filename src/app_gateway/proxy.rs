//! A single event-driven thread serves all app sockets. Request/response bodies
//! stream with backpressure; idle listeners do not poll or launch processes.
use super::{
    AppName,
    routes::{Route, Routes, Target, cancelled},
};
use http_body_util::{BodyExt, Full, combinators::UnsyncBoxBody};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{self, HeaderMap, HeaderValue},
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    convert::Infallible,
    io,
    net::{IpAddr, TcpListener},
    sync::Arc,
    thread,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    task::JoinSet,
    time::timeout,
};

struct Driver(tokio::task::JoinHandle<()>);
impl Drop for Driver {
    fn drop(&mut self) {
        self.0.abort();
    }
}
struct DrivenBody {
    body: Incoming,
    _driver: Driver,
}
impl hyper::body::Body for DrivenBody {
    type Data = Bytes;
    type Error = hyper::Error;
    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, hyper::Error>>> {
        std::pin::Pin::new(&mut self.body).poll_frame(cx)
    }
    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}

type Body = UnsyncBoxBody<Bytes, hyper::Error>;
const HANDSHAKE: Duration = Duration::from_secs(10);
const CONNECT: Duration = Duration::from_secs(5);
const RESPONSE: Duration = Duration::from_secs(60);
const MAX_CONNECTIONS: usize = 256;

pub struct Listener {
    pub socket: TcpListener,
    pub tls: bool,
}
pub struct Gateway {
    stop: watch::Sender<bool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Gateway {
    /// Listeners come from the one-shot socket helper on macOS/Unix. Tests use
    /// ephemeral loopback ports; this never chooses or binds a fallback port.
    pub fn start(listeners: Vec<Listener>, routes: Routes) -> io::Result<Self> {
        Self::start_task(listeners, routes, std::future::pending())
    }

    /// Reuse Studio's certificate worker across engine changes and retries,
    /// including when the OS has an outstanding credential-store prompt.
    #[cfg(unix)]
    pub fn start_local_with_signer(
        listeners: Vec<Listener>,
        client: super::engine::Client,
        signer: super::certificates::Signer,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<(Self, super::session::Session)> {
        Self::start_with_machines(
            listeners,
            Some(client),
            signer,
            super::machines::Feed::default(),
            wake,
        )
        .map(|(gateway, session, _)| (gateway, session))
    }

    /// Machine and container routes share one gateway while their lifecycles
    /// remain independent. Cloud apps do not require a local container engine.
    #[cfg(unix)]
    pub fn start_with_machines(
        listeners: Vec<Listener>,
        client: Option<super::engine::Client>,
        signer: super::certificates::Signer,
        machines: super::machines::Feed,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<(Self, super::session::Session, super::machines::Session)> {
        let routes = Routes::default();
        let wake = Arc::new(wake);
        let notify = wake.clone();
        let (session, discovery) =
            super::session::create_dynamic(client, signer.clone(), routes.clone(), move || {
                notify()
            });
        let (machines, publish) =
            super::machines::create(machines, signer, routes.clone(), move || wake());
        Self::start_task(listeners, routes, async move {
            tokio::join!(discovery, publish);
        })
        .map(|gateway| (gateway, session, machines))
    }

    fn start_task(
        listeners: Vec<Listener>,
        routes: Routes,
        work: impl Future<Output = ()> + Send + 'static,
    ) -> io::Result<Self> {
        if listeners.is_empty() || listeners.len() > 4 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        for listener in &listeners {
            if !listener.socket.local_addr()?.ip().is_loopback() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            listener.socket.set_nonblocking(true)?;
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (stop, signal) = watch::channel(false);
        let worker = thread::Builder::new()
            .name("studio-apps".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let limit = Arc::new(Semaphore::new(MAX_CONNECTIONS));
                    let mut tasks = JoinSet::new();
                    tasks.spawn(work);
                    for listener in listeners {
                        let Ok(socket) = tokio::net::TcpListener::from_std(listener.socket) else {
                            return;
                        };
                        tasks.spawn(accept(socket, listener.tls, routes.clone(), limit.clone()));
                    }
                    tokio::select! {
                        _ = cancelled(signal) => {},
                        _ = tasks.join_next() => {},
                    }
                    tasks.abort_all();
                    while tasks.join_next().await.is_some() {}
                });
                // Dropping this runtime closes accepted streams and upgrade tasks.
            })?;
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}
impl Drop for Gateway {
    fn drop(&mut self) {
        self.stop.send_replace(true);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

async fn accept(
    listener: tokio::net::TcpListener,
    tls: bool,
    routes: Routes,
    limit: Arc<Semaphore>,
) {
    let Ok(local) = listener.local_addr() else {
        return;
    };
    loop {
        let Ok(permit) = limit.clone().acquire_owned().await else {
            return;
        };
        let Ok((stream, peer)) = listener.accept().await else {
            return;
        };
        if !peer.ip().is_loopback() {
            continue;
        }
        let _ = stream.set_nodelay(true);
        let routes = routes.clone();
        tokio::spawn(async move {
            let permit = Arc::new(permit);
            if tls {
                let handshake = async {
                    let start = tokio_rustls::LazyConfigAcceptor::new(
                        rustls::server::Acceptor::default(),
                        stream,
                    )
                    .await
                    .ok()?;
                    let name = AppName::parse(start.client_hello().server_name()?).ok()?;
                    let route = routes.get(&name)?;
                    let stream = start.into_stream(route.tls.clone()).await.ok()?;
                    Some((stream, route))
                };
                if let Ok(Some((stream, route))) = timeout(HANDSHAKE, handshake).await {
                    tokio::select! {
                        _ = route.disconnected() => {},
                        _ = serve(stream, Some(route.clone()), routes, local.port(), peer.ip(), permit) => {},
                    }
                }
            } else {
                serve(stream, None, routes, local.port(), peer.ip(), permit).await;
            }
        });
    }
}

async fn serve<I>(
    stream: I,
    pinned: Option<Arc<Route>>,
    routes: Routes,
    port: u16,
    peer: IpAddr,
    permit: Arc<OwnedSemaphorePermit>,
) where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let service = hyper::service::service_fn(move |request| {
        let pinned = pinned.clone();
        let routes = routes.clone();
        let permit = permit.clone();
        async move { Ok::<_, Infallible>(forward(request, pinned, routes, port, peer, permit).await) }
    });
    let _ = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HANDSHAKE)
        .max_header_size(32 * 1024)
        .max_buf_size(64 * 1024)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await;
}

fn response(status: StatusCode, text: &'static str) -> Response<Body> {
    let mut response = Response::new(
        Full::new(Bytes::from_static(text.as_bytes()))
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn request_name(request: &Request<Incoming>, port: u16) -> Option<AppName> {
    // This is a reverse proxy, never a CONNECT or absolute-URI forward proxy.
    if request.method() == Method::CONNECT
        || request.uri().scheme().is_some()
        || request.uri().authority().is_some()
        || !request.uri().path().starts_with('/')
    {
        return None;
    }
    let mut hosts = request.headers().get_all(header::HOST).iter();
    let host = hosts.next()?.to_str().ok()?;
    if hosts.next().is_some() {
        return None;
    }
    let authority: hyper::http::uri::Authority = host.parse().ok()?;
    if authority.port().is_some() && authority.port_u16() != Some(port) {
        return None;
    }
    AppName::parse(authority.host()).ok()
}

fn token(headers: &HeaderMap, name: header::HeaderName, wanted: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .any(|s| s.trim().eq_ignore_ascii_case(wanted))
}

fn clean_hop_headers(headers: &mut HeaderMap) {
    let names: Vec<_> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .filter_map(|s| header::HeaderName::from_bytes(s.trim().as_bytes()).ok())
        .collect();
    for name in names {
        headers.remove(name);
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "proxy-connection",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(name);
    }
}

async fn forward(
    mut request: Request<Incoming>,
    pinned: Option<Arc<Route>>,
    routes: Routes,
    port: u16,
    peer: IpAddr,
    permit: Arc<OwnedSemaphorePermit>,
) -> Response<Body> {
    let Some(name) = request_name(&request, port) else {
        return response(StatusCode::BAD_REQUEST, "Use this app's local URL.\n");
    };
    let https = pinned.is_some();
    let route = if let Some(route) = pinned {
        if route.name != name {
            return response(
                StatusCode::MISDIRECTED_REQUEST,
                "The app name does not match this connection.\n",
            );
        }
        route
    } else {
        let Some(route) = routes.get(&name) else {
            return response(
                StatusCode::NOT_FOUND,
                "This app is not running in Studio.\n",
            );
        };
        route
    };
    let websocket = request.method() == Method::GET
        && token(request.headers(), header::CONNECTION, "upgrade")
        && token(request.headers(), header::UPGRADE, "websocket");
    let downstream_upgrade = websocket.then(|| hyper::upgrade::on(&mut request));
    // Save the validated authority before removing client-selected hop headers.
    let host = request.headers()[header::HOST].clone();
    clean_hop_headers(request.headers_mut());
    let headers = request.headers_mut();
    headers.remove("forwarded");
    headers.remove("x-forwarded-port");
    headers.insert(header::HOST, host.clone());
    headers.insert("x-forwarded-host", host);
    headers.insert(
        "x-forwarded-proto",
        HeaderValue::from_static(if https { "https" } else { "http" }),
    );
    headers.insert(
        "x-forwarded-for",
        peer.to_string().parse().expect("IP address header"),
    );
    if websocket {
        headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    }
    let operation = async {
        let stream = timeout(CONNECT, connect(&route.target))
            .await
            .map_err(|_| ())?
            .map_err(|_| ())?;
        let (mut sender, connection) = hyper::client::conn::http1::Builder::new()
            .max_buf_size(64 * 1024)
            .handshake(TokioIo::new(stream))
            .await
            .map_err(|_| ())?;
        let signal = route.disconnected();
        let driver = Driver(tokio::spawn(async move {
            tokio::select! { _ = signal => {}, _ = connection.with_upgrades() => {} }
        }));
        let mut upstream = timeout(RESPONSE, sender.send_request(request))
            .await
            .map_err(|_| ())?
            .map_err(|_| ())?;
        if upstream.status() == StatusCode::SWITCHING_PROTOCOLS {
            if !websocket
                || !token(upstream.headers(), header::UPGRADE, "websocket")
                || !token(upstream.headers(), header::CONNECTION, "upgrade")
            {
                return Err(());
            }
            let upstream_upgrade = hyper::upgrade::on(&mut upstream);
            let downstream_upgrade = downstream_upgrade.ok_or(())?;
            let signal = route.disconnected();
            tokio::spawn(async move {
                // Retain the connection quota through the entire WebSocket.
                let _permit = permit;
                let _driver = driver;
                let relay = async {
                    let (Ok(downstream), Ok(upstream)) =
                        tokio::join!(downstream_upgrade, upstream_upgrade)
                    else {
                        return;
                    };
                    let _ = tokio::io::copy_bidirectional(
                        &mut TokioIo::new(downstream),
                        &mut TokioIo::new(upstream),
                    )
                    .await;
                };
                tokio::select! { _ = signal => {}, _ = relay => {} }
            });
            clean_hop_headers(upstream.headers_mut());
            upstream
                .headers_mut()
                .insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
            upstream
                .headers_mut()
                .insert(header::UPGRADE, HeaderValue::from_static("websocket"));
            Ok(upstream.map(BodyExt::boxed_unsync))
        } else {
            clean_hop_headers(upstream.headers_mut());
            Ok(upstream.map(|body| {
                DrivenBody {
                    body,
                    _driver: driver,
                }
                .boxed_unsync()
            }))
        }
    };
    tokio::select! {
        biased;
        _ = route.disconnected() => response(StatusCode::SERVICE_UNAVAILABLE, "This app has stopped or changed.\n"),
        result = operation => result.unwrap_or_else(|()| response(StatusCode::BAD_GATEWAY, "Studio could not reach this app.\n")),
    }
}

pub(crate) trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}
pub(crate) async fn connect(target: &Target) -> io::Result<Box<dyn Stream>> {
    match target {
        Target::Loopback(address) => {
            let stream = tokio::net::TcpStream::connect(address).await?;
            stream.set_nodelay(true)?;
            Ok(Box::new(stream))
        }
        Target::Machine(target) => target
            .connect()
            .await
            .map(|stream| Box::new(stream) as Box<dyn Stream>)
            .map_err(io::Error::other),
        #[cfg(unix)]
        Target::Container {
            socket,
            id,
            started_at,
            port,
        } => {
            super::engine::Client::new(socket.clone())?
                .connect(id, started_at, *port)
                .await
        }
    }
}

#[cfg(test)]
mod tests;

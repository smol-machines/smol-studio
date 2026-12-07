use super::*;
use crate::app_gateway::{
    certificates::{Authority, Error, SecretStore},
    routes::Registration,
};
use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn named_https_uses_the_sdk_cloud_transport_without_changing_the_app_host() {
    use futures_util::{SinkExt, StreamExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(socket).await.unwrap();
        let mut request = Vec::new();
        while let Some(message) = socket.next().await {
            if let tokio_tungstenite::tungstenite::Message::Binary(data) = message.unwrap() {
                request.extend_from_slice(&data);
                if request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                    break;
                }
            }
        }
        let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
        assert!(request.contains(&format!("host: {NAME}\r\n")));
        assert!(request.contains("x-forwarded-proto: https\r\n"));
        socket
            .send(tokio_tungstenite::tungstenite::Message::Binary(
                b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\ncloud"
                    .to_vec()
                    .into(),
            ))
            .await
            .unwrap();
        let _ = socket.next().await;
    });
    let target = tokio::task::spawn_blocking(move || {
        let client = smol_cloud::blocking::Client::new(smol_cloud::Credentials::new(
            format!("http://{address}"),
            "owned-gateway-test-token",
        ))
        .unwrap()
        .with_tenant("owned-account")
        .unwrap();
        smolmachines::TunnelTarget::cloud(&client, "owned-machine", 8080).unwrap()
    })
    .await
    .unwrap();
    let (destination, lease) = crate::app_gateway::machines::Destination::new(target);
    let (fixture, container, mut machines, feed) = Fixture::machines(destination);
    timeout(Duration::from_secs(2), async {
        while machines.state().apps.is_empty() {
            assert!(machines.changed().await);
        }
    })
    .await
    .unwrap();
    assert_eq!(
        feed.ready_url("http://saved.localhost:1234/"),
        Some(format!("https://{NAME}/"))
    );
    // A broken or absent local container engine must not interrupt cloud apps.
    let private = tempfile::tempdir().unwrap();
    container.select(Some(
        crate::app_gateway::engine::Client::new(private.path().join("missing.sock")).unwrap(),
    ));
    let (mut client, driver) = fixture.client(true).await;
    assert_eq!(
        bytes(send(&mut client, request("/", "")).await).await,
        "cloud"
    );
    drop(lease);
    assert!(feed.ready_url("http://saved.localhost:1234/").is_none());
    // Retain the browser connection so only lease revocation can close the
    // upstream. Closing the test client first would hide a cancellation bug.
    timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    drop(client);
    drop(driver);
}

#[derive(Clone, Default)]
struct Memory(Arc<Mutex<Option<Zeroizing<Vec<u8>>>>>);
impl SecretStore for Memory {
    fn load(&self) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&self, bytes: &[u8]) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(Zeroizing::new(bytes.to_vec()));
        Ok(())
    }
}
const NAME: &str = "web.project.smol.localhost";

struct Fixture {
    authority: Authority<Memory>,
    routes: Routes,
    gateway: Option<Gateway>,
    http: std::net::SocketAddr,
    https: std::net::SocketAddr,
}
impl Fixture {
    #[cfg(unix)]
    fn machines(
        destination: Arc<crate::app_gateway::machines::Destination>,
    ) -> (
        Self,
        crate::app_gateway::session::Session,
        crate::app_gateway::machines::Session,
        crate::app_gateway::machines::Feed,
    ) {
        use crate::app_gateway::machines::{App, Feed};
        let feed = Feed::default();
        feed.publish(vec![App {
            name: AppName::parse(NAME).unwrap(),
            resource: crate::app_routes::Resource::Cloud {
                endpoint: "https://owned.test".into(),
                account: "owned".into(),
                id: "machine".into(),
            },
            guest: 8080,
            destination,
            legacy_url: "http://saved.localhost:1234/".into(),
        }]);
        let (fixture, container, machines) = Self::machine_feed(feed.clone());
        (fixture, container, machines, feed)
    }
    #[cfg(unix)]
    fn machine_feed(
        feed: crate::app_gateway::machines::Feed,
    ) -> (
        Self,
        crate::app_gateway::session::Session,
        crate::app_gateway::machines::Session,
    ) {
        use crate::app_gateway::certificates::Signer;
        let store = Memory::default();
        let authority = Authority::open(store.clone()).unwrap();
        let plain = TcpListener::bind("127.0.0.1:0").unwrap();
        let secure = TcpListener::bind("127.0.0.1:0").unwrap();
        let http = plain.local_addr().unwrap();
        let https = secure.local_addr().unwrap();
        let (gateway, container, machines) = Gateway::start_with_machines(
            vec![
                Listener {
                    socket: plain,
                    tls: false,
                },
                Listener {
                    socket: secure,
                    tls: true,
                },
            ],
            None,
            Signer::new(Authority::open(store).unwrap()).unwrap(),
            feed.clone(),
            || {},
        )
        .unwrap();
        (
            Self {
                authority,
                routes: Routes::default(),
                gateway: Some(gateway),
                http,
                https,
            },
            container,
            machines,
        )
    }
    fn new(target: Target) -> Self {
        let authority = Authority::open(Memory::default()).unwrap();
        let routes = Routes::default();
        let name = AppName::parse(NAME).unwrap();
        routes
            .replace(vec![Registration {
                certificate: authority.issue(&name).unwrap(),
                name,
                owner: "container-a:start-1".into(),
                target,
            }])
            .unwrap();
        let plain = TcpListener::bind("127.0.0.1:0").unwrap();
        let secure = TcpListener::bind("127.0.0.1:0").unwrap();
        let http = plain.local_addr().unwrap();
        let https = secure.local_addr().unwrap();
        let gateway = Some(
            Gateway::start(
                vec![
                    Listener {
                        socket: plain,
                        tls: false,
                    },
                    Listener {
                        socket: secure,
                        tls: true,
                    },
                ],
                routes.clone(),
            )
            .unwrap(),
        );
        Self {
            authority,
            routes,
            gateway,
            http,
            https,
        }
    }
    async fn stream(&self, tls: bool, name: &str) -> io::Result<Box<dyn Stream>> {
        let stream =
            tokio::net::TcpStream::connect(if tls { self.https } else { self.http }).await?;
        if !tls {
            return Ok(Box::new(stream));
        }
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(rustls::pki_types::CertificateDer::from(
                self.authority.certificate_der().to_vec(),
            ))
            .unwrap();
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
        let stream = timeout(
            Duration::from_secs(2),
            connector.connect(name.to_owned().try_into().unwrap(), stream),
        )
        .await??;
        Ok(Box::new(stream))
    }
    async fn client(
        &self,
        tls: bool,
    ) -> (hyper::client::conn::http1::SendRequest<Full<Bytes>>, Driver) {
        self.client_named(tls, NAME).await
    }
    async fn client_named(
        &self,
        tls: bool,
        name: &str,
    ) -> (hyper::client::conn::http1::SendRequest<Full<Bytes>>, Driver) {
        let (sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(
            self.stream(tls, name).await.unwrap(),
        ))
        .await
        .unwrap();
        let driver = Driver(tokio::spawn(async move {
            let _ = connection.with_upgrades().await;
        }));
        (sender, driver)
    }
}

#[tokio::test(flavor = "current_thread")]
async fn independent_sources_preserve_https_connections_and_revoke_only_their_own_workloads() {
    const MACHINE: &str = "worker-8080.machine.smol.localhost";
    let (address, _backend, _) = backend().await;
    let fixture = Fixture::new(Target::Loopback(address));
    let machines = fixture.routes.machines();
    let name = AppName::parse(MACHINE).unwrap();
    let certificate = fixture.authority.issue(&name).unwrap();
    let registration = |owner: &str| Registration {
        name: name.clone(),
        certificate: certificate.clone(),
        owner: owner.into(),
        target: Target::Loopback(address),
    };
    machines
        .replace(vec![registration("local:worker:1")])
        .unwrap();
    let machine_request = || {
        Request::builder()
            .uri("/echo")
            .header(header::HOST, MACHINE)
            .body(Full::new(Bytes::from_static(b"machine")))
            .unwrap()
    };
    let (mut machine, _machine_driver) = fixture.client_named(true, MACHINE).await;
    let (mut container, _container_driver) = fixture.client(true).await;
    assert_eq!(
        bytes(send(&mut machine, machine_request()).await).await,
        "machine"
    );
    assert_eq!(
        bytes(send(&mut container, request("/echo", "container")).await).await,
        "container"
    );

    // A machine transfer revokes its old connection without touching Docker.
    machines
        .replace(vec![registration("cloud:account:worker:1")])
        .unwrap();
    let old = timeout(
        Duration::from_secs(2),
        machine.send_request(machine_request()),
    )
    .await
    .unwrap();
    assert!(old.is_err() || old.unwrap().status() == StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        bytes(send(&mut container, request("/echo", "still local")).await).await,
        "still local"
    );
    let (mut moved, _moved_driver) = fixture.client_named(true, MACHINE).await;
    assert_eq!(
        bytes(send(&mut moved, machine_request()).await).await,
        "machine"
    );

    // Losing the Docker endpoint must leave the cloud app's existing TLS
    // connection usable; no reconnect or certificate request is required.
    fixture.routes.clear();
    assert_eq!(
        bytes(send(&mut moved, machine_request()).await).await,
        "machine"
    );
    let old = timeout(
        Duration::from_secs(2),
        container.send_request(request("/", "")),
    )
    .await
    .unwrap();
    assert!(old.is_err() || old.unwrap().status() == StatusCode::SERVICE_UNAVAILABLE);
    machines.clear();
    let old = timeout(
        Duration::from_secs(2),
        moved.send_request(machine_request()),
    )
    .await
    .unwrap();
    assert!(old.is_err() || old.unwrap().status() == StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test(flavor = "current_thread")]
async fn a_source_cannot_take_another_sources_address_or_revoke_it_with_a_failed_update() {
    let (address, _backend, _) = backend().await;
    let fixture = Fixture::new(Target::Loopback(address));
    let machines = fixture.routes.machines();
    let name = AppName::parse(NAME).unwrap();
    let (mut container, _driver) = fixture.client(true).await;
    assert_eq!(
        bytes(send(&mut container, request("/echo", "before")).await).await,
        "before"
    );
    assert!(
        machines
            .replace(vec![Registration {
                certificate: fixture.authority.issue(&name).unwrap(),
                name,
                owner: "cloud:attempted-collision".into(),
                target: Target::Loopback(address),
            }])
            .is_err()
    );
    machines.clear();
    assert_eq!(
        bytes(send(&mut container, request("/echo", "after")).await).await,
        "after"
    );
}

fn request(path: &str, bytes: impl Into<Bytes>) -> Request<Full<Bytes>> {
    Request::builder()
        .uri(path)
        .header(header::HOST, NAME)
        .body(Full::new(bytes.into()))
        .unwrap()
}
async fn send(
    sender: &mut hyper::client::conn::http1::SendRequest<Full<Bytes>>,
    request: Request<Full<Bytes>>,
) -> Response<Incoming> {
    timeout(Duration::from_secs(3), sender.send_request(request))
        .await
        .unwrap()
        .unwrap()
}
async fn bytes(response: Response<Incoming>) -> Bytes {
    timeout(Duration::from_secs(3), response.into_body().collect())
        .await
        .unwrap()
        .unwrap()
        .to_bytes()
}

async fn backend() -> (
    std::net::SocketAddr,
    Driver,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = requests.clone();
    let driver = Driver(tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let count = count.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |mut req: Request<Incoming>| {
                    count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    async move {
                        let res = match req.uri().path() {
                            "/echo" => Response::new(req.into_body().boxed_unsync()),
                            "/ws" => {
                                let upgrade = hyper::upgrade::on(&mut req);
                                tokio::spawn(async move {
                                    let mut io = TokioIo::new(upgrade.await.unwrap());
                                    let mut buffer = [0; 4096];
                                    while let Ok(n) = io.read(&mut buffer).await {
                                        if n == 0 || io.write_all(&buffer[..n]).await.is_err() {
                                            break;
                                        }
                                    }
                                });
                                let mut res = response(StatusCode::SWITCHING_PROTOCOLS, "");
                                res.headers_mut().insert(
                                    header::CONNECTION,
                                    HeaderValue::from_static("upgrade"),
                                );
                                res.headers_mut()
                                    .insert(header::UPGRADE, HeaderValue::from_static("websocket"));
                                res.headers_mut().insert(
                                    "sec-websocket-accept",
                                    HeaderValue::from_static("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
                                );
                                res
                            }
                            _ => {
                                let headers: std::collections::BTreeMap<_, _> = req
                                    .headers()
                                    .iter()
                                    .map(|(k, v)| (k.as_str(), v.to_str().unwrap()))
                                    .collect();
                                Response::new(
                                    Full::new(Bytes::from(serde_json::to_vec(&headers).unwrap()))
                                        .map_err(|n| match n {})
                                        .boxed_unsync(),
                                )
                            }
                        };
                        Ok::<_, Infallible>(res)
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .with_upgrades()
                    .await;
            });
        }
    }));
    (address, driver, requests)
}

#[tokio::test(flavor = "current_thread")]
async fn http_and_trusted_https_stream_uploads_and_replace_untrusted_forwarding_headers() {
    let (address, _backend, _) = backend().await;
    let fixture = Fixture::new(Target::Loopback(address));
    for tls in [false, true] {
        let (mut client, _driver) = fixture.client(tls).await;
        let mut req = request("/headers?query=kept", "");
        for (key, value) in [
            ("forwarded", "host=evil.test"),
            ("x-forwarded-proto", "evil"),
            ("x-forwarded-for", "1.2.3.4"),
            ("x-forwarded-host", "evil.test"),
            ("connection", "x-secret-hop"),
            ("x-secret-hop", "remove"),
            ("cookie", "session=keep"),
        ] {
            req.headers_mut().insert(
                header::HeaderName::from_static(key),
                HeaderValue::from_static(value),
            );
        }
        let res = send(&mut client, req).await;
        assert_eq!(res.status(), StatusCode::OK);
        let received: serde_json::Value = serde_json::from_slice(&bytes(res).await).unwrap();
        assert_eq!(received["host"], NAME);
        assert_eq!(received["x-forwarded-host"], NAME);
        assert_eq!(
            received["x-forwarded-proto"],
            if tls { "https" } else { "http" }
        );
        assert_eq!(received["x-forwarded-for"], "127.0.0.1");
        assert_eq!(received["cookie"], "session=keep");
        assert!(received.get("forwarded").is_none());
        assert!(received.get("x-secret-hop").is_none());
        let payload = vec![0x52; 2 * 1024 * 1024];
        let mut upload = request("/echo", payload.clone());
        *upload.method_mut() = Method::POST;
        assert_eq!(bytes(send(&mut client, upload).await).await, payload);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn unknown_sni_and_mismatched_hosts_never_reach_a_workload() {
    let (address, _backend, count) = backend().await;
    let fixture = Fixture::new(Target::Loopback(address));
    assert!(
        fixture
            .stream(true, "unknown.smol.localhost")
            .await
            .is_err()
    );
    for tls in [false, true] {
        let (mut client, _driver) = fixture.client(tls).await;
        for (host, expected) in [
            ("outside.example", StatusCode::BAD_REQUEST),
            (
                "unknown.smol.localhost",
                if tls {
                    StatusCode::MISDIRECTED_REQUEST
                } else {
                    StatusCode::NOT_FOUND
                },
            ),
            ("web.project.smol.localhost:1", StatusCode::BAD_REQUEST),
        ] {
            let mut req = request("/", "");
            req.headers_mut()
                .insert(header::HOST, host.parse().unwrap());
            let res = send(&mut client, req).await;
            assert_eq!(res.status(), expected);
            let _ = bytes(res).await;
        }
        let res = send(&mut client, request("http://outside.example/", "")).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    }
    assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn websocket_frames_pass_both_directions_and_revocation_disconnects_them() {
    let (address, _backend, _) = backend().await;
    let fixture = Fixture::new(Target::Loopback(address));
    let (mut client, _driver) = fixture.client(true).await;
    let mut req = request("/ws", "");
    for (key, value) in [
        ("connection", "upgrade"),
        ("upgrade", "websocket"),
        ("sec-websocket-version", "13"),
        ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
    ] {
        req.headers_mut().insert(
            header::HeaderName::from_static(key),
            HeaderValue::from_static(value),
        );
    }
    let mut res = send(&mut client, req).await;
    assert_eq!(res.status(), StatusCode::SWITCHING_PROTOCOLS);
    assert_eq!(
        res.headers()["sec-websocket-accept"],
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
    let mut stream = TokioIo::new(
        timeout(Duration::from_secs(2), hyper::upgrade::on(&mut res))
            .await
            .unwrap()
            .unwrap(),
    );
    // A masked RFC6455 text frame; this proxy must relay bytes, not interpret them.
    let frame = [
        0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58,
    ];
    stream.write_all(&frame).await.unwrap();
    let mut received = [0; 11];
    timeout(Duration::from_secs(2), stream.read_exact(&mut received))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(received, frame);
    fixture.routes.clear();
    let read = timeout(Duration::from_secs(2), stream.read(&mut received))
        .await
        .unwrap();
    assert!(matches!(read, Ok(0) | Err(_)));
}

#[tokio::test(flavor = "current_thread")]
async fn route_replacement_revokes_old_tls_connections_and_gateway_shutdown_releases_sockets() {
    let (address, _backend, count) = backend().await;
    let mut fixture = Fixture::new(Target::Loopback(address));
    let (mut client, _driver) = fixture.client(true).await;
    assert_eq!(
        send(&mut client, request("/", "")).await.status(),
        StatusCode::OK
    );
    let name = AppName::parse(NAME).unwrap();
    fixture
        .routes
        .replace(vec![Registration {
            certificate: fixture.authority.issue(&name).unwrap(),
            name,
            owner: "container-b:start-1".into(),
            target: Target::Loopback(address),
        }])
        .unwrap();
    let res = timeout(
        Duration::from_secs(2),
        client.send_request(request("/", "")),
    )
    .await
    .unwrap();
    assert!(res.is_err() || res.unwrap().status() == StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 1);
    let (mut new_client, _new_driver) = fixture.client(true).await;
    assert_eq!(
        send(&mut new_client, request("/", "")).await.status(),
        StatusCode::OK
    );
    drop(fixture.gateway.take());
    assert!(released(fixture.https).await);
    assert!(released(fixture.http).await);
}

/// A process another test is spawning can hold a copy of the closed listener until it execs.
async fn released(address: std::net::SocketAddr) -> bool {
    for _ in 0..200 {
        if tokio::net::TcpStream::connect(address).await.is_err() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

#[tokio::test(flavor = "current_thread")]
async fn invalid_snapshot_preserves_existing_routes_and_failed_inventory_withdraws_them() {
    let (address, _backend, count) = backend().await;
    let fixture = Fixture::new(Target::Loopback(address));
    let name = AppName::parse(NAME).unwrap();
    assert!(
        fixture
            .routes
            .replace(vec![Registration {
                certificate: fixture.authority.issue(&name).unwrap(),
                name,
                owner: "bad".into(),
                target: Target::Loopback("8.8.8.8:80".parse().unwrap())
            }])
            .is_err()
    );
    let (mut client, _driver) = fixture.client(false).await;
    assert_eq!(
        send(&mut client, request("/", "")).await.status(),
        StatusCode::OK
    );
    fixture.routes.clear();
    assert_eq!(
        send(&mut client, request("/", "")).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn container_app_uses_private_engine_upgrade_without_publishing_a_host_port() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("engine.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let id = "a".repeat(64);
    let expected_id = id.clone();
    let engine = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let service = hyper::service::service_fn(move |mut req: Request<Incoming>| {
            assert_eq!(req.method(), Method::POST);
            assert_eq!(
                req.uri().path(),
                format!("/containers/{expected_id}/smol/ports/8080/connect")
            );
            assert_eq!(
                req.uri().query(),
                Some("started_at=2026-11-18T00%3A00%3A01Z")
            );
            async move {
                let upgrade = hyper::upgrade::on(&mut req);
                tokio::spawn(async move {
                    let stream = TokioIo::new(upgrade.await.unwrap());
                    let application = hyper::service::service_fn(|_: Request<Incoming>| async {
                        Ok::<_, Infallible>(response(StatusCode::OK, "container application"))
                    });
                    hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), application)
                        .await
                        .unwrap();
                });
                let mut res = response(StatusCode::SWITCHING_PROTOCOLS, "");
                res.headers_mut()
                    .insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
                res.headers_mut()
                    .insert(header::UPGRADE, HeaderValue::from_static("tcp"));
                Ok::<_, Infallible>(res)
            }
        });
        hyper::server::conn::http1::Builder::new()
            .serve_connection(TokioIo::new(stream), service)
            .with_upgrades()
            .await
            .unwrap();
    });
    let fixture = Fixture::new(Target::Container {
        socket: path,
        id,
        started_at: "2026-11-18T00:00:01Z".into(),
        port: 8080,
    });
    let (mut client, _driver) = fixture.client(true).await;
    assert_eq!(
        bytes(send(&mut client, request("/", "")).await).await,
        "container application"
    );
    timeout(Duration::from_secs(2), engine)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn event_stream_delivers_before_completion_and_route_removal_closes_the_upstream() {
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture = Fixture::new(Target::Loopback(upstream.local_addr().unwrap()));
    let (release, wait) = tokio::sync::oneshot::channel();
    let backend = tokio::spawn(async move {
        let (mut stream, _) = upstream.accept().await.unwrap();
        let mut request = Vec::new();
        loop {
            request.push(stream.read_u8().await.unwrap());
            if request.ends_with(b"\r\n\r\n") {
                break;
            }
            assert!(request.len() < 8192);
        }
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n9\r\ndata: 1\n\n\r\n").await.unwrap();
        wait.await.unwrap();
        stream.write_all(b"9\r\ndata: 2\n\n\r\n").await.unwrap();
        // The unfinished stream must close when this route is removed.
        let mut byte = [0];
        timeout(Duration::from_secs(2), stream.read(&mut byte))
            .await
            .unwrap()
            .unwrap()
    });
    let (mut client, _driver) = fixture.client(true).await;
    let mut res = send(&mut client, request("/events", "")).await;
    let first = timeout(Duration::from_secs(2), res.body_mut().frame())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .into_data()
        .unwrap();
    assert_eq!(first, "data: 1\n\n");
    release.send(()).unwrap();
    let second = timeout(Duration::from_secs(2), res.body_mut().frame())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .into_data()
        .unwrap();
    assert_eq!(second, "data: 2\n\n");
    fixture.routes.clear();
    assert_eq!(backend.await.unwrap(), 0);
    assert!(
        timeout(Duration::from_secs(2), res.body_mut().frame())
            .await
            .unwrap()
            .is_none_or(|frame| frame.is_err())
    );
}

#[tokio::test(flavor = "current_thread")]
async fn ambiguous_hosts_and_oversized_headers_are_rejected_before_connecting_upstream() {
    let (address, _backend, count) = backend().await;
    let fixture = Fixture::new(Target::Loopback(address));
    for (wire, status) in [
        (
            format!(
                "GET / HTTP/1.1\r\nHost: {NAME}\r\nHost: other.smol.localhost\r\nConnection: close\r\n\r\n"
            ),
            "400",
        ),
        (
            format!(
                "GET / HTTP/1.1\r\nHost: {NAME}\r\nX-Large: {}\r\nConnection: close\r\n\r\n",
                "x".repeat(40 * 1024)
            ),
            "431",
        ),
        (
            format!(
                "CONNECT example.com:443 HTTP/1.1\r\nHost: {NAME}\r\nConnection: close\r\n\r\n"
            ),
            "400",
        ),
    ] {
        let mut stream = fixture.stream(false, NAME).await.unwrap();
        stream.write_all(wire.as_bytes()).await.unwrap();
        let mut reply = Vec::new();
        timeout(Duration::from_secs(2), stream.read_to_end(&mut reply))
            .await
            .unwrap()
            .unwrap();
        assert!(String::from_utf8_lossy(&reply).starts_with(&format!("HTTP/1.1 {status}")));
    }
    assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn one_https_address_serves_local_cloud_and_returned_apps_with_transfer_holds() {
    use crate::app_routes::{Resource, Shared};
    use futures_util::{SinkExt, StreamExt};
    let private = tempfile::tempdir().unwrap();
    let path = private.path().join("app-routes.json");
    let shared = Shared::default();
    let local = Resource::Local {
        state_dir: None,
        name: "web".into(),
        created_at: 1,
    };
    let (local_address, _local_backend, _) = backend().await;
    let legacy = shared
        .load(path.clone())
        .unwrap()
        .local(&local, 8080, local_address.port(), 1)
        .unwrap();
    let feed = shared.named_apps();
    let named = feed.subscribe().borrow()[0].name.clone();
    let url = format!("https://{}/", named.as_str());
    let (fixture, _containers, mut machines) = Fixture::machine_feed(feed.clone());
    async fn ready(session: &mut crate::app_gateway::machines::Session, resource: &Resource) {
        timeout(Duration::from_secs(2), async {
            while !session
                .state()
                .apps
                .iter()
                .any(|app| &app.resource == resource)
            {
                assert!(session.changed().await);
            }
        })
        .await
        .unwrap();
    }
    let request = |message: &'static str| {
        Request::builder()
            .uri("/echo")
            .header(header::HOST, named.as_str())
            .body(Full::new(Bytes::from_static(message.as_bytes())))
            .unwrap()
    };
    ready(&mut machines, &local).await;
    let (mut browser, _driver) = fixture.client_named(true, named.as_str()).await;
    assert_eq!(
        bytes(send(&mut browser, request("local")).await).await,
        "local"
    );
    assert_eq!(feed.ready_url(&legacy), Some(url.clone()));
    shared
        .load(path.clone())
        .unwrap()
        .hold(&local, "move")
        .unwrap();
    assert!(feed.ready_url(&legacy).is_none());
    assert!(
        timeout(
            Duration::from_secs(2),
            browser.send_request(request("held"))
        )
        .await
        .unwrap()
        .is_err()
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let expected_host = named.as_str().to_string();
    let cloud_server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(socket).await.unwrap();
        let mut request = Vec::new();
        while let Some(message) = socket.next().await {
            if let tokio_tungstenite::tungstenite::Message::Binary(bytes) = message.unwrap() {
                request.extend_from_slice(&bytes);
                if request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                    break;
                }
            }
        }
        assert!(
            String::from_utf8_lossy(&request)
                .to_ascii_lowercase()
                .contains(&format!("host: {expected_host}\r\n"))
        );
        socket
            .send(tokio_tungstenite::tungstenite::Message::Binary(
                b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\ncloud"
                    .to_vec()
                    .into(),
            ))
            .await
            .unwrap();
        while let Some(message) = socket.next().await {
            if message.is_err()
                || matches!(
                    message.unwrap(),
                    tokio_tungstenite::tungstenite::Message::Close(_)
                )
            {
                break;
            }
        }
    });
    let cloud = Resource::Cloud {
        endpoint: endpoint.clone(),
        account: "account".into(),
        id: "machine".into(),
    };
    shared
        .load(path.clone())
        .unwrap()
        .hand_off(&local, &cloud, "move")
        .unwrap();
    let (worker, cloud_resource, cloud_path) = (shared.clone(), cloud.clone(), path.clone());
    let cloud_legacy = tokio::task::spawn_blocking(move || {
        let client = smol_cloud::blocking::Client::new(smol_cloud::Credentials::new(
            endpoint,
            "owned-test-token",
        ))
        .unwrap()
        .with_tenant("account")
        .unwrap();
        worker
            .load(cloud_path)
            .unwrap()
            .cloud(&cloud_resource, 8080, &client)
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(cloud_legacy, legacy);
    ready(&mut machines, &cloud).await;
    assert_eq!(feed.ready_url(&legacy), Some(url.clone()));
    let (mut cloud_browser, _cloud_driver) = fixture.client_named(true, named.as_str()).await;
    assert_eq!(
        bytes(send(&mut cloud_browser, request("cloud")).await).await,
        "cloud"
    );
    shared
        .load(path.clone())
        .unwrap()
        .hold(&cloud, "return")
        .unwrap();
    assert!(feed.ready_url(&legacy).is_none());
    // The cloud connection remains owned by the browser; only the transfer hold
    // can terminate the upstream while the returned machine is verified.
    timeout(Duration::from_secs(2), cloud_server)
        .await
        .unwrap()
        .unwrap();
    let returned = Resource::Local {
        state_dir: None,
        name: "returned-web".into(),
        created_at: 2,
    };
    shared
        .load(path.clone())
        .unwrap()
        .hand_off(&cloud, &returned, "return")
        .unwrap();
    assert_eq!(
        shared
            .load(path)
            .unwrap()
            .local(&returned, 8080, local_address.port(), 2)
            .unwrap(),
        legacy
    );
    ready(&mut machines, &returned).await;
    let (mut returned_browser, _returned_driver) = fixture.client_named(true, named.as_str()).await;
    assert_eq!(
        bytes(send(&mut returned_browser, request("returned")).await).await,
        "returned"
    );
    assert_eq!(feed.ready_url(&legacy), Some(url));
}

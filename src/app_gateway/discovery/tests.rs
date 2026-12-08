use super::*;
use crate::app_gateway::certificates::{Authority, Error, SecretStore};
use http_body_util::Full;
use hyper::{Response, StatusCode, service::service_fn};
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

struct EventBody(tokio::sync::mpsc::UnboundedReceiver<Bytes>);
impl hyper::body::Body for EventBody {
    type Data = Bytes;
    type Error = std::convert::Infallible;
    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
        self.0
            .poll_recv(cx)
            .map(|data| data.map(|bytes| Ok(hyper::body::Frame::data(bytes))))
    }
}

#[derive(Default)]
struct Memory(Mutex<Option<Zeroizing<Vec<u8>>>>);
impl SecretStore for Memory {
    fn load(&self) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&self, bytes: &[u8]) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(Zeroizing::new(bytes.to_vec()));
        Ok(())
    }
}
fn record(id: char, name: &str, project: &str, service: &str) -> serde_json::Value {
    json!({"Id":id.to_string().repeat(64),"Names":[format!("/{name}")],"State":"running",
        "Labels":{"com.docker.compose.project":project,"com.docker.compose.service":service}})
}
fn web(id: char, name: &str, project: &str, service: &str, ports: Vec<u16>) -> WebContainer {
    WebContainer {
        container: inventory(
            serde_json::from_value(json!([record(id, name, project, service)])).unwrap(),
        )
        .unwrap()
        .remove(0),
        started_at: "run-1".into(),
        ports,
    }
}
#[test]
fn readable_names_survive_recreation_and_lossy_normalizations_do_not_alias() {
    assert_eq!(label("web"), "web");
    let names = [
        "Web",
        "web",
        "web_app",
        "web-app",
        "é",
        "---",
        "",
        &"a".repeat(200),
    ];
    let normalized: HashSet<_> = names.iter().map(|n| label(n)).collect();
    assert_eq!(normalized.len(), names.len());
    for name in normalized {
        AppName::parse(&format!("{name}.{DOMAIN}")).unwrap();
    }
    let mut before = Snapshot::default();
    plan(
        vec![web('a', "web", "shop", "web", vec![8080])],
        &mut before,
    )
    .unwrap();
    let mut after = Snapshot::default();
    plan(vec![web('b', "web", "shop", "web", vec![8080])], &mut after).unwrap();
    assert_eq!(
        before.apps.iter().map(App::url).collect::<Vec<_>>(),
        after.apps.iter().map(App::url).collect::<Vec<_>>()
    );
    assert_ne!(before.apps[0].container, after.apps[0].container);
}
#[test]
fn compose_replicas_have_individual_addresses_and_a_stable_surviving_service() {
    let mut snapshot = Snapshot::default();
    plan(
        vec![
            web('b', "shop-web-2", "shop", "web", vec![80, 8080]),
            web('a', "shop-web-1", "shop", "web", vec![80, 8080]),
        ],
        &mut snapshot,
    )
    .unwrap();
    let service = |s: &Snapshot| {
        s.apps
            .iter()
            .find(|a| a.name.as_str() == "web.shop.smol.localhost")
            .unwrap()
            .container
            .clone()
    };
    assert_eq!(service(&snapshot), "a".repeat(64));
    assert_eq!(snapshot.apps.len(), 9);
    let mut remaining = Snapshot::default();
    plan(
        vec![web('b', "shop-web-2", "shop", "web", vec![80, 8080])],
        &mut remaining,
    )
    .unwrap();
    assert_eq!(service(&remaining), "b".repeat(64));
}
#[test]
fn collisions_never_silently_assign_one_workloads_url_to_another() {
    let altered = label("WEB");
    let mut snapshot = Snapshot::default();
    plan(
        vec![
            web('a', "WEB", "", "", vec![80]),
            web('b', &altered, "", "", vec![80]),
        ],
        &mut snapshot,
    )
    .unwrap();
    assert!(snapshot.apps.is_empty());
    assert_eq!(snapshot.unavailable.len(), 2);
}
#[test]
fn inventory_rejects_ambiguous_ids_and_does_not_treat_oneoffs_as_services() {
    let first = record('a', "web", "shop", "web");
    assert!(inventory(serde_json::from_value(json!([first, first])).unwrap()).is_err());
    let mut oneoff = first;
    oneoff["Labels"]["com.docker.compose.oneoff"] = json!("True");
    oneoff["Labels"]["dev.smol.app.port"] = json!("3000");
    let c = inventory(serde_json::from_value(json!([oneoff])).unwrap())
        .unwrap()
        .remove(0);
    assert_eq!(c.port, Some(3000));
    assert!(c.project.is_none());
}

struct Fake {
    _dir: tempfile::TempDir,
    client: Client,
    records: Arc<Mutex<serde_json::Value>>,
    generation: Arc<Mutex<String>>,
    requests: Arc<Mutex<Vec<String>>>,
    events: Arc<Mutex<Vec<tokio::sync::mpsc::UnboundedSender<Bytes>>>>,
    delay: Arc<std::sync::atomic::AtomicBool>,
    notifications: Arc<std::sync::atomic::AtomicBool>,
    release: Arc<tokio::sync::Semaphore>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Fake {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Fake {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("engine.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let records = Arc::new(Mutex::new(json!([record('a', "web", "shop", "web")])));
        let generation = Arc::new(Mutex::new("run-1".to_owned()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let delay = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        let notifications = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let capable = notifications.clone();
        let data = records.clone();
        let run = generation.clone();
        let seen = requests.clone();
        let subscribers = events.clone();
        let stall = delay.clone();
        let gate = release.clone();
        let task = tokio::spawn(async move {
            let mut tasks = JoinSet::new();
            let (upgrades, mut receiver) = tokio::sync::mpsc::unbounded_channel();
            loop {
                tokio::select! {
                    stream = listener.accept() => {
                        let (stream, _) = stream.unwrap();
                        let data = data.clone(); let run = run.clone(); let seen = seen.clone(); let upgrades = upgrades.clone();
                        let subscribers = subscribers.clone(); let stall = stall.clone(); let gate = gate.clone(); let capable = capable.clone();
                        tasks.spawn(async move {
                            let service = service_fn(move |mut request: Request<hyper::body::Incoming>| {
                                let path = request.uri().path().to_owned();
                                seen.lock().unwrap().push(request.uri().to_string());
                                use http_body_util::BodyExt;
                                let mut response = Response::new(Full::new(Bytes::new()).boxed());
                                let wait = path == "/containers/json" && stall.load(std::sync::atomic::Ordering::SeqCst);
                                let gate = gate.clone();
                                if path == "/events" {
                                    let (tx,rx) = tokio::sync::mpsc::unbounded_channel();
                                    subscribers.lock().unwrap().push(tx);
                                    *response.body_mut() = EventBody(rx).boxed();
                                } else if path == "/containers/json" {
                                    *response.body_mut() = Full::new(Bytes::from(data.lock().unwrap().to_string())).boxed();
                                } else if path.ends_with("/smol/ports") {
                                    *response.body_mut() = Full::new(Bytes::from(json!({"id":"a".repeat(64),"started_at":run.lock().unwrap().clone(),"ports":[3000,5432,8080],"listener_notifications":capable.load(std::sync::atomic::Ordering::SeqCst)}).to_string())).boxed();
                                } else if path.ends_with("/connect") {
                                    let port: u16 = path.split('/').nth(5).unwrap().parse().unwrap();
                                    *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
                                    response.headers_mut().insert(header::CONNECTION, "upgrade".parse().unwrap());
                                    response.headers_mut().insert(header::UPGRADE, "tcp".parse().unwrap());
                                    upgrades.send((hyper::upgrade::on(&mut request), port)).unwrap();
                                } else { *response.status_mut() = StatusCode::NOT_FOUND; }
                                async move {
                                    if wait { gate.acquire().await.unwrap().forget(); }
                                    Ok::<_, std::convert::Infallible>(response)
                                }
                            });
                            let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), service).with_upgrades().await;
                        });
                    },
                    Some((upgrade, port)) = receiver.recv() => {
                        tasks.spawn(async move {
                            let mut stream = TokioIo::new(upgrade.await.unwrap());
                            let mut bytes = Vec::new(); let mut byte = [0];
                            while !bytes.ends_with(b"\r\n\r\n") {
                                stream.read_exact(&mut byte).await.unwrap(); bytes.push(byte[0]);
                                assert!(bytes.len()<4096);
                            }
                            assert!(bytes.starts_with(b"HEAD / HTTP/1.1\r\n"));
                            // PostgreSQL-like non-HTTP data must not be an app.
                            let reply: &[u8] = if port == 5432 { b"E\0\0\0\x08ERROR" } else {
                                b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            };
                            stream.write_all(reply).await.unwrap();
                            stream.shutdown().await.unwrap();
                        });
                    },
                    Some(result) = tasks.join_next(), if !tasks.is_empty() => { result.unwrap(); }
                }
            }
        });
        Self {
            _dir: dir,
            client: Client::new(socket).unwrap(),
            records,
            generation,
            requests,
            events,
            delay,
            notifications,
            release,
            task,
        }
    }
    fn emit(&self, action: &str) {
        let event = json!({"Type":"container","Action":action,"Actor":{"ID":"a".repeat(64)}})
            .to_string()
            + "\n";
        self.events
            .lock()
            .unwrap()
            .retain(|sender| sender.send(Bytes::from(event.clone())).is_ok());
    }
}
#[tokio::test]
async fn real_socket_discovery_finds_unpublished_http_and_excludes_database_ports() {
    let fixture = Fake::new();
    let snapshot = discover(&fixture.client).await.unwrap();
    assert!(snapshot.unavailable.is_empty());
    assert_eq!(snapshot.apps.len(), 6);
    assert!(snapshot.apps.iter().all(|app| app.port != 5432));
    let primary = snapshot
        .apps
        .iter()
        .find(|app| app.name.as_str() == "web.smol.localhost")
        .unwrap();
    assert_eq!(primary.port, 8080);
    assert_eq!(primary.started_at, "run-1");
    let requests = fixture.requests.lock().unwrap();
    assert!(
        requests
            .iter()
            .any(|path| path == "/containers/json?all=false")
    );
    assert!(
        requests
            .iter()
            .any(|path| path.ends_with("/8080/connect?started_at=run-1"))
    );
    assert!(!requests.iter().any(|path| path.ends_with("/json")));
}
#[tokio::test]
async fn refresh_keeps_unchanged_streams_but_revokes_restarted_or_removed_workloads() {
    let fixture = Fake::new();
    let routes = Routes::default();
    let mut catalog = Catalog::new(
        Signer::new(Authority::open(Memory::default()).unwrap()).unwrap(),
        routes.clone(),
    );
    catalog.refresh(&fixture.client).await.unwrap();
    let name = AppName::parse("web.smol.localhost").unwrap();
    let original = routes.get(&name).unwrap();
    let cancelled = original.cancellation();
    catalog.refresh(&fixture.client).await.unwrap();
    assert!(Arc::ptr_eq(&original, &routes.get(&name).unwrap()));
    assert!(!*cancelled.borrow());
    *fixture.generation.lock().unwrap() = "run-2".into();
    catalog.refresh(&fixture.client).await.unwrap();
    assert!(*cancelled.borrow());
    let replaced = routes.get(&name).unwrap().cancellation();
    *fixture.records.lock().unwrap() = json!([]);
    catalog.refresh(&fixture.client).await.unwrap();
    assert!(*replaced.borrow());
    assert!(routes.get(&name).is_none());
}
#[tokio::test]
async fn failed_inventory_withdraws_routes_and_selected_port_does_not_fall_back() {
    let fixture = Fake::new();
    let routes = Routes::default();
    let mut catalog = Catalog::new(
        Signer::new(Authority::open(Memory::default()).unwrap()).unwrap(),
        routes.clone(),
    );
    catalog.refresh(&fixture.client).await.unwrap();
    let name = AppName::parse("web.smol.localhost").unwrap();
    let cancelled = routes.get(&name).unwrap().cancellation();
    *fixture.records.lock().unwrap() = json!({"bad":"not a list"});
    assert!(catalog.refresh(&fixture.client).await.is_err());
    assert!(*cancelled.borrow());
    assert!(routes.get(&name).is_none());
    let mut value = record('a', "web", "shop", "web");
    value["Labels"]["dev.smol.app.port"] = json!("5432");
    *fixture.records.lock().unwrap() = json!([value]);
    let snapshot = catalog.refresh(&fixture.client).await.unwrap();
    assert!(snapshot.apps.is_empty());
    assert_eq!(snapshot.unavailable.len(), 1);
    let mut invalid = record('b', "broken", "", "");
    invalid["Labels"]["dev.smol.app.port"] = json!("not-a-port");
    *fixture.records.lock().unwrap() = json!([record('a', "web", "shop", "web"), invalid]);
    let snapshot = catalog.refresh(&fixture.client).await.unwrap();
    assert_eq!(snapshot.apps.len(), 6);
    assert_eq!(snapshot.unavailable.len(), 1);
    assert!(snapshot.unavailable.contains_key(&"b".repeat(64)));
    let cancellation = routes.get(&name).unwrap().cancellation();
    drop(catalog);
    assert!(*cancellation.borrow());
    assert!(routes.get(&name).is_none());
}

async fn wait_state(
    session: &mut crate::app_gateway::session::Session,
    ready: impl Fn(&crate::app_gateway::session::State) -> bool,
) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if ready(&session.state()) {
                break;
            }
            assert!(
                session.changed().await,
                "gateway session closed unexpectedly"
            );
        }
    })
    .await
    .expect("gateway state did not converge");
}

#[tokio::test]
async fn lifecycle_subscribes_before_discovery_and_restarts_without_idle_polling() {
    let fixture = Fake::new();
    let routes = Routes::default();
    let (mut session, work) = crate::app_gateway::session::create(
        fixture.client.clone(),
        Signer::new(Authority::open(Memory::default()).unwrap()).unwrap(),
        routes.clone(),
        || {},
    );
    let task = tokio::spawn(work);
    wait_state(&mut session, |s| {
        !s.refreshing && s.snapshot.apps.len() == 6
    })
    .await;
    let requests = fixture.requests.lock().unwrap().clone();
    assert!(requests[0].starts_with("/events?"));
    assert_eq!(requests[1], "/containers/json?all=false");
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        *fixture.requests.lock().unwrap(),
        requests,
        "idle gateway rescanned the engine"
    );
    let name = AppName::parse("web.smol.localhost").unwrap();
    let old = routes.get(&name).unwrap().cancellation();
    *fixture.generation.lock().unwrap() = "run-2".into();
    fixture.emit("start");
    wait_state(&mut session, |s| {
        !s.refreshing && s.snapshot.apps.iter().any(|a| a.started_at == "run-2")
    })
    .await;
    assert!(*old.borrow());
    assert!(
        matches!(&routes.get(&name).unwrap().target, Target::Container{started_at,..} if started_at=="run-2")
    );
    let active = routes.get(&name).unwrap().cancellation();
    task.abort();
    let _ = task.await;
    assert!(*active.borrow());
    assert!(routes.get(&name).is_none());
}

#[tokio::test]
async fn stop_revokes_immediately_and_cancels_a_stalled_stale_snapshot() {
    let fixture = Fake::new();
    let routes = Routes::default();
    let (mut session, work) = crate::app_gateway::session::create(
        fixture.client.clone(),
        Signer::new(Authority::open(Memory::default()).unwrap()).unwrap(),
        routes.clone(),
        || {},
    );
    let task = tokio::spawn(work);
    wait_state(&mut session, |s| {
        !s.refreshing && s.snapshot.apps.len() == 6
    })
    .await;
    let name = AppName::parse("web.smol.localhost").unwrap();
    let old = routes.get(&name).unwrap().cancellation();
    let before = fixture.requests.lock().unwrap().len();
    fixture
        .delay
        .store(true, std::sync::atomic::Ordering::SeqCst);
    session.refresh();
    tokio::time::timeout(Duration::from_secs(2), async {
        while fixture.requests.lock().unwrap().len() == before {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    *fixture.records.lock().unwrap() = json!([]);
    fixture
        .delay
        .store(false, std::sync::atomic::Ordering::SeqCst);
    fixture.emit("die");
    wait_state(&mut session, |s| {
        !s.refreshing && s.snapshot.apps.is_empty()
    })
    .await;
    assert!(*old.borrow());
    assert!(routes.get(&name).is_none());
    // Let the obsolete server response finish after the fresh empty snapshot.
    fixture.release.add_permits(1);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(routes.get(&name).is_none());
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn lost_event_stream_withdraws_routes_and_reconnects_with_fresh_inventory() {
    let fixture = Fake::new();
    let routes = Routes::default();
    let (mut session, work) = crate::app_gateway::session::create(
        fixture.client.clone(),
        Signer::new(Authority::open(Memory::default()).unwrap()).unwrap(),
        routes.clone(),
        || {},
    );
    let task = tokio::spawn(work);
    wait_state(&mut session, |s| {
        !s.refreshing && s.snapshot.apps.len() == 6
    })
    .await;
    let name = AppName::parse("web.smol.localhost").unwrap();
    let old = routes.get(&name).unwrap().cancellation();
    fixture.events.lock().unwrap().clear();
    wait_state(&mut session, |s| s.problem.is_some()).await;
    assert!(*old.borrow());
    assert!(routes.get(&name).is_none());
    *fixture.generation.lock().unwrap() = "run-2".into();
    session.refresh();
    wait_state(&mut session, |s| {
        !s.refreshing && s.snapshot.apps.iter().any(|a| a.started_at == "run-2")
    })
    .await;
    assert_eq!(
        fixture
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.starts_with("/events?"))
            .count(),
        2
    );
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn oversized_event_withdraws_routes_without_buffering_an_unbounded_record() {
    let fixture = Fake::new();
    let routes = Routes::default();
    let (mut session, work) = crate::app_gateway::session::create(
        fixture.client.clone(),
        Signer::new(Authority::open(Memory::default()).unwrap()).unwrap(),
        routes.clone(),
        || {},
    );
    let task = tokio::spawn(work);
    wait_state(&mut session, |s| {
        !s.refreshing && s.snapshot.apps.len() == 6
    })
    .await;
    fixture.events.lock().unwrap()[0]
        .send(Bytes::from(vec![b'a'; 64 * 1024 + 1]))
        .unwrap();
    wait_state(&mut session, |s| s.problem.is_some()).await;
    assert!(session.state().problem.unwrap().contains("exceeds limit"));
    assert!(
        routes
            .get(&AppName::parse("web.smol.localhost").unwrap())
            .is_none()
    );
    task.abort();
    let _ = task.await;
}

/// Listen on an address the gateway has released. A child process that
/// another test is spawning can hold a copy of the closed listener until it
/// execs, so only an address that stays in use was not released.
async fn rebind(address: std::net::SocketAddr) -> std::net::TcpListener {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        match std::net::TcpListener::bind(address) {
            Ok(listener) => return listener,
            Err(error)
                if error.kind() == std::io::ErrorKind::AddrInUse
                    && std::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Err(error) => panic!("gateway did not release {address}: {error}"),
        }
    }
}

#[tokio::test]
async fn managed_gateway_owns_its_subscription_and_releases_listening_socket_on_drop() {
    let fixture = Fake::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (gateway, mut session) = crate::app_gateway::proxy::Gateway::start_local_with_signer(
        vec![crate::app_gateway::proxy::Listener {
            socket: listener,
            tls: false,
        }],
        fixture.client.clone(),
        Signer::new(Authority::open(Memory::default()).unwrap()).unwrap(),
        || {},
    )
    .unwrap();
    wait_state(&mut session, |s| {
        !s.refreshing && s.snapshot.apps.len() == 6
    })
    .await;
    drop(gateway);
    let _rebound = rebind(address).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while session.changed().await {}
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn listener_notifications_refresh_without_container_lifecycle_changes() {
    let fixture = Fake::new();
    let routes = Routes::default();
    let (mut session, work) = crate::app_gateway::session::create(
        fixture.client.clone(),
        Signer::new(Authority::open(Memory::default()).unwrap()).unwrap(),
        routes.clone(),
        || {},
    );
    let task = tokio::spawn(work);
    wait_state(&mut session, |s| {
        !s.refreshing && s.snapshot.apps.len() == 6
    })
    .await;
    assert!(fixture.requests.lock().unwrap()[0].contains("smol_apps=true"));
    // The container is unchanged; its listeners are the only invalidation.
    fixture
        .notifications
        .store(false, std::sync::atomic::Ordering::SeqCst);
    fixture.events.lock().unwrap()[0]
        .send(Bytes::from_static(
            b"{\"Type\":\"smol\",\"Action\":\"app_ports\",\"Actor\":{\"ID\":\"\"}}\n",
        ))
        .unwrap();
    wait_state(&mut session, |s| {
        !s.refreshing && s.snapshot.apps.is_empty() && !s.snapshot.unavailable.is_empty()
    })
    .await;
    assert!(session.state().problem.is_none());
    assert!(
        routes
            .get(&AppName::parse("web.smol.localhost").unwrap())
            .is_none()
    );
    fixture
        .notifications
        .store(true, std::sync::atomic::Ordering::SeqCst);
    fixture.events.lock().unwrap()[0]
        .send(Bytes::from_static(
            b"{\"Type\":\"smol\",\"Action\":\"app_ports\",\"Actor\":{\"ID\":\"\"}}\n",
        ))
        .unwrap();
    wait_state(&mut session, |s| {
        !s.refreshing && s.snapshot.apps.len() == 6
    })
    .await;
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn listener_churn_preserves_an_in_progress_scan_and_schedules_one_followup() {
    let fixture = Fake::new();
    let routes = Routes::default();
    let (mut session, work) = crate::app_gateway::session::create(
        fixture.client.clone(),
        Signer::new(Authority::open(Memory::default()).unwrap()).unwrap(),
        routes.clone(),
        || {},
    );
    let task = tokio::spawn(work);
    wait_state(&mut session, |s| {
        !s.refreshing && s.snapshot.apps.len() == 6
    })
    .await;
    fixture
        .delay
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let before = fixture.requests.lock().unwrap().len();
    session.refresh();
    tokio::time::timeout(Duration::from_secs(2), async {
        while fixture.requests.lock().unwrap().len() == before {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    for _ in 0..20 {
        fixture.events.lock().unwrap()[0]
            .send(Bytes::from_static(
                b"{\"Type\":\"smol\",\"Action\":\"app_ports\",\"Actor\":{\"ID\":\"\"}}\n",
            ))
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        fixture.requests.lock().unwrap().len(),
        before + 1,
        "listener churn restarted the stalled scan"
    );
    fixture
        .delay
        .store(false, std::sync::atomic::Ordering::SeqCst);
    fixture.release.add_permits(1);
    wait_state(&mut session, |s| {
        !s.refreshing && s.snapshot.apps.len() == 6
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(
        requests[before..]
            .iter()
            .filter(|r| r.starts_with("/containers/json"))
            .count(),
        2
    );
    task.abort();
    let _ = task.await;
}

#[derive(Default)]
struct CredentialGate {
    fail: std::sync::atomic::AtomicBool,
    blocked: std::sync::atomic::AtomicBool,
    loads: std::sync::atomic::AtomicUsize,
    lock: Mutex<()>,
    released: std::sync::Condvar,
}
impl CredentialGate {
    fn release(&self) {
        let _lock = self.lock.lock().unwrap();
        self.blocked
            .store(false, std::sync::atomic::Ordering::SeqCst);
        self.released.notify_all();
    }
    async fn wait_for_read(&self) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while self.loads.load(std::sync::atomic::Ordering::SeqCst) < 2 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("certificate worker did not enter credential store");
    }
}
struct ReleaseCredentialGate(Arc<CredentialGate>);
impl Drop for ReleaseCredentialGate {
    fn drop(&mut self) {
        self.0.release();
    }
}
struct SlowStore {
    memory: Memory,
    gate: Arc<CredentialGate>,
}
impl SecretStore for SlowStore {
    fn load(&self) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        self.gate
            .loads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut lock = self.gate.lock.lock().unwrap();
        while self.gate.blocked.load(std::sync::atomic::Ordering::SeqCst) {
            lock = self.gate.released.wait(lock).unwrap();
        }
        drop(lock);
        if self.gate.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::StoreUnavailable);
        }
        self.memory.load()
    }
    fn save(&self, bytes: &[u8]) -> Result<(), Error> {
        self.memory.save(bytes)
    }
}
fn slow_signer() -> (Signer, Arc<CredentialGate>) {
    let gate = Arc::new(CredentialGate::default());
    let authority = Authority::open(SlowStore {
        memory: Memory::default(),
        gate: gate.clone(),
    })
    .unwrap();
    gate.blocked
        .store(true, std::sync::atomic::Ordering::SeqCst);
    (Signer::new(authority).unwrap(), gate)
}

#[tokio::test]
async fn credential_prompt_keeps_requests_and_stop_events_responsive_and_discards_stale_signatures()
{
    let fixture = Fake::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (signer, gate) = slow_signer();
    let (gateway, mut session) = crate::app_gateway::proxy::Gateway::start_local_with_signer(
        vec![crate::app_gateway::proxy::Listener {
            socket: listener,
            tls: false,
        }],
        fixture.client.clone(),
        signer,
        || {},
    )
    .unwrap();
    let _release_on_panic = ReleaseCredentialGate(gate.clone());
    gate.wait_for_read().await;
    // A blocked credential store must not prevent accepting HTTP requests.
    let response = tokio::time::timeout(Duration::from_secs(2), async {
        let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: web.smol.localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = Vec::new();
        client.read_to_end(&mut response).await.unwrap();
        response
    })
    .await
    .expect("credential prompt blocked the gateway listener");
    assert!(response.starts_with(b"HTTP/1.1 404"));
    *fixture.records.lock().unwrap() = json!([]);
    fixture.emit("die");
    wait_state(&mut session, |s| {
        !s.refreshing && s.snapshot.apps.is_empty()
    })
    .await;
    gate.release();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        session.state().snapshot.apps.is_empty(),
        "a cancelled signing result published stale routes"
    );
    assert_eq!(
        gate.loads.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "cancelled batch kept reading the credential store"
    );
    // A new generation must not reopen the cancelled credential prompt.
    *fixture.records.lock().unwrap() = json!([record('a', "web", "shop", "web")]);
    *fixture.generation.lock().unwrap() = "run-2".into();
    fixture.emit("start");
    wait_state(&mut session, |s| {
        !s.refreshing && !s.snapshot.unavailable.is_empty()
    })
    .await;
    assert_eq!(gate.loads.load(std::sync::atomic::Ordering::SeqCst), 2);
    // The same worker remains usable after an explicit user retry.
    session.refresh();
    wait_state(&mut session, |s| {
        !s.refreshing
            && s.snapshot.apps.len() == 6
            && s.snapshot.apps.iter().all(|a| a.started_at == "run-2")
    })
    .await;
    drop(gateway);
}

#[tokio::test]
async fn gateway_drop_does_not_wait_for_an_os_credential_prompt() {
    let fixture = Fake::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (signer, gate) = slow_signer();
    let (gateway, _) = crate::app_gateway::proxy::Gateway::start_local_with_signer(
        vec![crate::app_gateway::proxy::Listener {
            socket: listener,
            tls: false,
        }],
        fixture.client.clone(),
        signer,
        || {},
    )
    .unwrap();
    let _release_on_panic = ReleaseCredentialGate(gate.clone());
    gate.wait_for_read().await;
    let (done, finished) = tokio::sync::oneshot::channel();
    let dropper = std::thread::spawn(move || {
        drop(gateway);
        let _ = done.send(());
    });
    let result = tokio::time::timeout(Duration::from_secs(2), finished).await;
    gate.release(); // Also unblock a failed implementation before asserting.
    dropper.join().unwrap();
    result
        .expect("gateway shutdown waited for credential store")
        .unwrap();
    let _rebound = rebind(address).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while Arc::strong_count(&gate) > 2 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("credential worker retained its authority after shutdown");
}

#[tokio::test]
async fn credential_store_failure_preserves_healthy_apps_and_waits_for_explicit_retry() {
    let fixture = Fake::new();
    let routes = Routes::default();
    let (signer, gate) = slow_signer();
    gate.release();
    let mut catalog = Catalog::new(signer.clone(), routes.clone());
    catalog.refresh(&fixture.client).await.unwrap();
    assert_eq!(
        gate.loads.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "six aliases must use one credential read after authority creation"
    );
    catalog.refresh(&fixture.client).await.unwrap();
    assert_eq!(
        gate.loads.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "unchanged routes must not read the credential store"
    );
    catalog.clear();
    assert!(
        routes
            .get(&AppName::parse("web.smol.localhost").unwrap())
            .is_none()
    );
    catalog.refresh(&fixture.client).await.unwrap();
    assert_eq!(
        gate.loads.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "reconnecting the engine must reuse valid leaf certificates"
    );
    let name = AppName::parse("web.smol.localhost").unwrap();
    let original = routes.get(&name).unwrap();
    let cancellation = original.cancellation();
    gate.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    *fixture.records.lock().unwrap() = json!([record('a', "web", "new-project", "web")]);
    let snapshot = catalog.refresh(&fixture.client).await.unwrap();
    assert_eq!(snapshot.apps.len(), 3);
    assert_eq!(snapshot.unavailable.len(), 1);
    assert!(!*cancellation.borrow());
    assert!(Arc::ptr_eq(&original, &routes.get(&name).unwrap()));
    assert!(
        routes
            .get(&AppName::parse("web.new-project.smol.localhost").unwrap())
            .is_none()
    );
    let reads_after_denial = gate.loads.load(std::sync::atomic::Ordering::SeqCst);
    gate.fail.store(false, std::sync::atomic::Ordering::SeqCst);
    // Import/lifecycle events and unlocking the store must not silently request
    // access again after denial; only an explicit retry may do that.
    for _ in 0..3 {
        let snapshot = catalog.refresh(&fixture.client).await.unwrap();
        assert_eq!(snapshot.apps.len(), 3);
        assert_eq!(
            gate.loads.load(std::sync::atomic::Ordering::SeqCst),
            reads_after_denial
        );
        assert!(!*cancellation.borrow());
    }
    let mut reconnected = Catalog::new(signer.clone(), Routes::default());
    assert!(
        reconnected
            .refresh(&fixture.client)
            .await
            .unwrap()
            .apps
            .is_empty()
    );
    assert_eq!(
        gate.loads.load(std::sync::atomic::Ordering::SeqCst),
        reads_after_denial
    );
    signer.credential_retry().request();
    let snapshot = catalog.refresh(&fixture.client).await.unwrap();
    assert_eq!(snapshot.apps.len(), 6);
    assert!(snapshot.unavailable.is_empty());
    assert!(Arc::ptr_eq(&original, &routes.get(&name).unwrap()));
}

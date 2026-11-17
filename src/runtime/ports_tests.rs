use super::*;
use crate::{
    machine_settings::Protocol,
    model::{NewMachine, PublishedPort},
};

fn draft(port: u16) -> NewMachine {
    NewMachine {
        name: "studio-port-probe".into(),
        cpus: 1,
        memory_mib: 512,
        ports: vec![
            PublishedPort {
                host: port,
                guest: 8080,
                protocol: Protocol::Tcp,
            },
            PublishedPort {
                host: port,
                guest: 8080,
                protocol: Protocol::Udp,
            },
        ],
        ..Default::default()
    }
}

#[test]
fn creation_preserves_both_protocols_and_rejects_conflicts_before_launching() {
    let runtime = Runtime {
        executable: "smol".into(),
        state_dir: None,
    };
    let mut machine = draft(18080);
    let args = runtime.args(&Operation::Create(machine.clone())).unwrap();
    assert!(args.contains(&"--net".into()));
    assert!(args.windows(2).any(|a| a == ["--port", "18080:8080/tcp"]));
    assert!(args.windows(2).any(|a| a == ["--port", "18080:8080/udp"]));
    machine.ports[1].protocol = Protocol::Tcp;
    assert!(
        runtime
            .args(&Operation::Create(machine.clone()))
            .unwrap_err()
            .contains("different host port")
    );
    machine.ports[1].host = 18081;
    assert!(runtime.args(&Operation::Create(machine.clone())).is_ok());
    machine.ports[1].host = 0;
    assert!(runtime.args(&Operation::Create(machine)).is_err());
}

#[test]
#[cfg(unix)]
#[ignore = "requires SMOL_STUDIO_TEST_CLI and SMOL_STUDIO_PORT_IMAGE containing port_echo.rs on TCP/UDP 8080"]
fn live_created_tcp_and_udp_ports_survive_restart() {
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream, UdpSocket},
        time::Instant,
    };
    let directory = tempfile::tempdir_in("/tmp").unwrap();
    let runtime = Runtime {
        executable: std::env::var_os("SMOL_STUDIO_TEST_CLI").unwrap().into(),
        state_dir: Some(directory.path().join("state")),
    };
    let stop = AtomicBool::new(false);
    let (tcp, udp, port) = (0..32)
        .find_map(|_| {
            let tcp = TcpListener::bind("127.0.0.1:0").ok()?;
            let port = tcp.local_addr().ok()?.port();
            let udp = UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, port)).ok()?;
            Some((tcp, udp, port))
        })
        .expect("a free TCP and UDP host port");
    let mut machine = draft(port);
    machine.image = std::env::var("SMOL_STUDIO_PORT_IMAGE").unwrap();
    let name = machine.name.clone();
    struct Cleanup(Runtime, String, Option<tempfile::TempDir>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let stop = AtomicBool::new(false);
            let _ = self.0.execute(&Operation::Stop(self.1.clone()), &stop);
            if let Err(error) = self.0.execute(&Operation::Delete(self.1.clone()), &stop) {
                let path = self.2.take().unwrap().keep();
                eprintln!("Owned port fixture retained at {}: {error}", path.display());
            }
        }
    }
    runtime
        .execute(&Operation::Create(machine.clone()), &stop)
        .unwrap();
    let cleanup = Cleanup(runtime.clone(), name.clone(), Some(directory));
    drop((tcp, udp));
    for _ in 0..2 {
        let Payload::Settings(settings) = runtime
            .execute(&Operation::ReadSettings(name.clone()), &stop)
            .unwrap()
        else {
            panic!("expected settings")
        };
        assert!(settings.network);
        assert_eq!(settings.port_mappings, machine.ports);
        runtime
            .execute(&Operation::Start(name.clone()), &stop)
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut stream = loop {
            if let Ok(stream) = TcpStream::connect_timeout(
                &([127, 0, 0, 1], port).into(),
                Duration::from_millis(100),
            ) {
                break stream;
            }
            assert!(Instant::now() < deadline, "TCP port did not become ready");
            std::thread::sleep(Duration::from_millis(50));
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream.write_all(b"tcp-probe").unwrap();
        let mut buffer = [0; 9];
        stream.read_exact(&mut buffer).unwrap();
        assert_eq!(&buffer, b"tcp-probe");
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .connect((std::net::Ipv4Addr::LOCALHOST, port))
            .unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(250)))
            .unwrap();
        let mut received = [0; 64];
        loop {
            socket.send(b"udp-probe").unwrap();
            if let Ok(size) = socket.recv(&mut received) {
                assert_eq!(&received[..size], b"udp-probe");
                break;
            }
            assert!(Instant::now() < deadline, "UDP port did not reply");
        }
        drop((stream, socket));
        runtime
            .execute(&Operation::Stop(name.clone()), &stop)
            .unwrap();
    }
    drop(cleanup);
    assert!(
        matches!(runtime.execute(&Operation::Refresh,&stop).unwrap(), Payload::Machines(rows) if rows.is_empty())
    );
}

//! Short-lived host port probes; the engine remains the final bind authority.
use super::{MachinePort, Result};
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, TcpListener},
};

struct Bound<S> {
    port: u16,
    _sockets: S,
}

fn bind(port: u16) -> io::Result<Bound<Vec<TcpListener>>> {
    let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).or_else(|error| {
        // Match the engine's privileged-port fallback on macOS: this probe
        // never accepts or relays connections and closes before returning.
        if error.kind() == io::ErrorKind::PermissionDenied {
            TcpListener::bind((Ipv4Addr::UNSPECIFIED, port))
        } else {
            Err(error)
        }
    })?;
    let port = v4.local_addr()?.port();
    let mut sockets = vec![v4];
    match TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
        Ok(v6) => sockets.push(v6),
        // Avoid sending localhost clients to a different IPv6 app. Like the
        // engine, otherwise tolerate hosts where IPv6 cannot be published.
        Err(error) if error.kind() == io::ErrorKind::AddrInUse => return Err(error),
        Err(_) => {}
    }
    Ok(Bound {
        port,
        _sockets: sockets,
    })
}

/// Prefer the guest's port; choose an OS-allocated port when it is unavailable.
/// Hold successful probes together so fallback ports cannot duplicate another
/// mapping, and preserve all available preferred ports before allocating any.
pub(crate) fn suggest(guests: &[u16]) -> Result<Vec<MachinePort>> {
    suggest_with(guests, bind)
}

fn suggest_with<S>(
    guests: &[u16],
    mut bind: impl FnMut(u16) -> io::Result<Bound<S>>,
) -> Result<Vec<MachinePort>> {
    let mut bound = Vec::with_capacity(guests.len());
    for &guest in guests {
        let socket = match bind(guest) {
            Ok(socket) => Some(socket),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
                ) =>
            {
                None
            }
            Err(error) => return Err(format!("Cannot check local app ports: {error}")),
        };
        bound.push(socket);
    }
    for slot in &mut bound {
        if slot.is_some() {
            continue;
        }
        // An IPv4 ephemeral port may already belong to an IPv6-only app.
        for _ in 0..32 {
            match bind(0) {
                Ok(socket) => {
                    *slot = Some(socket);
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => {}
                Err(error) => return Err(format!("Cannot choose a local app port: {error}")),
            }
        }
        if slot.is_none() {
            return Err("No free local app port could be selected. Try again after closing unused local apps.".into());
        }
    }
    Ok(guests
        .iter()
        .zip(&bound)
        .map(|(&guest, socket)| MachinePort {
            guest,
            host: socket.as_ref().expect("every port was bound").port,
            protocol: "tcp".into(),
        })
        .collect())
}

/// Check the exact reviewed bindings without changing them. These are probes,
/// not reservations across CLI execution; later bind failures remain recoverable.
pub(crate) fn check(ports: &[MachinePort]) -> Result<()> {
    let mut bound = Vec::with_capacity(ports.len());
    for port in ports {
        bound.push(bind(port.host).map_err(|error| {
            format!(
                "Local TCP port {} is unavailable ({error}). Free this port before continuing.",
                port.host
            )
        })?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_avoid_occupied_ports_preserve_guest_identity_and_release_the_probes() {
        use std::rc::{Rc, Weak};

        let mut preferred = Weak::new();
        let mut fallback = Weak::new();
        let ports = suggest_with(&[8080, 8081], |requested| {
            let owner = Rc::new(());
            let port = match requested {
                8080 => return Err(io::ErrorKind::AddrInUse.into()),
                8081 => {
                    preferred = Rc::downgrade(&owner);
                    8081
                }
                0 => {
                    assert!(
                        preferred.upgrade().is_some(),
                        "preferred port must still be held"
                    );
                    fallback = Rc::downgrade(&owner);
                    49152
                }
                _ => panic!("unexpected port probe: {requested}"),
            };
            Ok(Bound {
                port,
                _sockets: owner,
            })
        })
        .unwrap();

        let mappings: Vec<_> = ports
            .iter()
            .map(|p| (p.guest, p.host, p.protocol.as_str()))
            .collect();
        assert_eq!(mappings, [(8080, 49152, "tcp"), (8081, 8081, "tcp")]);
        assert!(preferred.upgrade().is_none());
        assert!(fallback.upgrade().is_none());
    }

    #[test]
    fn an_ipv6_only_owner_is_not_shadowed_by_a_new_localhost_mapping() {
        let Some((occupied, v4)) = ipv6_owner_with_free_ipv4() else {
            return;
        };
        let port = occupied.local_addr().unwrap().port();
        drop(v4);
        let ports = suggest(&[port]).unwrap();
        assert_ne!(ports[0].host, port);
        assert!(
            check(&[MachinePort {
                guest: 80,
                host: port,
                protocol: "tcp".into()
            }])
            .is_err()
        );
        // A failed dual-stack probe must not retain its IPv4 half. Parallel
        // process launches can briefly inherit a listener between fork and
        // exec, so allow that reference to close before asserting a leak.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let _released = loop {
            match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
                Ok(socket) => break socket,
                Err(error)
                    if error.kind() == io::ErrorKind::AddrInUse
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(error) => panic!("failed probe did not release IPv4 test port {port}: {error}"),
            }
        };
    }

    fn ipv6_owner_with_free_ipv4() -> Option<(TcpListener, TcpListener)> {
        // The IPv6 ephemeral allocator can select a port already held by an
        // unrelated IPv4 listener in a parallel test. Retry fixture selection
        // only; the production suggest/check calls above still run once.
        for _ in 0..32 {
            let occupied = match TcpListener::bind((Ipv6Addr::LOCALHOST, 0)) {
                Ok(socket) => socket,
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => continue,
                Err(_) => return None,
            };
            let port = occupied.local_addr().unwrap().port();
            match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
                Ok(v4) => return Some((occupied, v4)),
                Err(error) if error.kind() == io::ErrorKind::AddrInUse => continue,
                Err(error) => panic!("cannot establish IPv4 fixture: {error}"),
            }
        }
        panic!("cannot find a port available on both loopback families for the fixture");
    }
}

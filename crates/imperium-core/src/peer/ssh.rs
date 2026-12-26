//! Where an SSH session comes from: the addresses of its client, from a source the session's own
//! processes cannot write to, and whether such an address is another machine's.
//!
//! The variables `sshd` sets (`SSH_CONNECTION`, `SSH_CLIENT`) are never read: whoever runs a
//! command chooses them. Instead:
//!
//! * **Windows:** the system's TCP table. A connection there belongs to the `sshd` that accepted
//!   it, not to the one serving the session, so the table does not say which connection is whose.
//!   Every connection to that `sshd` is therefore returned, and the caller must refuse all while
//!   one of them comes from this machine.
//! * **Linux:** logind's record of the session, which `sshd` (as root, through `pam_systemd`)
//!   makes with the client's address and its own process id. An unprivileged process cannot make
//!   or change one. `sshd`'s own socket is not readable to the user's daemon. Without logind, with
//!   `UsePAM no`, or with `UseDNS yes` (a name instead of an address), the client is not known.
//!   Under WSL it is not either: Windows on the same machine and other machines behind it arrive
//!   from one address.
//! * **Elsewhere (macOS):** no such source is readable without root, so the client is not known.

use std::net::{IpAddr, UdpSocket};

use sysinfo::Networks;

/// The clients that a session served by the processes `sshd` (its ancestors, nearest first) may
/// come from. `None` or empty when that cannot be established.
#[cfg(windows)]
pub(super) fn clients(sshd: &[u32]) -> Option<Vec<IpAddr>> {
    clients_of(&imperium_ipc::tcp_sockets()?, sshd)
}

/// The other ends of every connection to a port that the outermost of `sshd` listens on.
#[cfg(windows)]
fn clients_of(sockets: &[imperium_ipc::TcpSocket], sshd: &[u32]) -> Option<Vec<IpAddr>> {
    let server = *sshd.last()?;
    let ports: Vec<u16> = sockets
        .iter()
        .filter(|socket| socket.listening && socket.pid == server)
        .map(|socket| socket.local_port)
        .collect();
    Some(
        sockets
            .iter()
            // One that nobody holds any more (process id 0) serves no session.
            .filter(|socket| !socket.listening && socket.pid != 0)
            .filter(|socket| ports.contains(&socket.local_port))
            .map(|socket| socket.remote)
            .collect(),
    )
}

#[cfg(target_os = "linux")]
pub(super) use logind::clients;

#[cfg(not(any(windows, target_os = "linux")))]
pub(super) fn clients(_sshd: &[u32]) -> Option<Vec<IpAddr>> {
    None
}

/// Networks that exist only inside this machine, by the start of their interface's name in lower
/// case: a client on one is a container or a virtual machine here (WSL on Windows), which an
/// agent's command can start.
const VIRTUAL_INTERFACES: &[&str] = &[
    "vethernet",
    "vmware",
    "virtualbox",
    "vmnet",
    "vboxnet",
    "docker",
    "br-",
    "veth",
    "virbr",
    "vnet",
    "podman",
    "cni",
    "lxc",
    "lxd",
    "incus",
];

/// Whether `client` is an address of another machine: not loopback, not one this machine has, and
/// not on a network of its own virtual machines and containers. False when that is not certain,
/// as for an IPv6 link-local address, which says nothing without its interface.
pub(super) fn is_another_machine(client: IpAddr) -> bool {
    let client = client.to_canonical();
    let link_local = matches!(client, IpAddr::V6(v6) if v6.is_unicast_link_local());
    if client.is_loopback() || client.is_unspecified() || client.is_multicast() || link_local {
        return false;
    }
    // Only an address of this machine can be bound, so any other answer than "not available"
    // (success, or an error that says something else) counts as its own.
    let own = !matches!(
        UdpSocket::bind((client, 0)),
        Err(error) if error.kind() == std::io::ErrorKind::AddrNotAvailable
    );
    if own {
        return false;
    }
    let Ok(networks) = Networks::new_with_refreshed_list() else {
        return false;
    };
    !networks.is_empty()
        && !networks.iter().any(|(name, data)| {
            data.ip_networks().iter().any(|network| {
                // An address of an interface that is down is listed, though it cannot be bound.
                network.addr == client
                    || (is_virtual(&name.to_string_lossy())
                        && in_network(client, network.addr, network.prefix))
            })
        })
}

fn is_virtual(interface: &str) -> bool {
    let name = interface.to_lowercase();
    VIRTUAL_INTERFACES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// Whether `address` is in the network of `prefix` bits that `member` is in.
fn in_network(address: IpAddr, member: IpAddr, prefix: u8) -> bool {
    let differing = match (address, member) {
        (IpAddr::V4(a), IpAddr::V4(b)) => (a.to_bits() ^ b.to_bits()).leading_zeros(),
        (IpAddr::V6(a), IpAddr::V6(b)) => (a.to_bits() ^ b.to_bits()).leading_zeros(),
        _ => return false,
    };
    differing >= u32::from(prefix)
}

#[cfg(target_os = "linux")]
mod logind {
    use std::collections::HashMap;
    use std::net::IpAddr;
    use std::sync::mpsc;
    use std::time::Duration;

    use zbus::blocking::Connection;
    use zbus::zvariant::{OwnedObjectPath, OwnedValue};

    const LOGIN: &str = "org.freedesktop.login1";
    const NO_SESSION: &str = "org.freedesktop.login1.NoSessionForPID";
    /// How long logind may take; it answers in milliseconds.
    const WAIT: Duration = Duration::from_secs(5);

    /// What logind recorded of a login session.
    #[derive(Debug, Clone)]
    pub(super) struct Session {
        /// The process that registered the session.
        pub(super) leader: u32,
        pub(super) remote: bool,
        pub(super) service: String,
        pub(super) remote_host: String,
    }

    pub(in crate::peer) fn clients(sshd: &[u32]) -> Option<Vec<IpAddr>> {
        if under_wsl() {
            return None;
        }
        let sshd = sshd.to_vec();
        let (sender, answer) = mpsc::channel();
        // On its own thread, so that a bus that hangs holds nobody up for longer than the wait.
        std::thread::Builder::new()
            .name("logind".into())
            .spawn(move || {
                let clients = Connection::system()
                    .ok()
                    .and_then(|bus| clients_of(&sshd, |pid| session_of(&bus, pid)));
                let _ = sender.send(clients);
            })
            .ok()?;
        answer.recv_timeout(WAIT).ok().flatten()
    }

    /// The client of each session that `sshd` serves. A process of no session (the `sshd` that
    /// listens) is passed over; a session that is not `sshd`'s own, or that logind cannot be asked
    /// about, leaves the client unknown.
    pub(super) fn clients_of(
        sshd: &[u32],
        session_of: impl Fn(u32) -> Result<Option<Session>, String>,
    ) -> Option<Vec<IpAddr>> {
        let mut clients = Vec::new();
        for pid in sshd {
            let Some(session) = session_of(*pid).ok()? else {
                continue;
            };
            if !session.remote || session.service != "sshd" || !sshd.contains(&session.leader) {
                return None;
            }
            clients.push(session.remote_host.parse().ok()?);
        }
        Some(clients)
    }

    fn session_of(bus: &Connection, pid: u32) -> Result<Option<Session>, String> {
        let path: OwnedObjectPath = match bus.call_method(
            Some(LOGIN),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "GetSessionByPID",
            &(pid,),
        ) {
            Ok(reply) => reply
                .body()
                .deserialize()
                .map_err(|error| error.to_string())?,
            Err(zbus::Error::MethodError(name, ..)) if name.as_str() == NO_SESSION => {
                return Ok(None);
            }
            Err(error) => return Err(error.to_string()),
        };
        let properties: HashMap<String, OwnedValue> = bus
            .call_method(
                Some(LOGIN),
                &path,
                Some("org.freedesktop.DBus.Properties"),
                "GetAll",
                &("org.freedesktop.login1.Session",),
            )
            .and_then(|reply| reply.body().deserialize())
            .map_err(|error| error.to_string())?;
        let property = |name: &str| {
            properties
                .get(name)
                .ok_or_else(|| format!("logind gave no {name}"))
        };
        let text = |name: &str| {
            property(name)?
                .downcast_ref::<&str>()
                .map(str::to_string)
                .map_err(|error| error.to_string())
        };
        Ok(Some(Session {
            leader: property("Leader")?
                .downcast_ref::<u32>()
                .map_err(|error| error.to_string())?,
            remote: property("Remote")?
                .downcast_ref::<bool>()
                .map_err(|error| error.to_string())?,
            service: text("Service")?,
            remote_host: text("RemoteHost")?,
        }))
    }

    /// Whether this is a Linux inside Windows, or that cannot be read.
    fn under_wsl() -> bool {
        std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .map_or(true, |release| release.to_lowercase().contains("microsoft"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(address: &str) -> IpAddr {
        address.parse().unwrap()
    }

    #[test]
    fn this_machines_addresses_are_not_another_machines() {
        for address in [
            "127.0.0.1",
            "127.8.9.10",
            "::1",
            "::ffff:127.0.0.1",
            "0.0.0.0",
            "::",
            "224.0.0.1",
            "fe80::1",
        ] {
            assert!(!is_another_machine(ip(address)), "{address}");
        }
        for (name, data) in &Networks::new_with_refreshed_list().expect("the interfaces") {
            for network in data.ip_networks() {
                assert!(!is_another_machine(network.addr), "{name:?}: {network:?}");
            }
        }
    }

    #[test]
    fn a_documentation_address_is_another_machines() {
        assert!(is_another_machine(ip("203.0.113.7")));
        assert!(is_another_machine(ip("::ffff:203.0.113.7")));
    }

    #[test]
    fn virtual_networks_are_known_by_name_and_prefix() {
        for name in ["vEthernet (WSL)", "docker0", "br-1f2e3d", "virbr0"] {
            assert!(is_virtual(name), "{name}");
        }
        for name in ["Ethernet", "WiFi", "eth0", "enp5s0", "wlan0", "br0", "wg0"] {
            assert!(!is_virtual(name), "{name}");
        }
        assert!(in_network(ip("172.17.0.9"), ip("172.17.0.1"), 16));
        assert!(!in_network(ip("172.18.0.9"), ip("172.17.0.1"), 16));
        assert!(!in_network(ip("fd00::9"), ip("172.17.0.1"), 0));
        assert!(in_network(ip("fd00::9"), ip("fd00::1"), 64));
        assert!(!in_network(ip("172.17.0.9"), ip("172.17.0.1"), 32));
    }

    #[cfg(windows)]
    #[test]
    fn every_connection_to_the_sessions_sshd_counts() {
        let socket = |pid, local_port, remote: &str, listening| imperium_ipc::TcpSocket {
            pid,
            local_port,
            remote: ip(remote),
            listening,
        };
        // 7 is the service, 8 a session's own process, which also holds a forwarded port.
        let mut sockets = vec![
            socket(7, 22, "0.0.0.0", true),
            socket(7, 22, "203.0.113.7", false),
            socket(8, 9000, "0.0.0.0", true),
            socket(8, 9000, "127.0.0.1", false),
            socket(0, 22, "127.0.0.1", false),
            socket(5, 443, "127.0.0.1", false),
        ];
        assert_eq!(clients_of(&sockets, &[8, 7]), Some(vec![ip("203.0.113.7")]));
        // Whose connection is whose is not known, so a local one counts for every session.
        sockets.push(socket(7, 22, "127.0.0.1", false));
        assert_eq!(
            clients_of(&sockets, &[8, 7]),
            Some(vec![ip("203.0.113.7"), ip("127.0.0.1")])
        );
        // The service that accepted it is gone, or was never seen.
        assert_eq!(clients_of(&sockets, &[6]), Some(Vec::new()));
        assert_eq!(clients_of(&sockets, &[]), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_session_counts_only_as_sshds_own_record() {
        use super::logind::{Session, clients_of};
        let good = Session {
            leader: 8,
            remote: true,
            service: "sshd".into(),
            remote_host: "203.0.113.7".into(),
        };
        // 9 and 8 serve the session, 7 listens and is in none.
        let ask = |session: Session| {
            clients_of(&[9, 8, 7], move |pid| {
                Ok((pid != 7).then(|| session.clone()))
            })
        };
        assert_eq!(ask(good.clone()), Some(vec![ip("203.0.113.7"); 2]));
        for bad in [
            Session {
                leader: 4,
                ..good.clone()
            },
            Session {
                remote: false,
                ..good.clone()
            },
            Session {
                service: "login".into(),
                ..good.clone()
            },
            Session {
                remote_host: "client.example".into(),
                ..good.clone()
            },
            Session {
                remote_host: String::new(),
                ..good
            },
        ] {
            assert_eq!(ask(bad.clone()), None, "{bad:?}");
        }
        assert_eq!(clients_of(&[7], |_| Ok(None)), Some(Vec::new()));
        assert_eq!(clients_of(&[7], |_| Err("no bus".into())), None);
    }
}

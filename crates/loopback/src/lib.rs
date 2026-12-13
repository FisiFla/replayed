//! Identify the other endpoint of an established Windows loopback connection.
//! Only reads the local TCP table. It opens no process or network handles.

#![cfg(any(windows, test))]

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

/// One row of the system's TCP table, reduced to what the owner lookup compares.
///
/// Ports are host order here; the table stores them in network order in the low 16 bits of a
/// 32-bit field ([`rows_from_table`] converts).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TcpRow {
    local: SocketAddrV4,
    remote: SocketAddrV4,
    owning_pid: u32,
}

/// The rows of a `MIB_TCPTABLE_OWNER_PID` laid out as `u32`s: the entry count, then six `u32`s
/// per row (`dwState`, `dwLocalAddr`, `dwLocalPort`, `dwRemoteAddr`, `dwRemotePort`,
/// `dwOwningPid`). Parsed from words rather than through a pointer cast, so the layout is a test
/// away from being checked on any host.
fn rows_from_table(words: &[u32]) -> Vec<TcpRow> {
    let Some((&count, rest)) = words.split_first() else {
        return Vec::new();
    };
    rest.as_chunks::<6>()
        .0
        .iter()
        .take(count as usize)
        // MIB_TCP_STATE_ESTAB. A stale connection must not authenticate a peer.
        .filter(|row| row[0] == 5)
        .map(|row| TcpRow {
            local: SocketAddrV4::new(
                Ipv4Addr::from(row[1].to_ne_bytes()),
                u16::from_be(row[2] as u16),
            ),
            remote: SocketAddrV4::new(
                Ipv4Addr::from(row[3].to_ne_bytes()),
                u16::from_be(row[4] as u16),
            ),
            owning_pid: row[5],
        })
        .collect()
}

fn loopback_peer(peer: SocketAddr, local_port: u16) -> io::Result<SocketAddrV4> {
    match peer {
        SocketAddr::V4(addr) if addr.ip().is_loopback() && addr.port() != 0 && local_port != 0 => {
            Ok(addr)
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected IPv4 loopback and nonzero ports",
        )),
    }
}

/// The peer's row has the opposite orientation from the caller's own socket.
/// This works identically on the dialing and accepting sides of a connection.
fn peer_owner(rows: &[TcpRow], peer: SocketAddrV4, local_port: u16) -> Option<u32> {
    let local = SocketAddrV4::new(Ipv4Addr::LOCALHOST, local_port);
    if local == peer {
        return None;
    }
    let mut matching = rows
        .iter()
        .filter(|row| row.local == peer && row.remote == local);
    let pid = matching.next()?.owning_pid;
    (pid != 0 && matching.next().is_none()).then_some(pid)
}

/// Return the peer PID for a live TCP socket whose local IP is 127.0.0.1.
/// Keep the socket open and pass its peer address and local port. An error
/// means the peer could not be verified and must be refused.
#[cfg(windows)]
pub fn owner(peer: SocketAddr, local_port: u16) -> io::Result<u32> {
    let peer = loopback_peer(peer, local_port)?;
    // The TCP table is a snapshot and can lag a newly opened connection.
    for attempt in 0..5 {
        if let Some(pid) = peer_owner(&tcp_rows()?, peer, local_port) {
            return Ok(pid);
        }
        if attempt < 4 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "no verified TCP owner for the peer",
    ))
}

/// The IPv4 TCP table with owning process ids.
#[cfg(windows)]
fn tcp_rows() -> io::Result<Vec<TcpRow>> {
    use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, TCP_TABLE_OWNER_PID_ALL,
    };
    use windows::Win32::Networking::WinSock::AF_INET;

    // Words, not bytes: the table is `u32`s and this gives the buffer their alignment.
    let mut words: Vec<u32> = vec![0; 1024];
    for _ in 0..8 {
        let mut size = (words.len() * 4) as u32;
        // SAFETY: the pointer is to `size` writable bytes of a buffer this function owns, and
        // `size` is the capacity it is told; on `ERROR_INSUFFICIENT_BUFFER` it reports the size
        // needed, which the next round allocates.
        let status = unsafe {
            GetExtendedTcpTable(
                Some(words.as_mut_ptr().cast()),
                &mut size,
                false,
                u32::from(AF_INET.0),
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if status == NO_ERROR.0 {
            if words[0] as usize > (words.len() - 1) / 6 {
                return Err(io::Error::other("incomplete TCP owner table"));
            }
            return Ok(rows_from_table(&words));
        }
        if status == ERROR_INSUFFICIENT_BUFFER.0 {
            // A little slack: connections come and go between the two calls.
            words = vec![0; (size as usize).div_ceil(4) + 64];
            continue;
        }
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    Err(io::Error::other("the TCP table kept growing between reads"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(rows: &[[u32; 6]]) -> Vec<u32> {
        let mut table = vec![rows.len() as u32];
        for row in rows {
            table.extend_from_slice(row);
        }
        table
    }

    /// The table stores ports in network order in the low half of a word, and the owner is the
    /// sixth word. Getting either wrong would match the wrong connection, so the layout is
    /// pinned here against a hand-built table rather than only against a live machine.
    #[test]
    fn the_tcp_table_is_read_with_ports_in_network_order() {
        // 0x5000 is port 80 as the table stores it (big-endian in the low 16 bits).
        let table = words(&[[5, 0x0100_007f, 0x5000, 0x0100_007f, 0x3412, 4242]]);
        assert_eq!(
            rows_from_table(&table),
            vec![TcpRow {
                local: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 80),
                remote: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0x1234),
                owning_pid: 4242
            }]
        );
        // TIME_WAIT no longer identifies a live peer.
        assert!(rows_from_table(&words(&[[11, 0, 0x5000, 0, 0x3412, 7]])).is_empty());
        // An entry count larger than the words present is not read past the end.
        let mut short = words(&[[5, 0, 0x5000, 0, 0x3412, 7]]);
        short[0] = 9;
        assert_eq!(rows_from_table(&short).len(), 1);
        assert!(rows_from_table(&[]).is_empty());
    }

    /// The dialer is the row whose local port is the connecting port and whose remote port is the
    /// listener's. The accepted socket's own row (the two ports swapped) is the same connection
    /// seen from the listener's side and belongs to *this* process, and matching it would
    /// authenticate everyone.
    #[test]
    fn the_client_end_is_told_from_the_accepted_end_and_from_strangers() {
        let client = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 40000);
        let listener = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 5000);
        let other_ip = Ipv4Addr::new(127, 0, 0, 2);
        let rows = [
            TcpRow {
                local: listener,
                remote: client,
                owning_pid: 1,
            },
            TcpRow {
                local: SocketAddrV4::new(other_ip, 40000),
                remote: listener,
                owning_pid: 2,
            },
            TcpRow {
                local: client,
                remote: SocketAddrV4::new(other_ip, 5000),
                owning_pid: 3,
            },
            TcpRow {
                local: client,
                remote: listener,
                owning_pid: 99,
            },
        ];
        assert_eq!(peer_owner(&rows, client, 5000), Some(99));
        assert_eq!(peer_owner(&rows, client, 5001), None);
        assert_eq!(peer_owner(&rows[..3], client, 5000), None);
    }

    #[test]
    fn a_dialer_identifies_the_server_and_rejects_stale_or_ambiguous_rows() {
        let server = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0x1234);
        let table = words(&[
            [5, 0x0100_007f, 0x5000, 0x0100_007f, 0x3412, 1],
            [11, 0x0100_007f, 0x3412, 0x0100_007f, 0x5000, 2],
            [5, 0x0100_007f, 0x3412, 0x0100_007f, 0x5000, 42],
        ]);
        let mut rows = rows_from_table(&table);
        assert_eq!(peer_owner(&rows, server, 80), Some(42));
        assert_eq!(peer_owner(&rows[..1], server, 80), None);
        rows.push(TcpRow {
            owning_pid: 43,
            ..rows[1]
        });
        assert_eq!(peer_owner(&rows, server, 80), None);
        rows[1].owning_pid = 0;
        assert_eq!(peer_owner(&rows[..2], server, 80), None);
        let same = TcpRow {
            local: server,
            remote: server,
            owning_pid: 42,
        };
        assert_eq!(peer_owner(&[same], server, server.port()), None);
    }

    #[test]
    fn only_ipv4_loopback_connections_with_both_ports_can_be_looked_up() {
        let valid = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 1234);
        assert_eq!(
            loopback_peer(valid.into(), 80).expect("loopback peer"),
            valid
        );
        assert!(loopback_peer(valid.into(), 0).is_err());
        assert!(loopback_peer(([127, 0, 0, 1], 0).into(), 80).is_err());
        assert!(loopback_peer(([192, 0, 2, 1], 1234).into(), 80).is_err());
        assert!(loopback_peer((std::net::Ipv6Addr::LOCALHOST, 1234).into(), 80).is_err());
    }
}

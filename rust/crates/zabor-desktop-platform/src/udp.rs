#[cfg(windows)]
pub fn wait_udp_readable(socket: &std::net::UdpSocket, timeout_ms: i32) -> bool {
    use std::os::windows::io::AsRawSocket;
    use windows::Win32::Networking::WinSock::{
        WSAPoll, POLLRDNORM, SOCKET, WSAPOLLFD, WSAPOLL_EVENT_FLAGS,
    };

    let mut pfd = WSAPOLLFD {
        fd: SOCKET(socket.as_raw_socket() as usize),
        events: POLLRDNORM,
        revents: WSAPOLL_EVENT_FLAGS(0),
    };
    let res = unsafe { WSAPoll(&mut pfd, 1, timeout_ms) };
    res > 0 && (pfd.revents & POLLRDNORM) != WSAPOLL_EVENT_FLAGS(0)
}

#[cfg(windows)]
pub fn set_udp_dscp_tos(socket: &std::net::UdpSocket, tos: u8) -> bool {
    use std::os::windows::io::AsRawSocket;
    use windows::Win32::Networking::WinSock::{setsockopt, IPPROTO_IP, IP_TOS, SOCKET};

    let tos_val: i32 = i32::from(tos);
    let bytes = tos_val.to_ne_bytes();
    let res = unsafe {
        setsockopt(
            SOCKET(socket.as_raw_socket() as usize),
            IPPROTO_IP.0,
            IP_TOS,
            Some(&bytes),
        )
    };
    res == 0
}

#[cfg(windows)]
pub fn set_udp_dscp_ef(socket: &std::net::UdpSocket) -> bool {
    set_udp_dscp_tos(socket, 0xB8)
}

#[cfg(not(windows))]
pub fn wait_udp_readable(_socket: &std::net::UdpSocket, timeout_ms: i32) -> bool {
    let ms = timeout_ms.max(1) as u64;
    std::thread::sleep(std::time::Duration::from_millis(ms.min(5)));
    true
}

#[cfg(not(windows))]
pub fn set_udp_dscp_tos(_socket: &std::net::UdpSocket, _tos: u8) -> bool {
    false
}

#[cfg(not(windows))]
pub fn set_udp_dscp_ef(_socket: &std::net::UdpSocket) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::UdpSocket;

    #[test]
    fn wait_udp_readable_detects_idle_and_incoming_packet() {
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        rx.set_nonblocking(true).unwrap();
        let addr = rx.local_addr().unwrap();
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        tx.set_nonblocking(true).unwrap();
        let _ = set_udp_dscp_ef(&tx);

        assert!(!wait_udp_readable(&rx, 5));
        tx.send_to(&[1, 2, 3, 4], addr).unwrap();
        assert!(wait_udp_readable(&rx, 50));

        let mut buf = [0u8; 16];
        let (n, _) = rx.recv_from(&mut buf).unwrap();
        assert_eq!(n, 4);
        assert_eq!(&buf[..4], &[1, 2, 3, 4]);
    }
}

//! UDP transport for OSC.
//!
//! One dedicated thread owns the socket: it drains an outbound queue and blocks
//! on reads with a short timeout so it can notice shutdown. No async runtime is
//! needed for a single socket, and the UI stays a plain synchronous loop.

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::osc::{Arg, Packet, decode, encode};

/// Something that happened on the wire.
#[derive(Debug)]
pub enum Inbound {
    Message {
        address: String,
        args: Vec<Arg>,
        at: Instant,
    },
    /// Socket or decode failure. Carries already-formatted text because the
    /// UI only ever logs it.
    Error {
        text: String,
    },
    Sent {
        address: String,
        ok: bool,
    },
}

struct Outbound {
    address: String,
    args: Vec<Arg>,
}

pub struct Link {
    outbound: Sender<Outbound>,
    inbound: Receiver<Inbound>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub listen: SocketAddr,
    pub send_to: SocketAddr,
}

impl Link {
    pub fn spawn(listen: SocketAddr, send_to: SocketAddr) -> io::Result<Self> {
        let socket = UdpSocket::bind(listen)?;
        socket.set_read_timeout(Some(Duration::from_millis(50)))?;

        let (outbound_tx, outbound_rx) = channel::<Outbound>();
        let (inbound_tx, inbound_rx) = channel::<Inbound>();
        let stop = Arc::new(AtomicBool::new(false));

        let thread = {
            let stop = Arc::clone(&stop);
            thread::Builder::new()
                .name("osc".into())
                .spawn(move || run(socket, send_to, outbound_rx, inbound_tx, stop))?
        };

        Ok(Self {
            outbound: outbound_tx,
            inbound: inbound_rx,
            stop,
            thread: Some(thread),
            listen,
            send_to,
        })
    }

    /// Queue a message for the socket thread.
    pub fn send(&self, address: impl Into<String>, args: Vec<Arg>) -> bool {
        self.outbound
            .send(Outbound {
                address: address.into(),
                args,
            })
            .is_ok()
    }

    pub fn try_recv(&self) -> Option<Inbound> {
        self.inbound.try_recv().ok()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(
    socket: UdpSocket,
    send_to: SocketAddr,
    outbound: Receiver<Outbound>,
    inbound: Sender<Inbound>,
    stop: Arc<AtomicBool>,
) {
    let mut buf = [0u8; 4096];

    loop {
        while let Ok(message) = outbound.try_recv() {
            let bytes = encode(&Packet::message(message.address.clone(), message.args));
            let result = socket.send_to(&bytes, send_to);
            let event = Inbound::Sent {
                address: message.address,
                ok: result.is_ok(),
            };
            if inbound.send(event).is_err() {
                return;
            }
        }

        match socket.recv_from(&mut buf) {
            Ok((len, _from)) => {
                let at = Instant::now();
                match decode(&buf[..len]) {
                    Ok(Packet::Message(message)) => {
                        if inbound
                            .send(Inbound::Message {
                                address: message.address,
                                args: message.args,
                                at,
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                    Ok(Packet::Bundle(bundle)) => {
                        for packet in bundle.packets {
                            if let Packet::Message(message) = packet
                                && inbound
                                    .send(Inbound::Message {
                                        address: message.address,
                                        args: message.args,
                                        at,
                                    })
                                    .is_err()
                            {
                                return;
                            }
                        }
                    }
                    Err(err) => {
                        if inbound
                            .send(Inbound::Error {
                                text: format!("OSC decode: {err}"),
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(err) => {
                let text = format!("OSC receive: {err}");
                if inbound.send(Inbound::Error { text }).is_err() {
                    return;
                }
                thread::sleep(Duration::from_millis(200));
            }
        }

        if stop.load(Ordering::Relaxed) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, SocketAddrV4};

    fn loopback(port: u16) -> SocketAddr {
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port))
    }

    /// Pick a free local UDP port by binding to zero and reading it back.
    fn free_port() -> u16 {
        UdpSocket::bind(loopback(0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    #[test]
    fn sends_and_receives_a_message() {
        // A peer that will receive what the link sends.
        let peer = UdpSocket::bind(loopback(0)).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let peer_addr = peer.local_addr().unwrap();

        let listen = loopback(free_port());
        let link = Link::spawn(listen, peer_addr).unwrap();

        assert!(link.send("/avatar/parameters/pishock/codeon", vec![Arg::Bool(true)]));

        let mut buf = [0u8; 256];
        let (len, _) = peer.recv_from(&mut buf).expect("peer received nothing");
        let packet = decode(&buf[..len]).unwrap();
        match packet {
            Packet::Message(message) => {
                assert_eq!(message.address, "/avatar/parameters/pishock/codeon");
                assert_eq!(message.args, vec![Arg::Bool(true)]);
            }
            other => panic!("expected a message, got {other:?}"),
        }

        // And an inbound message reaches the receiver.
        let sender = UdpSocket::bind(loopback(0)).unwrap();
        let bytes = encode(&Packet::message(
            "/avatar/parameters/pishock/onoroff",
            vec![Arg::Bool(true)],
        ));
        sender.send_to(&bytes, listen).unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut seen = None;
        while Instant::now() < deadline {
            if let Some(Inbound::Message { address, args, .. }) = link.try_recv() {
                seen = Some((address, args));
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let (address, args) = seen.expect("no inbound message");
        assert_eq!(address, "/avatar/parameters/pishock/onoroff");
        assert_eq!(args, vec![Arg::Bool(true)]);
    }

    #[test]
    fn a_port_already_in_use_is_reported() {
        let holder = UdpSocket::bind(loopback(0)).unwrap();
        let addr = holder.local_addr().unwrap();
        assert!(Link::spawn(addr, addr).is_err());
    }

    #[test]
    fn a_bad_datagram_reports_an_error() {
        let listen = loopback(free_port());
        let sink = UdpSocket::bind(loopback(0)).unwrap();
        let link = Link::spawn(listen, sink.local_addr().unwrap()).unwrap();

        let sender = UdpSocket::bind(loopback(0)).unwrap();
        sender.send_to(b"not osc at all", listen).unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_error = false;
        while Instant::now() < deadline {
            if let Some(Inbound::Error { .. }) = link.try_recv() {
                saw_error = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_error, "malformed datagram was not reported");
    }
}

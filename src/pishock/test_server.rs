//! A local stand-in for the PiShock API, for tests only.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// A stand-in API: answers `/account` with `status` after `delay` and
/// everything else with 204, and reports each request, lowercased.
pub fn server(status: u16, delay: Duration) -> (String, Receiver<String>) {
    slow_server(status, delay, Duration::ZERO)
}

/// Like [`server`], but takes `operate_delay` to answer everything else.
pub fn slow_server(
    status: u16,
    delay: Duration,
    operate_delay: Duration,
) -> (String, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (seen, requests) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                head.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&head).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            let mut body = vec![0u8; length];
            let _ = stream.read_exact(&mut body);

            let checking = head.contains(" /account ");
            let body = String::from_utf8_lossy(&body).to_ascii_lowercase();
            if seen.send(head + &body).is_err() {
                return;
            }
            let status = if checking {
                std::thread::sleep(delay);
                status
            } else {
                std::thread::sleep(operate_delay);
                204
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nLocation: /elsewhere\r\nConnection: close\r\n{}\r\n",
                if status == 204 {
                    ""
                } else {
                    "Content-Length: 0\r\n"
                },
            );
        }
    });
    (base, requests)
}

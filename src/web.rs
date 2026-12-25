//! Answers a browser on this machine. Just enough for the page that makes the app and for the dashboard.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    time::Duration,
};

/// The path that a browser asks for.
pub fn asked(stream: &TcpStream) -> Option<String> {
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut lines = BufReader::new(stream.take(16 << 10)).lines().map_while(Result::ok);
    let first = lines.next()?;
    let path = first.strip_prefix("GET ")?.split(' ').next()?.to_owned();
    // A connection closed with something unread loses the answer.
    lines.find(String::is_empty).map(|_| path)
}

/// `kind` is such as `text/html`. The browser loads nothing from elsewhere, and runs nothing that stands in the page.
pub fn answer(mut stream: &TcpStream, status: &str, kind: &str, body: &str) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\n\
         Content-Security-Policy: default-src 'self'; style-src 'unsafe-inline'; form-action https:; frame-ancestors 'none'\r\n\
         X-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\nConnection: close",
        body.len()
    );
    // A browser that went away asks again.
    let _ = write!(stream, "{head}\r\n\r\n{body}");
}

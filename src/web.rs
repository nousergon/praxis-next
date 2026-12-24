//! Answers a browser on this machine. Just enough for the page that makes the app and for the dashboard.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    time::Duration,
};

/// What a browser asks for.
#[derive(Debug, PartialEq, Eq)]
pub struct Asked {
    pub path: String,
    /// The name it knows this machine by, without the port.
    pub host: String,
}

pub fn asked(stream: &TcpStream) -> Option<Asked> {
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut lines = BufReader::new(stream.take(16 << 10)).lines().map_while(Result::ok);
    let first = lines.next()?;
    let path = first.strip_prefix("GET ")?.split(' ').next()?.to_owned();
    let mut host = String::new();
    // A connection closed with something unread loses the answer.
    loop {
        let line = lines.next()?;
        if line.is_empty() {
            return Some(Asked { path, host });
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("host")
        {
            let value = value.trim();
            host = value.rsplit_once(':').map_or(value, |(host, _)| host).to_owned();
        }
    }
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

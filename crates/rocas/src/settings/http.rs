//! As much HTTP as the settings window needs, for this computer only.
//!
//! The page itself is public. Everything it asks for needs a secret that only
//! the window rocas opened knows: what is saved here can start programs.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::Duration;

/// More than any config file.
const MAX_BODY: usize = 1 << 20;
const MAX_HEAD: u64 = 16 << 10;
const TIMEOUT: Duration = Duration::from_secs(10);
/// Sent by the page's own script; other pages cannot send it.
const HEADER: &str = "x-rocas-token";

pub struct Server {
    pub listener: TcpListener,
    host: String,
    token: String,
}

pub struct Request {
    pub method: String,
    pub path: String,
    pub body: String,
    /// It carries the secret.
    pub trusted: bool,
}

pub struct Response {
    pub status: u16,
    pub kind: &'static str,
    pub body: Vec<u8>,
}

impl Response {
    pub fn json(status: u16, body: String) -> Self {
        Self {
            status,
            kind: "application/json",
            body: body.into_bytes(),
        }
    }

    /// An error for the user, in plain text.
    pub fn error(status: u16, text: impl Into<String>) -> Self {
        Self {
            status,
            kind: "text/plain; charset=utf-8",
            body: text.into().into_bytes(),
        }
    }
}

impl Server {
    /// Listens on a free port that only this computer can reach.
    pub fn start(token: String) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let host = listener.local_addr()?.to_string();
        Ok(Self { listener, host, token })
    }

    /// The address of the window. The part after `#` is never sent anywhere.
    pub fn url(&self) -> String {
        format!("http://{}/#{}", self.host, self.token)
    }

    /// Answers the one request on `stream`.
    pub fn answer(&self, stream: &TcpStream, handler: impl FnOnce(&Request) -> Response) {
        let respond = || -> io::Result<()> {
            stream.set_read_timeout(Some(TIMEOUT))?;
            stream.set_write_timeout(Some(TIMEOUT))?;
            let response = match self.read(stream)? {
                Ok(request) => handler(&request),
                Err(status) => Response::error(status, "bad request"),
            };
            write(stream, &response)
        };
        if let Err(error) = respond() {
            log::debug!("settings window: {error}");
        }
    }

    /// The request, or the status that refuses it.
    fn read(&self, stream: &TcpStream) -> io::Result<Result<Request, u16>> {
        let mut reader = BufReader::new(stream);
        let mut head = (&mut reader).take(MAX_HEAD);
        let mut line = String::new();
        head.read_line(&mut line)?;
        let mut words = line.split_whitespace();
        let (Some(method), Some(path)) = (words.next(), words.next()) else {
            return Ok(Err(400));
        };
        let (method, path) = (method.to_owned(), path.to_owned());

        let (mut length, mut trusted, mut host) = (0, false, false);
        loop {
            line.clear();
            if head.read_line(&mut line)? == 0 {
                return Ok(Err(400));
            }
            let Some((name, value)) = line.trim_end().split_once(':') else { break };
            let value = value.trim();
            match name.to_ascii_lowercase().as_str() {
                // Another name for this address means a web page plays tricks.
                "host" => host = value == self.host,
                "content-length" => match value.parse() {
                    Ok(bytes) if bytes <= MAX_BODY => length = bytes,
                    _ => return Ok(Err(413)),
                },
                HEADER => trusted = same(value, &self.token),
                _ => {},
            }
        }
        if !host {
            return Ok(Err(403));
        }
        if length > 0 && !trusted {
            return Ok(Err(403));
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        Ok(String::from_utf8(body)
            .map(|body| Request { method, path, body, trusted })
            .map_err(|_| 400))
    }
}

/// Compares without telling by its duration how much was right.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |sum, (a, b)| sum | (a ^ b))
            == 0
}

fn write(mut stream: &TcpStream, response: &Response) -> io::Result<()> {
    let reason = if response.status == 200 { "OK" } else { "Error" };
    let head = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: \
         no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: \
         no-referrer\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; \
         script-src 'unsafe-inline'; img-src data:; connect-src 'self'; frame-ancestors \
         'none'\r\nConnection: close\r\n\r\n",
        response.status,
        response.kind,
        response.body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&response.body)?;
    stream.flush()
}

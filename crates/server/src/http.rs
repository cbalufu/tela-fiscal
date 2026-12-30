//! Just enough HTTP/1.1 for programs on the same machine.
//!
//! `httparse` reads the head. Each connection carries one request, so there is
//! no question of where the next one starts. Size, time and the number of
//! connections are all limited, because any program here can connect.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;
use zeroize::Zeroizing;

use crate::problem::{ApiError, Code};

const MOST_CONNECTIONS: usize = 64;
const MOST_HEADERS: usize = 64;
const LONGEST_HEAD: usize = 16 * 1024;
/// Thousands of receipt lines.
const LONGEST_BODY: usize = 1024 * 1024;
/// For the whole request to arrive.
const REQUEST_TIME: Duration = Duration::from_secs(10);
const WRITE_TIME: Duration = Duration::from_secs(10);

/// These decide who is asking and what for, so two of one is refused.
const ONLY_ONCE: [&str; 6] = [
    "host",
    "origin",
    "authorization",
    "idempotency-key",
    "content-length",
    "transfer-encoding",
];

/// One whole request.
pub(crate) struct Request {
    pub(crate) method: String,
    pub(crate) path: String,
    /// Names are in lower case.
    headers: Vec<(String, String)>,
    /// It can hold an activation key, so it is wiped.
    pub(crate) body: Zeroizing<Vec<u8>>,
}

impl Request {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    let found = headers.iter().find(|(given, _)| given == name);
    found.map(|(_, value)| value.as_str())
}

/// What to answer. The body is always JSON.
#[derive(Debug)]
pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) body: Value,
}

/// Does the replying.
pub(crate) type Reply<'a> = &'a mut dyn FnMut(Response);

/// Answers requests for as long as the process runs. `handler` gets a way to
/// reply, so that it can do something after the reply is on its way.
pub(crate) fn serve<H>(listener: &TcpListener, handler: H)
where
    H: Fn(&Request, Reply<'_>) + Send + Sync + 'static,
{
    let handler = Arc::new(handler);
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            // Such as too many open files. Trying again at once would only spin.
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        let Some(place) = Place::take(&open) else {
            // Small enough to fit in the socket's buffer, so it doesn't wait.
            let _ = send(&stream, &ApiError::from(Code::TooBusy).into());
            continue;
        };
        let handler = Arc::clone(&handler);
        let answer = move || {
            // If the other side has gone, there is no one left to tell.
            let _ = connection(&stream, handler.as_ref());
            drop(place);
        };
        // Without a thread, the connection is simply dropped.
        let _ = std::thread::Builder::new().spawn(answer);
    }
}

/// One of the connections allowed at a time.
struct Place(Arc<AtomicUsize>);

impl Place {
    fn take(open: &Arc<AtomicUsize>) -> Option<Self> {
        let place = Self(Arc::clone(open));
        (open.fetch_add(1, Ordering::SeqCst) < MOST_CONNECTIONS).then_some(place)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn connection(stream: &TcpStream, handler: &dyn Fn(&Request, Reply<'_>)) -> io::Result<()> {
    let mut incoming = Incoming {
        stream,
        until: Instant::now().checked_add(REQUEST_TIME),
        buffer: Zeroizing::default(),
    };
    let request = match incoming.request() {
        Ok(request) => request,
        Err(Unread::Gone) => return Ok(()),
        Err(Unread::Refused(error)) => return write(stream, &error.into()),
    };
    let mut result = Ok(());
    handler(&request, &mut |response| result = write(stream, &response));
    result
}

/// Sends the answer, and waits a moment for the other side to take it.
fn write(stream: &TcpStream, response: &Response) -> io::Result<()> {
    send(stream, response)?;
    // Closing with bytes unread can make the other side lose the answer.
    let mut last = Incoming {
        stream,
        until: Instant::now().checked_add(Duration::from_secs(1)),
        buffer: Zeroizing::default(),
    };
    let mut scrap = [0; 4096];
    while matches!(last.read(&mut scrap), Ok(1..)) {}
    Ok(())
}

fn send(mut stream: &TcpStream, response: &Response) -> io::Result<()> {
    stream.set_write_timeout(Some(WRITE_TIME))?;
    let body = response.body.to_string();
    let ask = if response.status == 401 {
        "WWW-Authenticate: Bearer\r\n"
    } else {
        ""
    };
    let answer = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n{ask}\r\n{body}",
        response.status,
        reason(response.status),
        body.len()
    );
    stream.write_all(answer.as_bytes())?;
    stream.shutdown(Shutdown::Write)
}

const fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        413 => "Content Too Large",
        422 => "Unprocessable Content",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Internal Server Error",
    }
}

enum Unread {
    /// The other side left, so nothing can be answered.
    Gone,
    Refused(ApiError),
}

impl From<ApiError> for Unread {
    fn from(error: ApiError) -> Self {
        Self::Refused(error)
    }
}

fn malformed(what: &str) -> Unread {
    ApiError::new(Code::BadRequest, what).into()
}

/// A request that is still arriving.
struct Incoming<'a> {
    stream: &'a TcpStream,
    /// `None` if the clock can't count that far, which never happens.
    until: Option<Instant>,
    /// What has arrived and not been used yet.
    buffer: Zeroizing<Vec<u8>>,
}

impl Incoming<'_> {
    /// Reads what is there, but never waits past the deadline.
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let left = self
            .until
            .and_then(|until| until.checked_duration_since(Instant::now()))
            .filter(|left| !left.is_zero())
            .ok_or(io::ErrorKind::TimedOut)?;
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(into)
    }

    fn more(&mut self) -> Result<(), Unread> {
        let mut chunk = Zeroizing::new([0; 4096]);
        loop {
            return match self.read(chunk.as_mut()) {
                Ok(0) => Err(Unread::Gone),
                Ok(length) => {
                    self.buffer
                        .extend_from_slice(chunk.get(..length).unwrap_or_default());
                    Ok(())
                }
                Err(error) => match error.kind() {
                    io::ErrorKind::Interrupted => continue,
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => {
                        Err(ApiError::from(Code::RequestTimeout).into())
                    }
                    _ => Err(Unread::Gone),
                },
            };
        }
    }

    /// Takes this many bytes, once they are there.
    fn take(&mut self, length: usize) -> Result<Zeroizing<Vec<u8>>, Unread> {
        while self.buffer.len() < length {
            self.more()?;
        }
        let rest = Zeroizing::new(self.buffer.split_off(length));
        Ok(std::mem::replace(&mut self.buffer, rest))
    }

    fn request(&mut self) -> Result<Request, Unread> {
        let (length, method, path, headers) = loop {
            if let Some(head) = head(&self.buffer)? {
                break head;
            }
            if self.buffer.len() >= LONGEST_HEAD {
                return Err(ApiError::from(Code::TooLarge).into());
            }
            self.more()?;
        };
        self.take(length)?;
        for name in ONLY_ONCE {
            if headers.iter().filter(|(given, _)| given == name).count() > 1 {
                return Err(malformed(&format!("there is more than one {name} header")));
            }
        }
        if header(&headers, "expect").is_some_and(|it| it.eq_ignore_ascii_case("100-continue")) {
            // Older .NET waits for this before it sends the body.
            let mut stream = self.stream;
            stream
                .set_write_timeout(Some(WRITE_TIME))
                .and_then(|()| stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n"))
                .map_err(|_| Unread::Gone)?;
        }
        let body = match (
            header(&headers, "content-length"),
            header(&headers, "transfer-encoding"),
        ) {
            (None, None) => Zeroizing::default(),
            (Some(length), None) => {
                if length.is_empty() || !length.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(malformed("the Content-Length header isn't a number"));
                }
                // One that doesn't fit in a number is too large as well.
                let length = length.parse().unwrap_or(usize::MAX);
                if length > LONGEST_BODY {
                    return Err(ApiError::from(Code::TooLarge).into());
                }
                self.take(length)?
            }
            (None, Some(coding)) if coding.eq_ignore_ascii_case("chunked") => self.chunks()?,
            _ => {
                return Err(malformed(
                    "send the body with either Content-Length or chunked encoding",
                ));
            }
        };
        Ok(Request {
            method,
            path,
            headers,
            body,
        })
    }

    /// Reads a body in chunks, which is how .NET sends JSON.
    fn chunks(&mut self) -> Result<Zeroizing<Vec<u8>>, Unread> {
        let mut body = Zeroizing::new(Vec::new());
        loop {
            let (start, size) = match httparse::parse_chunk_size(&self.buffer) {
                Ok(httparse::Status::Complete(chunk)) => chunk,
                Ok(httparse::Status::Partial) if self.buffer.len() < LONGEST_HEAD => {
                    self.more()?;
                    continue;
                }
                _ => return Err(malformed("a chunk of the body has no size")),
            };
            if size == 0 {
                // Only trailers can follow, and none of them matter here.
                return Ok(body);
            }
            let size = usize::try_from(size).unwrap_or(usize::MAX);
            if body.len().saturating_add(size) > LONGEST_BODY {
                return Err(ApiError::from(Code::TooLarge).into());
            }
            self.take(start)?;
            body.extend_from_slice(&self.take(size)?);
            if self.take(2)?.as_slice() != b"\r\n" {
                return Err(malformed("a chunk of the body has the wrong size"));
            }
        }
    }
}

type Head = (usize, String, String, Vec<(String, String)>);

/// Reads the request line and headers, if all of them are there.
fn head(buffer: &[u8]) -> Result<Option<Head>, Unread> {
    let mut headers = [httparse::EMPTY_HEADER; MOST_HEADERS];
    let mut parsed = httparse::Request::new(&mut headers);
    let length = match parsed.parse(buffer) {
        Ok(httparse::Status::Complete(length)) => length,
        Ok(httparse::Status::Partial) => return Ok(None),
        Err(_) => return Err(malformed("this is not an HTTP/1.1 request")),
    };
    let headers = parsed
        .headers
        .iter()
        .map(|header| {
            let value = std::str::from_utf8(header.value).ok()?;
            Some((header.name.to_ascii_lowercase(), value.trim().to_owned()))
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| malformed("a header isn't plain text"))?;
    Ok(Some((
        length,
        parsed.method.unwrap_or_default().to_owned(),
        parsed.path.unwrap_or_default().to_owned(),
        headers,
    )))
}

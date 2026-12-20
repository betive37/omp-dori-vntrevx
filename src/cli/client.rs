//! The CLI side of the control socket: one connection, one request, bounded waits.

use std::fmt;
use std::io::ErrorKind;
#[cfg(unix)]
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::proto::{self, ErrorBody, MAX_LINE, Request, Response};
use crate::sys::fs::FsError;

/// Connecting must succeed within this time.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// An inline body fills one window; the envelope can spill into the next.
const FOLLOW_BUFFER: usize = 64 * 1024;

/// A call failed.
#[derive(Debug)]
pub(crate) enum ClientError {
    /// Nothing answers on the socket.
    NoHub,
    Io(std::io::Error),
    /// The hub ended the connection without answering the request it was sent.
    Closed,
    Protocol(String),
    Remote(ErrorBody),
    /// The socket's directory is not the owner's private one; nothing was sent.
    Unsafe(String),
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoHub => f.write_str("the hub is not running"),
            Self::Io(e) => write!(f, "control socket: {e}"),
            Self::Closed => f.write_str("control socket: the hub closed the connection"),
            Self::Protocol(e) => write!(f, "control socket: {e}"),
            Self::Remote(body) => f.write_str(&body.message),
            Self::Unsafe(e) => write!(f, "control socket not used: {e}"),
        }
    }
}

/// Refuses a socket whose directory is not the owner's private one (DESIGN 8): another user who
/// created it first must never receive a request. A missing directory means no hub.
pub(crate) fn check_socket(path: &Path) -> Result<(), ClientError> {
    let dir = path.parent().unwrap_or_else(|| Path::new("/"));
    match crate::sys::fs::check_private_dir(dir) {
        Ok(()) => Ok(()),
        Err(FsError::Io { source, .. }) if source.kind() == ErrorKind::NotFound => {
            Err(ClientError::NoHub)
        }
        Err(e) => Err(ClientError::Unsafe(e.to_string())),
    }
}

/// The launch token this process carries, when it runs inside a session the hub started.
pub(crate) fn launch_token() -> Option<String> {
    std::env::var("CATALY_LAUNCH")
        .ok()
        .filter(|t| !t.is_empty())
}

/// Only JSON output without a history filter can skip building the item.
pub(super) enum FollowItem<'a> {
    Json(&'a str),
    Decoded(Value, Option<&'a str>),
}

/// Validate the same strings, numbers and nesting as `Value`, without retaining
/// a tree or copying the decoded body. `IgnoredAny` skips some of those checks.
struct Checked;

/// A single escape (often a trailing newline) makes serde copy the whole
/// preceding string. In the hub's sorted event shape, omit only a literal
/// run inside the open body string from validation. Keep the number, both
/// quotes, every escape and all structural bytes for the regular decoder.
fn checked_item(wire: &str, prefix: &str) -> serde_json::Result<ItemReply<Checked>> {
    if wire.len() >= 8192
        && let Some(body) = wire
            .strip_prefix(prefix)
            .and_then(|item| item.strip_prefix(r#"{"at_ms":"#))
            .and_then(|at| {
                at.trim_start_matches(|c: char| c == '-' || c.is_ascii_digit())
                    .strip_prefix(r#","body":""#)
            })
    {
        let plain = proto::plain_json_bytes(body.as_bytes());
        let mut compact = [0; 512];
        let len = wire.len() - plain;
        if let Some(sample) = compact.get_mut(..len) {
            let (header, tail) = sample.split_at_mut(wire.len() - body.len());
            header.copy_from_slice(wire.as_bytes().split_at(header.len()).0);
            tail.copy_from_slice(body.as_bytes().split_at(plain).1);
            return serde_json::from_slice(sample);
        }
    }
    serde_json::from_str(wire)
}

impl<'de> serde::Deserialize<'de> for Checked {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        de.deserialize_any(Self)
    }
}

impl<'de> serde::de::Visitor<'de> for Checked {
    type Value = Self;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self, A::Error> {
        while seq.next_element::<Self>()?.is_some() {}
        Ok(self)
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self, A::Error> {
        while map.next_entry::<Self, Self>()?.is_some() {}
        Ok(self)
    }
}

// Count the envelope towards serde's recursion limit on both paths.
// Extra fields must go through Response, never into the borrowed item.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemReply<T> {
    #[serde(rename = "v")]
    _v: u32,
    #[serde(rename = "id")]
    _id: u64,
    item: Option<T>,
}

// Both bounded reads allow one byte past the payload for the newline.
// Without it, the bytes could be a valid reply followed by more of the same line.
fn check_reply_length(line: &[u8]) -> Result<(), ClientError> {
    if line.len() > MAX_LINE && !line.ends_with(b"\n") {
        return Err(ClientError::Protocol("bad reply: line over 1 MiB".into()));
    }
    Ok(())
}

pub(crate) struct Client {
    #[cfg(unix)]
    reader: BufReader<UnixStream>,
    #[cfg(windows)]
    wire: WindowsClient,
    next_id: u64,
    launch: Option<String>,
}

impl Client {
    pub(crate) fn connect(path: &Path) -> Result<Self, ClientError> {
        check_socket(path)?;
        #[cfg(unix)]
        let reader = {
            let stream = UnixStream::connect(path).map_err(connect_error)?;
            stream
                .set_write_timeout(Some(CONNECT_TIMEOUT))
                .map_err(closed_or_io)?;
            BufReader::new(stream)
        };
        Ok(Self {
            #[cfg(unix)]
            reader,
            #[cfg(windows)]
            wire: WindowsClient::connect(path).map_err(connect_error)?,
            next_id: 1,
            launch: launch_token(),
        })
    }

    fn send(&mut self, method: &str, params: impl serde::Serialize) -> Result<u64, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        let request = Request {
            v: proto::VERSION,
            id,
            method,
            params,
            launch: self.launch.as_deref(),
        };
        let mut line =
            serde_json::to_string(&request).map_err(|e| ClientError::Protocol(e.to_string()))?;
        line.push('\n');
        #[cfg(unix)]
        self.reader
            .get_mut()
            .write_all(line.as_bytes())
            .map_err(closed_or_io)?;
        #[cfg(windows)]
        self.wire.send(&line).map_err(closed_or_io)?;
        Ok(id)
    }

    /// Reads one response line; `None` at end of stream. `timeout: None` waits without a bound (only
    /// for following events, which the owner ends).
    fn receive<'a>(
        &mut self,
        timeout: Option<Duration>,
        line: &'a mut Vec<u8>,
    ) -> Result<Option<&'a [u8]>, ClientError> {
        line.clear();
        let limit = u64::try_from(MAX_LINE).unwrap_or(u64::MAX) + 1;
        #[cfg(unix)]
        let read = {
            self.set_read_timeout(timeout)?;
            (&mut self.reader).take(limit).read_until(b'\n', line)
        };
        #[cfg(windows)]
        let read = self.wire.read_line(timeout, limit, line);
        let read = read.map_err(read_error)?;
        check_reply_length(line)?;
        Ok((read != 0).then_some(line))
    }

    fn decode_response(line: &[u8]) -> Result<Response, ClientError> {
        let response: Response = serde_json::from_slice(line)
            .map_err(|e| ClientError::Protocol(format!("bad reply: {e}")))?;
        if response.v != proto::VERSION {
            return Err(ClientError::Protocol(format!(
                "the hub speaks control protocol v{} and this cataly v{}; restart the hub",
                response.v,
                proto::VERSION
            )));
        }
        Ok(response)
    }

    #[cfg(unix)]
    fn set_read_timeout(&self, timeout: Option<Duration>) -> Result<(), ClientError> {
        if let Err(e) = self.reader.get_ref().set_read_timeout(timeout) {
            // macOS refuses socket options with EINVAL once the hub has closed its end.
            // The next read can still return what the hub sent before closing.
            if rustix::io::Errno::from_io_error(&e) != Some(rustix::io::Errno::INVAL) {
                return Err(read_error(e));
            }
        }
        Ok(())
    }

    /// One request, one reply.
    pub(crate) fn call(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ClientError> {
        let id = self.send(method, params)?;
        let mut line = Vec::new();
        loop {
            let reply = self
                .receive(Some(timeout), &mut line)?
                .ok_or(ClientError::Closed)?;
            let response = Self::decode_response(reply)?;
            if response.id != id && response.id != 0 {
                continue;
            }
            if let Some(err) = response.err {
                return Err(ClientError::Remote(err));
            }
            return Ok(response.ok.unwrap_or(Value::Null));
        }
    }

    // Only borrow the exact Response::item envelope. All other frames use
    // the regular decoder, including its version and remote error handling.
    fn follow_item<'a>(
        reply: &'a [u8],
        id: u64,
        prefix: &str,
        raw_only: bool,
    ) -> Result<Option<FollowItem<'a>>, ClientError> {
        if let Ok(wire) = str::from_utf8(reply)
            && let Some(json) = wire
                .strip_prefix(prefix)
                .and_then(|s| s.strip_suffix("}\n"))
        {
            if raw_only {
                if let Ok(frame) = checked_item(wire, prefix) {
                    return Ok(frame.item.map(|_| FollowItem::Json(json)));
                }
            } else if let Ok(frame) = serde_json::from_str::<ItemReply<Value>>(wire) {
                return Ok(frame
                    .item
                    .map(|value| FollowItem::Decoded(value, Some(json))));
            }
        }
        let response = Self::decode_response(reply)?;
        if response.id != id && response.id != 0 {
            return Ok(None);
        }
        if let Some(err) = response.err {
            return Err(ClientError::Remote(err));
        }
        Ok(response.item.map(|value| FollowItem::Decoded(value, None)))
    }

    /// Streams items until EOF or `each` returns false.
    pub(super) fn follow<E: From<ClientError>>(
        &mut self,
        method: &str,
        params: proto::EventsParams,
        raw_only: bool,
        mut each: impl FnMut(FollowItem<'_>) -> Result<bool, E>,
    ) -> Result<(), E> {
        let id = self.send(method, params)?;
        let prefix = format!(r#"{{"v":{},"id":{id},"item":"#, proto::VERSION);
        let mut deliver = |reply: &[u8]| match Self::follow_item(reply, id, &prefix, raw_only)? {
            Some(item) => each(item),
            None => Ok(true),
        };
        #[cfg(unix)]
        {
            // Only a preceding call (e.g. --since) can have set a read deadline.
            if id != 1 {
                self.set_read_timeout(None)?;
            }
            follow_lines(&mut self.reader, &mut deliver)
        }
        #[cfg(windows)]
        {
            let mut line = Vec::new();
            while let Some(reply) = self.receive(None, &mut line)? {
                if !deliver(reply)? {
                    break;
                }
                if line.capacity() > 2 * FOLLOW_BUFFER && self.wire.reader.buffer().is_empty() {
                    line.clear();
                    line.shrink_to(FOLLOW_BUFFER);
                }
            }
            Ok(())
        }
    }
}

/// Read into the line storage itself. Large reads bypass the socket's small
/// `BufReader` once any replies buffered by a preceding `--since` call are gone.
#[cfg(unix)]
fn follow_lines<E: From<ClientError>>(
    reader: &mut BufReader<impl Read>,
    mut deliver: impl FnMut(&[u8]) -> Result<bool, E>,
) -> Result<(), E> {
    // Idle and short-event streams need no extra storage. The first split
    // frame's prefix is already scanned; leave room for at least one new byte.
    let mut pending = loop {
        let bytes = match reader.fill_buf() {
            Ok([]) => return Ok(()),
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(read_error(e).into()),
        };
        let mut rest = bytes;
        let len = rest.skip_until(b'\n').map_err(read_error)?;
        let line = bytes.split_at(len).0;
        if !line.ends_with(b"\n") {
            break len.min(FOLLOW_BUFFER - 1);
        }
        if !deliver(line)? {
            return Ok(());
        }
        reader.consume(len);
    };

    let mut buf = vec![0; FOLLOW_BUFFER];
    buf.split_at_mut(pending)
        .0
        .copy_from_slice(reader.buffer().split_at(pending).0);
    reader.consume(pending);
    loop {
        let (partial, free) = buf.split_at_mut(pending);
        let read = match reader.read(free) {
            Ok(0) => {
                if !partial.is_empty() {
                    deliver(partial)?;
                }
                return Ok(());
            }
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(read_error(e).into()),
        };
        let end = pending + read;
        // The unfinished prefix has already been scanned for newlines.
        let mut lines = buf.split_at(end).0;
        let mut fresh = lines.split_at(pending).1;
        while !fresh.is_empty() {
            fresh.skip_until(b'\n').map_err(read_error)?;
            let (line, rest) = lines.split_at(lines.len() - fresh.len());
            if !line.ends_with(b"\n") {
                break;
            }
            if !deliver(line)? {
                return Ok(());
            }
            lines = rest;
        }
        pending = lines.len();
        if pending == buf.len() {
            // Append only the remaining bytes of a long frame. Growing a
            // zero-filled read buffer would fault in pages we never received.
            let remaining = u64::try_from(MAX_LINE + 1 - pending).unwrap_or(u64::MAX);
            reader
                .by_ref()
                .take(remaining)
                .read_until(b'\n', &mut buf)
                .map_err(read_error)?;
            check_reply_length(&buf)?;
            if !deliver(&buf)? {
                return Ok(());
            }
            buf.truncate(pending);
            pending = 0;
        } else if pending != 0 && pending < end {
            buf.copy_within(end - pending..end, 0);
        }
        // Reuse the allocation while the next frame is already arriving, but
        // don't pin a rare, heavily escaped frame across a live wait.
        if pending == 0 && buf.capacity() > 2 * FOLLOW_BUFFER && reader.buffer().is_empty() {
            buf.shrink_to_fit();
        }
    }
}

fn read_error(e: std::io::Error) -> ClientError {
    match e.kind() {
        ErrorKind::WouldBlock | ErrorKind::TimedOut => {
            ClientError::Protocol("no answer from the hub in time".into())
        }
        _ => closed_or_io(e),
    }
}

fn connect_error(e: std::io::Error) -> ClientError {
    match e.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => ClientError::NoHub,
        _ => ClientError::Io(e),
    }
}

/// A socket error that means the hub ended the connection is [`ClientError::Closed`], the same on
/// every platform: Linux reports it as EPIPE or ECONNRESET, while macOS can also report a write,
/// a shutdown or a socket option on a connection its peer closed as EINVAL or ENOTCONN. Every other
/// error, and any error std made itself rather than the socket, stays [`ClientError::Io`].
fn closed_or_io(e: std::io::Error) -> ClientError {
    #[cfg(unix)]
    use rustix::io::Errno;
    #[cfg(unix)]
    let closed = Errno::from_io_error(&e).is_some_and(|errno| {
        [
            Errno::PIPE,
            Errno::CONNRESET,
            Errno::CONNABORTED,
            Errno::NOTCONN,
            Errno::INVAL,
        ]
        .contains(&errno)
    });
    #[cfg(windows)]
    let closed = matches!(
        e.kind(),
        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
    ) || matches!(e.raw_os_error(), Some(232 | 233));
    if closed {
        ClientError::Closed
    } else {
        ClientError::Io(e)
    }
}

#[cfg(windows)]
struct WindowsClient {
    reader: tokio::io::BufReader<crate::sys::pipe::Client>,
    runtime: Option<tokio::runtime::Runtime>,
}

#[cfg(windows)]
impl WindowsClient {
    fn connect(path: &Path) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let pipe = windows_block_on(&runtime, async {
            tokio::time::timeout(CONNECT_TIMEOUT, crate::sys::pipe::connect(path)).await?
        });
        match pipe {
            Ok(pipe) => Ok(Self {
                reader: tokio::io::BufReader::new(pipe),
                runtime: Some(runtime),
            }),
            Err(e) => {
                runtime.shutdown_background();
                Err(e)
            }
        }
    }

    fn send(&mut self, line: &str) -> std::io::Result<()> {
        use tokio::io::AsyncWriteExt as _;
        let runtime = self
            .runtime
            .as_ref()
            .ok_or_else(|| std::io::Error::other("no control runtime"))?;
        windows_block_on(runtime, async {
            tokio::time::timeout(
                CONNECT_TIMEOUT,
                self.reader.get_mut().write_all(line.as_bytes()),
            )
            .await?
        })
    }

    fn read_line(
        &mut self,
        timeout: Option<Duration>,
        limit: u64,
        line: &mut Vec<u8>,
    ) -> std::io::Result<usize> {
        use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _};
        let runtime = self
            .runtime
            .as_ref()
            .ok_or_else(|| std::io::Error::other("no control runtime"))?;
        windows_block_on(runtime, async {
            let mut bounded = (&mut self.reader).take(limit);
            let read = bounded.read_until(b'\n', line);
            if let Some(timeout) = timeout {
                tokio::time::timeout(timeout, read).await?
            } else {
                read.await
            }
        })
    }
}

#[cfg(windows)]
impl Drop for WindowsClient {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// A synchronous CLI call can also be made from the installer runtime. Do not nest runtimes.
#[cfg(windows)]
fn windows_block_on<T: Send>(
    runtime: &tokio::runtime::Runtime,
    work: impl Future<Output = std::io::Result<T>> + Send,
) -> std::io::Result<T> {
    if tokio::runtime::Handle::try_current().is_err() {
        return runtime.block_on(work);
    }
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("cataly-control-client".into())
            .spawn_scoped(scope, || runtime.block_on(work))?
            .join()
            .map_err(|_| std::io::Error::other("control client stopped"))?
    })
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn a_socket_outside_a_private_directory_is_never_used() {
        let scratch = crate::sys::fs::tests::scratch("client");
        assert!(check_socket(&scratch.join("hub.sock")).is_ok());
        assert!(matches!(
            check_socket(&scratch.join("absent/hub.sock")),
            Err(ClientError::NoHub)
        ));
        let open = scratch.join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(
            check_socket(&open.join("hub.sock")),
            Err(ClientError::Unsafe(_))
        ));
        let link = scratch.join("link");
        std::os::unix::fs::symlink(&*scratch, &link).unwrap();
        assert!(matches!(
            check_socket(&link.join("hub.sock")),
            Err(ClientError::Unsafe(_))
        ));
        assert!(matches!(
            Client::connect(&open.join("hub.sock")),
            Err(ClientError::Unsafe(_))
        ));
    }

    /// Each errno a platform gives for a connection its peer closed reads as closed without an
    /// answer, so `cataly update` waits for the hub's end on macOS as on Linux.
    #[test]
    fn a_peer_close_reads_the_same_on_every_platform() {
        use rustix::io::Errno;
        for errno in [
            Errno::PIPE,
            Errno::CONNRESET,
            Errno::CONNABORTED,
            Errno::NOTCONN,
            Errno::INVAL,
        ] {
            let e = std::io::Error::from_raw_os_error(errno.raw_os_error());
            let got = closed_or_io(e);
            assert!(matches!(got, ClientError::Closed), "{errno:?}: {got}");
            assert_eq!(
                got.to_string(),
                "control socket: the hub closed the connection"
            );
        }
        for errno in [Errno::ACCESS, Errno::NOBUFS, Errno::BADF] {
            let e = std::io::Error::from_raw_os_error(errno.raw_os_error());
            assert!(matches!(closed_or_io(e), ClientError::Io(_)), "{errno:?}");
        }
        // std's own refusal, not the socket's, is never taken for a close.
        let own = std::io::Error::new(ErrorKind::InvalidInput, "zero duration");
        assert!(matches!(closed_or_io(own), ClientError::Io(_)));
    }

    // Queue the hub's replies before following, with EOF after them. Its reading half
    // stays open so the client's request can still be sent.
    fn scripted_hub(replies: &str) -> (Client, UnixStream) {
        let (stream, mut peer) = UnixStream::pair().unwrap();
        peer.write_all(replies.as_bytes()).unwrap();
        peer.shutdown(std::net::Shutdown::Write).unwrap();
        let client = Client {
            reader: BufReader::new(stream),
            next_id: 1,
            launch: None,
        };
        (client, peer)
    }

    fn event_value() -> Value {
        serde_json::json!({
            "id": 7,
            "at_ms": 0,
            "job": "p",
            "subject": "",
            "kind": "probe.fired",
            "severity": "info",
            "text": "condition met",
            "body": "details",
            "urgent": false,
            "dry": false
        })
    }

    #[test]
    fn events_follow_exits_on_closed_output_pipe() {
        use super::super::follow_events;
        use crate::proto::EventsParams;
        let event = event_value();
        let stream = Response::item(1, event.clone()).to_line() + "not a reply\n";
        // With --since, the client first fixes the newest event and the first matching one,
        // then the follow stream delivers the range.
        let page = serde_json::json!({ "events": [event] });
        let history = Response::ok(1, page.clone()).to_line()
            + &Response::ok(2, page).to_line()
            + &Response::item(3, event.clone()).to_line()
            + "not a reply\n";
        for as_json in [false, true] {
            for (replies, params) in [
                (&stream, EventsParams::default()),
                (
                    &history,
                    EventsParams {
                        since_ms: Some(0),
                        ..EventsParams::default()
                    },
                ),
            ] {
                let (mut client, _peer) = scripted_hub(replies);
                let (consumer, mut output) = std::io::pipe().unwrap();
                drop(consumer);
                // A valid event hits the closed pipe; the following invalid frame must not
                // be consumed. This also covers a --since range delivered by the stream.
                assert!(follow_events(&mut client, params.clone(), as_json, &mut output).is_ok());

                // Buffered output may fail only on flush, rather than on write.
                let (mut client, _peer) = scripted_hub(replies);
                let (consumer, output) = std::io::pipe().unwrap();
                drop(consumer);
                let mut output = std::io::BufWriter::new(output);
                assert!(follow_events(&mut client, params, as_json, &mut output).is_ok());
            }
        }
    }

    #[test]
    fn events_follow_preserves_stream_end_and_faults() {
        use super::super::{Failure, follow_events};
        use crate::proto::EventsParams;
        let event = event_value();
        let first = Response::item(1, event.clone()).to_line();
        for as_json in [false, true] {
            for tail in [
                String::new(),
                "not a reply\n".into(),
                Response::err(1, proto::code::BAD_REQUEST, "cannot follow").to_line(),
            ] {
                let (mut client, _peer) = scripted_hub(&(first.clone() + &tail));
                let mut output = Vec::new();
                let result =
                    follow_events(&mut client, EventsParams::default(), as_json, &mut output);
                if tail.is_empty() {
                    assert!(result.is_ok());
                } else if tail == "not a reply\n" {
                    assert!(matches!(
                        result,
                        Err(Failure::Client(ClientError::Protocol(message))) if message.starts_with("bad reply:")
                    ));
                } else {
                    assert!(matches!(
                        result,
                        Err(Failure::Client(ClientError::Remote(body))) if body.message == "cannot follow"
                    ));
                }
                if as_json {
                    assert_eq!(serde_json::from_slice::<Value>(&output).unwrap(), event);
                } else {
                    assert_eq!(
                        String::from_utf8(output).unwrap(),
                        "#7 1970-01-01T00:00:00Z info      condition met\n    body: cataly events --body 7\n"
                    );
                }
            }
        }
    }

    #[test]
    fn events_follow_emits_one_clean_json_line_per_item() {
        use super::super::follow_events;
        use crate::proto::EventsParams;
        let mut first = event_value();
        first["body"] = Value::String("한글\n\\\"".repeat(128));
        let mut next = event_value();
        next["id"] = Value::from(8);
        next.as_object_mut().unwrap().remove("body");
        let expected = format!("{first}\n{next}\n");
        let replies = Response::item(1, first).to_line() + &Response::item(1, next).to_line();
        let (mut client, _peer) = scripted_hub(&replies);
        let mut output = Vec::new();
        assert!(follow_events(&mut client, EventsParams::default(), true, &mut output).is_ok());
        assert_eq!(output, expected.as_bytes());
    }

    #[test]
    fn events_follow_never_prints_envelope_fields_as_item_json() {
        use super::super::{Failure, follow_events};
        use crate::proto::EventsParams;
        let replies = concat!(
            "{\"v\":1,\"id\":1,\"item\":null}\n",
            "{\"v\":1,\"id\":9,\"item\":{\"id\":99}}\n",
            "{\"v\":1,\"id\":9,\"err\":{\"code\":\"bad\",\"message\":\"stale\"}}\n",
            "{\"v\":1,\"id\":1,\"item\":{\"id\":7},\"extra\":42}\n",
            "{\"item\":{\"id\":8},\"id\":1,\"v\":1}\n",
            "{\"v\":1,\"id\":1,\"item\":{\"id\":9},\"err\":{\"code\":\"bad\",\"message\":\"stop\"}}\n",
        );
        let (mut client, _peer) = scripted_hub(replies);
        let mut output = Vec::new();
        let result = follow_events(&mut client, EventsParams::default(), true, &mut output);
        assert!(matches!(
            result,
            Err(Failure::Client(ClientError::Remote(body))) if body.message == "stop"
        ));
        assert_eq!(output, b"{\"id\":7}\n{\"id\":8}\n");
    }

    #[test]
    fn follow_preserves_split_frames_and_an_unterminated_tail() {
        let body = "한글".repeat(25_000);
        let large = format!("{{\"body\":\"{body}\"}}\n");
        let stream = format!("1\n{large}2\n3");
        for split in [1, 2, 15, 65_535, 65_536, 65_537, stream.len() - 1] {
            let (head, tail) = stream.as_bytes().split_at(split);
            let mut reader = BufReader::new(head.chain(tail));
            let mut expected = ["1\n", &large, "2\n", "3"].into_iter();
            follow_lines(&mut reader, |line| {
                assert_eq!(line, expected.next().unwrap().as_bytes());
                Ok::<_, ClientError>(true)
            })
            .unwrap();
            assert_eq!(expected.next(), None);
        }
    }

    #[test]
    fn follow_never_splits_one_oversized_line_into_two_replies() {
        let mut payload = String::from(r#"{"v":1,"id":1,"item":7}"#);
        payload.push_str(&" ".repeat(MAX_LINE - payload.len()));
        let second = r#"{"v":1,"id":1,"item":8}"#;
        for (tail, expected) in [
            (String::new(), vec![7]),
            (format!("\n{second}\n"), vec![7, 8]),
            (" ".into(), vec![]),
            (" \n".into(), vec![]),
            (format!(" {second}\n"), vec![]),
        ] {
            let mut reader = BufReader::new(payload.as_bytes().chain(tail.as_bytes()));
            let mut items = Vec::new();
            let result = follow_lines(&mut reader, |line| {
                let item = Client::decode_response(line)?.item.unwrap();
                items.push(item.as_i64().unwrap());
                Ok::<_, ClientError>(true)
            });
            if expected.is_empty() {
                assert!(matches!(result, Err(ClientError::Protocol(_))));
            } else {
                result.unwrap();
            }
            assert_eq!(items, expected, "{tail:?}");
        }
    }

    #[test]
    fn follow_counts_the_envelope_in_the_json_nesting_limit() {
        let prefix = r#"{"v":1,"id":1,"item":"#;
        for depth in [125, 126, 127] {
            let arrays = "[".repeat(depth) + "0" + &"]".repeat(depth);
            let item = format!(r#"{{"nested":{arrays}}}"#);
            let line = format!("{prefix}{item}}}\n");
            let expected = Client::decode_response(line.as_bytes());
            for raw_only in [false, true] {
                let got = Client::follow_item(line.as_bytes(), 1, prefix, raw_only);
                match &expected {
                    Ok(_) => assert!(matches!(
                        got,
                        Ok(Some(FollowItem::Json(raw) | FollowItem::Decoded(_, Some(raw))))
                            if raw == item
                    )),
                    Err(want) => assert!(matches!(
                        got,
                        Err(err) if err.to_string() == want.to_string()
                    )),
                }
            }
        }
    }

    #[test]
    fn events_follow_json_checks_nested_values_before_printing() {
        use super::super::{Failure, follow_events};
        use crate::proto::EventsParams;
        let frame = |item: &str| format!("{{\"v\":1,\"id\":1,\"item\":{item}}}\n");
        let good = r#"{"a":[true,false,null,-1,1e308,"\ud83d\ude00"],"n":18446744073709551616}"#;
        let deep = "[".repeat(140) + &"]".repeat(140);
        for bad in [
            r#"{"body":"\ud800"}"#,
            r#"{"\udc00":0}"#,
            r#"{"a":[1e999]}"#,
            &deep,
        ] {
            let (mut client, _peer) = scripted_hub(&(frame(good) + &frame(bad)));
            let mut output = Vec::new();
            let result = follow_events(&mut client, EventsParams::default(), true, &mut output);
            assert!(matches!(
                result,
                Err(Failure::Client(ClientError::Protocol(message))) if message.starts_with("bad reply:")
            ));
            assert_eq!(output, format!("{good}\n").as_bytes(), "{bad}");
        }
    }

    #[test]
    fn large_body_validation_preserves_escaped_and_malformed_frames() {
        let body = "가".repeat(4096);
        for at in ["-1", "0", "9223372036854775807", "", "--7", "01"] {
            for suffix in [
                r#"\n","id":8}"#,
                r#"\ud83d\ude00"}"#,
                r#"\ud800"}"#,
                r#"\x30"}"#,
                r#"","id":1e999}"#,
                r#""},"extra":1"#,
                "\u{1}\"}",
                "\"}",
                "",
            ] {
                let json = format!(r#"{{"at_ms":{at},"body":"{body}{suffix}"#);
                assert_eq!(
                    checked_item(
                        &format!("{{\"v\":1,\"id\":1,\"item\":{json}}}\n"),
                        r#"{"v":1,"id":1,"item":"#
                    )
                    .is_ok(),
                    serde_json::from_str::<Value>(&json).is_ok(),
                    "{at} {suffix:?}"
                );
            }
        }
    }

    #[test]
    fn events_follow_reports_other_output_errors() {
        use super::super::{Failure, follow_events};
        use crate::proto::EventsParams;
        let replies = Response::item(1, event_value()).to_line();
        for as_json in [false, true] {
            let (mut client, _peer) = scripted_hub(&replies);
            let mut output = std::fs::File::open("/dev/null").unwrap();
            let result = follow_events(&mut client, EventsParams::default(), as_json, &mut output);
            assert!(matches!(
                result,
                Err(Failure::Refused(message)) if message.starts_with("stdout:")
            ));
        }
    }
}

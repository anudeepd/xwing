//! Zero-copy file responses for the HTTP/1.1 listener.
//!
//! Hyper owns the connection socket, so a handler cannot call `sendfile(2)`
//! directly. This module arms a per-connection slot with the file range; the
//! transport wrapper sees the response head, then replaces the placeholder body
//! bytes Hyper writes with `sendfile(2)` calls of the same length.

use std::fs::File;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::task::{Context, Poll, ready};

use bytes::Bytes;
use http_body::{Body, Frame, SizeHint};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

const HEAD_END: &[u8; 4] = b"\r\n\r\n";
const PLACEHOLDER_BYTES: usize = 32 * 1024 * 1024;

static PLACEHOLDER: LazyLock<Bytes> = LazyLock::new(|| Bytes::from(vec![0_u8; PLACEHOLDER_BYTES]));

pub fn available() -> bool {
    cfg!(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd"
    ))
}

/// Marks a response whose body is placeholders for a sendfile transfer.
#[derive(Clone, Copy, Debug)]
pub struct SendfileMark;

pub struct Plan {
    pub file: Arc<File>,
    pub offset: u64,
    pub remaining: u64,
}

#[derive(Default)]
pub struct SendfileSlot {
    armed: AtomicBool,
    plan: Mutex<Option<Plan>>,
}

impl SendfileSlot {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Arm the next response on this connection. Returns `None` when this
    /// platform has no sendfile, the range is empty, or a plan is already armed.
    pub fn arm(&self, file: Arc<File>, offset: u64, len: u64) -> Option<SendfileBody> {
        if !available() || len == 0 {
            return None;
        }
        let mut plan = self.plan.lock().ok()?;
        if plan.is_some() {
            return None;
        }
        *plan = Some(Plan {
            file,
            offset,
            remaining: len,
        });
        drop(plan);
        self.armed.store(true, Ordering::Release);
        Some(SendfileBody { remaining: len })
    }

    fn is_armed(&self) -> bool {
        self.armed.load(Ordering::Acquire)
    }

    fn take_plan(&self) -> Option<Plan> {
        let plan = self.plan.lock().ok()?.take();
        self.armed.store(false, Ordering::Release);
        plan
    }
}

/// Exact-length body whose bytes are placeholders for a file range.
pub struct SendfileBody {
    remaining: u64,
}

impl Body for SendfileBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        if this.remaining == 0 {
            return Poll::Ready(None);
        }
        let len = this.remaining.min(PLACEHOLDER.len() as u64) as usize;
        this.remaining -= len as u64;
        Poll::Ready(Some(Ok(Frame::data(PLACEHOLDER.slice(0..len)))))
    }

    fn is_end_stream(&self) -> bool {
        self.remaining == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.remaining)
    }
}

pub trait SendfileTarget: AsyncWrite + Unpin {
    fn try_sendfile(&self, file: &File, offset: u64, count: usize) -> io::Result<usize>;
    fn poll_writable(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
}

#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd"
))]
impl SendfileTarget for tokio::net::TcpStream {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn try_sendfile(&self, file: &File, offset: u64, count: usize) -> io::Result<usize> {
        let mut offset = offset as i64;
        match nix::sys::sendfile::sendfile(self, file, Some(&mut offset), count) {
            Ok(written) => Ok(written),
            Err(nix::errno::Errno::EAGAIN) => Err(io::Error::from(io::ErrorKind::WouldBlock)),
            Err(err) => Err(io::Error::from_raw_os_error(err as i32)),
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    fn try_sendfile(&self, file: &File, offset: u64, count: usize) -> io::Result<usize> {
        let (result, written) =
            nix::sys::sendfile::sendfile(file, self, offset as i64, Some(count as i64), None, None);
        match result {
            Ok(()) => Ok(written as usize),
            // Darwin reports the bytes it did send alongside an error. Never
            // resend a prefix that already left the socket.
            Err(_) if written > 0 => Ok(written as usize),
            Err(nix::errno::Errno::EAGAIN) => Err(io::Error::from(io::ErrorKind::WouldBlock)),
            Err(err) => Err(io::Error::from_raw_os_error(err as i32)),
        }
    }

    fn poll_writable(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_write_ready(cx)
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd"
)))]
impl SendfileTarget for tokio::net::TcpStream {
    fn try_sendfile(&self, _file: &File, _offset: u64, _count: usize) -> io::Result<usize> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    fn poll_writable(&self, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Err(io::Error::from(io::ErrorKind::Unsupported)))
    }
}

enum State {
    Idle,
    Head { carry: [u8; 3], len: u8 },
    Sending,
}

pub struct SendfileStream<S> {
    inner: S,
    slot: Arc<SendfileSlot>,
    state: State,
    owed: Vec<u8>,
    plan: Option<Plan>,
}

impl<S> SendfileStream<S> {
    pub const fn new(inner: S, slot: Arc<SendfileSlot>) -> Self {
        Self {
            inner,
            slot,
            state: State::Idle,
            owed: Vec::new(),
            plan: None,
        }
    }
}

fn transfer(target: &impl SendfileTarget, plan: &mut Plan, len: usize) -> io::Result<usize> {
    if len as u64 > plan.remaining {
        return Err(io::Error::other("sendfile body exceeds content length"));
    }
    let mut done = 0;
    while done < len {
        match target.try_sendfile(&plan.file, plan.offset, len - done) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "file ended before its content length",
                ));
            }
            Ok(written) => {
                plan.offset += written as u64;
                plan.remaining -= written as u64;
                done += written;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
            Err(error) => return Err(error),
        }
    }
    Ok(done)
}

fn find_head_end(carry: &[u8], buf: &[u8]) -> Option<usize> {
    let carried = carry.len();
    if carried > 0 {
        let mut joined = [0_u8; 2 * HEAD_END.len() - 2];
        let take = buf.len().min(HEAD_END.len() - 1);
        joined[..carried].copy_from_slice(carry);
        joined[carried..carried + take].copy_from_slice(&buf[..take]);
        let window = &joined[..carried + take];
        if let Some(start) = window.windows(HEAD_END.len()).position(|w| w == HEAD_END) {
            return Some(start + HEAD_END.len() - 1 - carried);
        }
    }
    buf.windows(HEAD_END.len())
        .position(|window| window == HEAD_END)
        .map(|start| start + HEAD_END.len() - 1)
}

fn trailing(carry: &[u8], buf: &[u8]) -> ([u8; 3], u8) {
    let total = carry.len() + buf.len();
    let take = total.min(3);
    let mut out = [0_u8; 3];
    for (index, slot) in out[..take].iter_mut().enumerate() {
        let at = total - take + index;
        *slot = if at < carry.len() {
            carry[at]
        } else {
            buf[at - carry.len()]
        };
    }
    (out, take as u8)
}

impl<S: SendfileTarget> SendfileStream<S> {
    fn drain_owed(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while !self.owed.is_empty() {
            match Pin::new(&mut self.inner).poll_write(cx, &self.owed) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(io::Error::from(io::ErrorKind::WriteZero)));
                }
                Poll::Ready(Ok(written)) => {
                    self.owed.drain(..written);
                }
            }
        }
        Poll::Ready(Ok(()))
    }

    fn retire(&mut self) {
        if self.plan.as_ref().is_some_and(|plan| plan.remaining == 0) {
            self.plan = None;
            self.state = State::Idle;
        }
    }

    fn write_head(&mut self, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let (carry, carry_len) = match self.state {
            State::Head { carry, len } => (carry, len as usize),
            State::Idle | State::Sending => {
                return Poll::Ready(Err(io::Error::other("sendfile stream state lost")));
            }
        };
        let (head_len, found) = match find_head_end(&carry[..carry_len], buf) {
            Some(index) => (index + 1, true),
            None => (buf.len(), false),
        };
        let mut written = 0;
        while written < head_len {
            match Pin::new(&mut self.inner).poll_write(cx, &buf[written..head_len]) {
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(io::Error::from(io::ErrorKind::WriteZero)));
                }
                Poll::Ready(Ok(count)) => written += count,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Pending => break,
            }
        }
        if written < head_len {
            self.owed.extend_from_slice(&buf[written..head_len]);
        }
        if found {
            let Some(plan) = self.slot.take_plan() else {
                return Poll::Ready(Err(io::Error::other("sendfile plan disappeared")));
            };
            self.plan = Some(plan);
            self.state = State::Sending;
        } else {
            let (next, len) = trailing(&carry[..carry_len], &buf[..head_len]);
            self.state = State::Head { carry: next, len };
        }
        if written < head_len || head_len == buf.len() {
            return Poll::Ready(Ok(head_len));
        }
        let rest = buf.len() - head_len;
        let done = {
            let Some(plan) = self.plan.as_mut() else {
                return Poll::Ready(Err(io::Error::other("sendfile plan disappeared")));
            };
            match transfer(&self.inner, plan, rest) {
                Ok(done) => done,
                Err(error) => return Poll::Ready(Err(error)),
            }
        };
        self.retire();
        Poll::Ready(Ok(head_len + done))
    }

    fn write_placeholders(&mut self, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let len = buf.len();
        loop {
            let done = {
                let Some(plan) = self.plan.as_mut() else {
                    return Poll::Ready(Err(io::Error::other("sendfile plan disappeared")));
                };
                match transfer(&self.inner, plan, len) {
                    Ok(done) => done,
                    Err(error) => return Poll::Ready(Err(error)),
                }
            };
            if done > 0 {
                self.retire();
                return Poll::Ready(Ok(done));
            }
            match self.inner.poll_writable(cx) {
                Poll::Ready(Ok(())) => {}
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl<S: SendfileTarget> AsyncWrite for SendfileStream<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        if let Err(error) = ready!(this.drain_owed(cx)) {
            return Poll::Ready(Err(error));
        }
        if matches!(this.state, State::Idle) {
            if !this.slot.is_armed() {
                return Pin::new(&mut this.inner).poll_write(cx, buf);
            }
            this.state = State::Head {
                carry: [0; 3],
                len: 0,
            };
        }
        if matches!(this.state, State::Sending) {
            this.write_placeholders(cx, buf)
        } else {
            this.write_head(cx, buf)
        }
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let mut written = 0;
        for buf in bufs.iter().filter(|buf| !buf.is_empty()) {
            let buf: &[u8] = buf;
            match Pin::new(&mut *this).poll_write(cx, buf) {
                Poll::Ready(Ok(count)) => {
                    written += count;
                    if count < buf.len() {
                        break;
                    }
                }
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Pending => {
                    return if written == 0 {
                        Poll::Pending
                    } else {
                        Poll::Ready(Ok(written))
                    };
                }
            }
        }
        Poll::Ready(Ok(written))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if let Err(error) = ready!(this.drain_owed(cx)) {
            return Poll::Ready(Err(error));
        }
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if let Err(error) = ready!(this.drain_owed(cx)) {
            return Poll::Ready(Err(error));
        }
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for SendfileStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_terminator_split_across_writes() {
        assert_eq!(find_head_end(b"\r\n\r", b"\nbody"), Some(0));
        assert_eq!(find_head_end(b"ab\r", b"\n\r\nrest"), Some(2));
    }

    #[test]
    fn head_terminator_inside_one_buffer() {
        assert_eq!(find_head_end(&[], b"HTTP/1.1 200 OK\r\n\r\nbody"), Some(18));
    }

    #[test]
    fn trailing_keeps_last_three_bytes() {
        assert_eq!(trailing(b"ab", b"cdef"), (*b"def", 3));
        assert_eq!(trailing(&[], b"a"), (*b"a\0\0", 1));
    }

    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd"
    ))]
    #[tokio::test]
    async fn transport_replaces_placeholders_and_reuses_the_connection() {
        use std::io::Write;
        use std::os::unix::fs::FileExt;
        use tokio::io::AsyncWriteExt;

        #[derive(Default)]
        struct Fake {
            out: std::cell::RefCell<Vec<u8>>,
            sendfile_calls: std::cell::Cell<usize>,
        }

        impl tokio::io::AsyncWrite for Fake {
            fn poll_write(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<io::Result<usize>> {
                self.get_mut().out.borrow_mut().extend_from_slice(buf);
                Poll::Ready(Ok(buf.len()))
            }

            fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }

            fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }

        impl SendfileTarget for Fake {
            fn try_sendfile(
                &self,
                file: &std::fs::File,
                offset: u64,
                count: usize,
            ) -> io::Result<usize> {
                let mut buffer = vec![0_u8; count];
                let read = file.read_at(&mut buffer, offset)?;
                buffer.truncate(read);
                self.out.borrow_mut().extend_from_slice(&buffer);
                self.sendfile_calls.set(self.sendfile_calls.get() + 1);
                Ok(read)
            }

            fn poll_writable(&self, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }

        // This fake records only sendfile call counts. The full byte-match is
        // covered by the live HTTP tests on macOS and Linux; this unit test
        // proves the transport does not corrupt framing or drop a second
        // response on the same connection.
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"file-data").unwrap();
        let file = Arc::new(file);
        let slot = Arc::new(SendfileSlot::new());
        let mut stream = SendfileStream::new(Fake::default(), slot.clone());
        for _ in 0..2 {
            let _ = slot.arm(file.clone(), 0, 9).unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n")
                .await
                .unwrap();
            stream.write_all(&[0_u8; 9]).await.unwrap();
        }
        let output = stream.inner.out.borrow();
        assert_eq!(
            output
                .windows(b"file-data".len())
                .filter(|window| *window == b"file-data")
                .count(),
            2
        );
        assert_eq!(stream.inner.sendfile_calls.get(), 2);
    }
}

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
        self.arm_when(available(), file, offset, len)
    }

    fn arm_when(
        &self,
        supported: bool,
        file: Arc<File>,
        offset: u64,
        len: u64,
    ) -> Option<SendfileBody> {
        if !supported || len == 0 {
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
fn sendfile_errno(err: nix::errno::Errno) -> io::Error {
    if err == nix::errno::Errno::EAGAIN {
        io::Error::from(io::ErrorKind::WouldBlock)
    } else {
        io::Error::from_raw_os_error(err as i32)
    }
}

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
fn darwin_sendfile_result(result: nix::Result<()>, written: i64) -> io::Result<usize> {
    match result {
        Ok(()) => Ok(written as usize),
        // Darwin reports the bytes it did send alongside an error. Never
        // resend a prefix that already left the socket.
        Err(_) if written > 0 => Ok(written as usize),
        Err(err) => Err(sendfile_errno(err)),
    }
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
        nix::sys::sendfile::sendfile(self, file, Some(&mut offset), count).map_err(sendfile_errno)
    }

    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    fn try_sendfile(&self, file: &File, offset: u64, count: usize) -> io::Result<usize> {
        let (result, written) =
            nix::sys::sendfile::sendfile(file, self, offset as i64, Some(count as i64), None, None);
        darwin_sendfile_result(result, written)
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
            let plan = self
                .plan
                .as_mut()
                .expect("sendfile plan exists once the head ends");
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

#[cfg(all(test, not(target_os = "windows")))]
mod tests {
    use std::cell::Cell;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io::IoSlice;
    use std::io::Write;
    use std::task::Waker;

    use futures_util::FutureExt;

    use super::*;

    #[derive(Clone, Copy)]
    enum Step {
        All,
        Write(usize),
        Pending,
        Error(io::ErrorKind),
    }

    #[derive(Clone, Copy)]
    enum SendfileStep {
        Read(usize),
        WouldBlock,
        Error(io::ErrorKind),
        Zero,
    }

    #[derive(Clone, Copy)]
    enum WritableStep {
        Ready,
        Pending,
        Error(io::ErrorKind),
    }

    #[derive(Default)]
    struct Fake {
        out: RefCell<Vec<u8>>,
        writes: RefCell<VecDeque<Step>>,
        flushes: RefCell<VecDeque<Step>>,
        shutdowns: RefCell<VecDeque<Step>>,
        sendfiles: RefCell<VecDeque<SendfileStep>>,
        writables: RefCell<VecDeque<WritableStep>>,
        read_data: RefCell<Vec<u8>>,
        read_at: Cell<usize>,
        write_calls: Cell<usize>,
        sendfile_calls: Cell<usize>,
        writable_calls: Cell<usize>,
        flush_calls: Cell<usize>,
        shutdown_calls: Cell<usize>,
        vectored: bool,
    }

    impl Fake {
        fn output(&self) -> Vec<u8> {
            self.out.borrow().clone()
        }

        fn push_writes(&self, steps: impl IntoIterator<Item = Step>) {
            self.writes.borrow_mut().extend(steps);
        }

        fn push_sendfiles(&self, steps: impl IntoIterator<Item = SendfileStep>) {
            self.sendfiles.borrow_mut().extend(steps);
        }

        fn push_writables(&self, steps: impl IntoIterator<Item = WritableStep>) {
            self.writables.borrow_mut().extend(steps);
        }
    }

    fn append_file(
        out: &RefCell<Vec<u8>>,
        file: &File,
        offset: u64,
        count: usize,
    ) -> io::Result<usize> {
        let mut buffer = vec![0_u8; count];
        #[cfg(unix)]
        let read = {
            use std::os::unix::fs::FileExt;
            file.read_at(&mut buffer, offset)?
        };
        #[cfg(windows)]
        let read = {
            use std::os::windows::fs::FileExt;
            file.seek_read(&mut buffer, offset)?
        };
        #[cfg(not(any(unix, windows)))]
        let read = {
            let _ = (file, offset);
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        };
        out.borrow_mut().extend_from_slice(&buffer[..read]);
        Ok(read)
    }

    impl tokio::io::AsyncWrite for Fake {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            let this = self.get_mut();
            this.write_calls.set(this.write_calls.get() + 1);
            match this.writes.borrow_mut().pop_front().unwrap_or(Step::All) {
                Step::All => {
                    this.out.borrow_mut().extend_from_slice(buf);
                    Poll::Ready(Ok(buf.len()))
                }
                Step::Write(count) => {
                    let count = count.min(buf.len());
                    this.out.borrow_mut().extend_from_slice(&buf[..count]);
                    Poll::Ready(Ok(count))
                }
                Step::Pending => Poll::Pending,
                Step::Error(kind) => Poll::Ready(Err(io::Error::from(kind))),
            }
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            let this = self.get_mut();
            this.flush_calls.set(this.flush_calls.get() + 1);
            match this.flushes.borrow_mut().pop_front().unwrap_or(Step::All) {
                Step::Pending => Poll::Pending,
                Step::Error(kind) => Poll::Ready(Err(io::Error::from(kind))),
                Step::All | Step::Write(_) => Poll::Ready(Ok(())),
            }
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            let this = self.get_mut();
            this.shutdown_calls.set(this.shutdown_calls.get() + 1);
            match this.shutdowns.borrow_mut().pop_front().unwrap_or(Step::All) {
                Step::Pending => Poll::Pending,
                Step::Error(kind) => Poll::Ready(Err(io::Error::from(kind))),
                Step::All | Step::Write(_) => Poll::Ready(Ok(())),
            }
        }

        fn is_write_vectored(&self) -> bool {
            self.vectored
        }
    }

    impl SendfileTarget for Fake {
        fn try_sendfile(&self, file: &File, offset: u64, count: usize) -> io::Result<usize> {
            self.sendfile_calls.set(self.sendfile_calls.get() + 1);
            match self.sendfiles.borrow_mut().pop_front() {
                None => append_file(&self.out, file, offset, count),
                Some(SendfileStep::Read(limit)) => {
                    append_file(&self.out, file, offset, count.min(limit))
                }
                Some(SendfileStep::WouldBlock) => Err(io::Error::from(io::ErrorKind::WouldBlock)),
                Some(SendfileStep::Error(kind)) => Err(io::Error::from(kind)),
                Some(SendfileStep::Zero) => Ok(0),
            }
        }

        fn poll_writable(&self, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.writable_calls.set(self.writable_calls.get() + 1);
            match self
                .writables
                .borrow_mut()
                .pop_front()
                .unwrap_or(WritableStep::Ready)
            {
                WritableStep::Ready => Poll::Ready(Ok(())),
                WritableStep::Pending => Poll::Pending,
                WritableStep::Error(kind) => Poll::Ready(Err(io::Error::from(kind))),
            }
        }
    }

    impl tokio::io::AsyncRead for Fake {
        fn poll_read(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let this = self.get_mut();
            let start = this.read_at.get();
            let end = start + buf.remaining().min(this.read_data.borrow().len() - start);
            let data = this.read_data.borrow();
            buf.put_slice(&data[start..end]);
            this.read_at.set(end);
            Poll::Ready(Ok(()))
        }
    }

    fn source(contents: &[u8]) -> Arc<File> {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(contents).unwrap();
        Arc::new(file)
    }

    fn context() -> Context<'static> {
        Context::from_waker(Waker::noop())
    }

    fn run_ready<T>(future: impl std::future::Future<Output = T>) -> T {
        future.now_or_never().expect("poll completed")
    }

    fn poll_write(stream: &mut SendfileStream<Fake>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let mut cx = context();
        Pin::new(stream).poll_write(&mut cx, buf)
    }

    fn poll_vectored(
        stream: &mut SendfileStream<Fake>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let mut cx = context();
        Pin::new(stream).poll_write_vectored(&mut cx, bufs)
    }

    fn poll_flush(stream: &mut SendfileStream<Fake>) -> Poll<io::Result<()>> {
        let mut cx = context();
        Pin::new(stream).poll_flush(&mut cx)
    }

    fn poll_shutdown(stream: &mut SendfileStream<Fake>) -> Poll<io::Result<()>> {
        let mut cx = context();
        Pin::new(stream).poll_shutdown(&mut cx)
    }

    fn expect_write(stream: &mut SendfileStream<Fake>, buf: &[u8]) -> usize {
        run_ready(std::future::poll_fn(|cx| {
            Pin::new(&mut *stream).poll_write(cx, buf)
        }))
        .expect("write succeeds")
    }

    fn expect_write_error(stream: &mut SendfileStream<Fake>, buf: &[u8]) -> io::Error {
        run_ready(std::future::poll_fn(|cx| {
            Pin::new(&mut *stream).poll_write(cx, buf)
        }))
        .expect_err("write fails")
    }

    fn next_frame(body: &mut SendfileBody) -> Bytes {
        let frame = run_ready(std::future::poll_fn(|cx| {
            Pin::new(&mut *body).poll_frame(cx)
        }))
        .expect("frame exists")
        .expect("frame succeeds");
        frame.into_data().expect("frame is data")
    }

    #[test]
    fn head_terminator_cases() {
        assert_eq!(find_head_end(&[], b"HTTP/1.1 200 OK\r\n\r\nbody"), Some(18));
        assert_eq!(find_head_end(b"\r\n\r", b"\nbody"), Some(0));
        assert_eq!(find_head_end(b"ab\r", b"\n\r\nrest"), Some(2));
        assert_eq!(find_head_end(b"xy", b"z\r\n\r\nbody"), Some(4));
        assert_eq!(find_head_end(b"xy", b"zbody"), None);
        assert_eq!(find_head_end(b"ab", b"c"), None);
        assert_eq!(find_head_end(&[], b"no terminator"), None);
    }

    #[test]
    fn trailing_keeps_at_most_three_bytes() {
        assert_eq!(trailing(&[], b""), ([0_u8; 3], 0));
        assert_eq!(trailing(b"ab", b"cdef"), (*b"def", 3));
        assert_eq!(trailing(b"ab", b"c"), (*b"abc", 3));
        assert_eq!(trailing(b"a", b""), (*b"a\0\0", 1));
        assert_eq!(trailing(&[], b"a"), (*b"a\0\0", 1));
    }

    #[test]
    fn placeholder_body_reports_exact_remaining_length() {
        let mut body = SendfileBody { remaining: 0 };
        assert!(body.is_end_stream());
        assert_eq!(body.size_hint().exact(), Some(0));
        let mut cx = context();
        assert!(matches!(
            Pin::new(&mut body).poll_frame(&mut cx),
            Poll::Ready(None)
        ));

        let mut body = SendfileBody { remaining: 5 };
        assert!(!body.is_end_stream());
        assert_eq!(body.size_hint().exact(), Some(5));
        let frame = next_frame(&mut body);
        assert_eq!(&frame[..], &[0_u8; 5]);
        assert!(body.is_end_stream());
        assert!(matches!(
            Pin::new(&mut body).poll_frame(&mut cx),
            Poll::Ready(None)
        ));

        let mut body = SendfileBody {
            remaining: PLACEHOLDER.len() as u64 + 3,
        };
        let frame = next_frame(&mut body);
        assert_eq!(frame.len(), PLACEHOLDER.len());
        assert!(!body.is_end_stream());
        let frame = next_frame(&mut body);
        assert_eq!(&frame[..], &[0_u8; 3]);
        assert!(body.is_end_stream());
    }

    #[test]
    fn transfer_covers_limits_short_writes_and_errors() {
        let file = source(b"abcdef");

        let fake = Fake::default();
        let mut plan = Plan {
            file: file.clone(),
            offset: 1,
            remaining: 0,
        };
        assert_eq!(transfer(&fake, &mut plan, 0).unwrap(), 0);
        assert_eq!(fake.sendfile_calls.get(), 0);

        let mut plan = Plan {
            file: file.clone(),
            offset: 0,
            remaining: 2,
        };
        let error = transfer(&fake, &mut plan, 3).unwrap_err();
        assert_eq!(error.to_string(), "sendfile body exceeds content length");
        assert_eq!(plan.remaining, 2);

        let fake = Fake::default();
        fake.push_sendfiles([
            SendfileStep::Read(1),
            SendfileStep::Read(1),
            SendfileStep::Read(1),
        ]);
        let mut plan = Plan {
            file: file.clone(),
            offset: 1,
            remaining: 3,
        };
        assert_eq!(transfer(&fake, &mut plan, 3).unwrap(), 3);
        assert_eq!(fake.output(), b"bcd".to_vec());
        assert_eq!(plan.offset, 4);
        assert_eq!(plan.remaining, 0);
        assert_eq!(fake.sendfile_calls.get(), 3);

        let fake = Fake::default();
        fake.push_sendfiles([SendfileStep::Zero]);
        let mut plan = Plan {
            file: file.clone(),
            offset: 0,
            remaining: 2,
        };
        let error = transfer(&fake, &mut plan, 2).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(plan.remaining, 2);

        let fake = Fake::default();
        fake.push_sendfiles([SendfileStep::Read(1), SendfileStep::WouldBlock]);
        let mut plan = Plan {
            file: file.clone(),
            offset: 1,
            remaining: 4,
        };
        assert_eq!(transfer(&fake, &mut plan, 3).unwrap(), 1);
        assert_eq!(fake.output(), b"b".to_vec());
        assert_eq!(plan.offset, 2);
        assert_eq!(plan.remaining, 3);

        let fake = Fake::default();
        fake.push_sendfiles([
            SendfileStep::Read(1),
            SendfileStep::Error(io::ErrorKind::PermissionDenied),
        ]);
        let mut plan = Plan {
            file,
            offset: 0,
            remaining: 4,
        };
        let error = transfer(&fake, &mut plan, 3).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fake.output(), b"a".to_vec());
        assert_eq!(plan.offset, 1);
        assert_eq!(plan.remaining, 3);
    }

    #[test]
    fn slot_arms_and_takes_one_plan() {
        let slot = SendfileSlot::new();
        let file = source(b"hello");
        assert!(!slot.is_armed());
        assert!(slot.take_plan().is_none());
        assert!(slot.arm(file.clone(), 0, 0).is_none());
        assert!(!slot.is_armed());
        assert!(slot.arm_when(false, file.clone(), 0, 1).is_none());
        assert!(!slot.is_armed());

        let body = slot.arm(file.clone(), 2, 3).unwrap();
        assert_eq!(body.size_hint().exact(), Some(3));
        assert!(slot.is_armed());
        assert!(slot.arm(file.clone(), 0, 1).is_none());

        let plan = slot.take_plan().unwrap();
        assert_eq!(plan.offset, 2);
        assert_eq!(plan.remaining, 3);
        assert!(Arc::ptr_eq(&plan.file, &file));
        assert!(!slot.is_armed());
        assert!(slot.take_plan().is_none());
        assert!(slot.arm(file, 0, 1).is_some());
    }

    #[test]
    fn poisoned_slot_lock_refuses_plans() {
        let slot = SendfileSlot::new();
        let file = source(b"x");
        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = slot.plan.lock().unwrap();
            panic!("poison the sendfile plan lock");
        }));
        assert!(poisoned.is_err());
        assert!(slot.arm(file, 0, 1).is_none());
        assert!(!slot.is_armed());
        assert!(slot.take_plan().is_none());
    }

    #[test]
    fn retire_only_clears_finished_plans() {
        let file = source(b"x");
        let mut stream = SendfileStream::new(Fake::default(), Arc::new(SendfileSlot::new()));

        stream.state = State::Sending;
        stream.plan = Some(Plan {
            file: file.clone(),
            offset: 0,
            remaining: 1,
        });
        stream.retire();
        assert!(stream.plan.is_some());
        assert!(matches!(stream.state, State::Sending));

        stream.plan.as_mut().unwrap().remaining = 0;
        stream.retire();
        assert!(stream.plan.is_none());
        assert!(matches!(stream.state, State::Idle));

        stream.state = State::Sending;
        stream.retire();
        assert!(matches!(stream.state, State::Sending));
    }

    #[test]
    fn head_plus_body_transfers_in_one_write() {
        let file = source(b"abcdef");
        let slot = Arc::new(SendfileSlot::new());
        slot.arm(file, 0, 5).unwrap();
        let fake = Fake::default();
        fake.push_sendfiles([
            SendfileStep::Read(2),
            SendfileStep::Read(1),
            SendfileStep::Read(2),
        ]);
        let mut stream = SendfileStream::new(fake, slot.clone());

        let mut buffer = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
        buffer.extend_from_slice(&[0_u8; 5]);
        assert_eq!(expect_write(&mut stream, &buffer), buffer.len());
        assert_eq!(
            stream.inner.output(),
            b"HTTP/1.1 200 OK\r\n\r\nabcde".to_vec()
        );
        assert!(matches!(stream.state, State::Idle));
        assert!(stream.plan.is_none());
        assert!(!slot.is_armed());
        assert_eq!(stream.inner.sendfile_calls.get(), 3);
    }

    #[test]
    fn header_carry_survives_partial_writes_and_pending_drain() {
        let file = source(b"XYZ");
        let slot = Arc::new(SendfileSlot::new());
        slot.arm(file, 0, 3).unwrap();
        let fake = Fake::default();
        fake.push_writes([Step::Write(3), Step::Pending]);
        let mut stream = SendfileStream::new(fake, slot);

        let first = b"HTTP/1.1 200\r\n";
        assert_eq!(expect_write(&mut stream, first), first.len());
        assert_eq!(stream.inner.output(), b"HTT".to_vec());
        assert_eq!(stream.owed, first[3..].to_vec());
        assert!(matches!(&stream.state, State::Head { len: 3, .. }));

        let second = b" 200 OK\r\n\r\n";
        assert_eq!(expect_write(&mut stream, second), second.len());
        assert!(stream.owed.is_empty());
        assert_eq!(
            stream.inner.output(),
            [first.as_slice(), second.as_slice()].concat()
        );
        assert!(matches!(stream.state, State::Sending));

        assert_eq!(expect_write(&mut stream, &[0_u8; 3]), 3);
        assert_eq!(
            stream.inner.output(),
            [first.as_slice(), second.as_slice(), b"XYZ".as_slice()].concat()
        );
        assert!(matches!(stream.state, State::Idle));
        assert!(stream.plan.is_none());
    }

    #[test]
    fn completed_header_with_pending_inner_write_owns_remainder() {
        let file = source(b"ok");
        let slot = Arc::new(SendfileSlot::new());
        slot.arm(file, 0, 2).unwrap();
        let fake = Fake::default();
        fake.push_writes([Step::Write(4), Step::Pending]);
        let mut stream = SendfileStream::new(fake, slot.clone());

        let head = b"HTTP/1.1 200 OK\r\n\r\n";
        let mut buffer = head.to_vec();
        buffer.extend_from_slice(&[0_u8; 2]);
        assert_eq!(expect_write(&mut stream, &buffer), head.len());
        assert_eq!(stream.inner.output(), head[..4].to_vec());
        assert_eq!(stream.owed, head[4..].to_vec());
        assert!(matches!(stream.state, State::Sending));
        assert_eq!(stream.plan.as_ref().unwrap().remaining, 2);
        assert!(!slot.is_armed());

        assert_eq!(expect_write(&mut stream, &[0_u8; 2]), 2);
        assert_eq!(
            stream.inner.output(),
            [head.as_slice(), b"ok".as_slice()].concat()
        );
        assert!(matches!(stream.state, State::Idle));
        assert!(stream.plan.is_none());
    }

    #[test]
    fn write_head_state_loss_and_write_failures() {
        let slot = Arc::new(SendfileSlot::new());
        let mut stream = SendfileStream::new(Fake::default(), slot.clone());
        stream.state = State::Idle;
        let error = run_ready(std::future::poll_fn(|cx| stream.write_head(cx, b"x")))
            .expect_err("head write fails");
        assert_eq!(error.to_string(), "sendfile stream state lost");

        stream.state = State::Sending;
        let error = run_ready(std::future::poll_fn(|cx| stream.write_head(cx, b"x")))
            .expect_err("head write fails");
        assert_eq!(error.to_string(), "sendfile stream state lost");

        let fake = Fake::default();
        fake.push_writes([Step::Write(0)]);
        let mut stream = SendfileStream::new(fake, slot.clone());
        stream.state = State::Head {
            carry: [0; 3],
            len: 0,
        };
        let error = expect_write_error(&mut stream, b"HTTP/1.1 200 OK\r\n\r\n");
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);

        let fake = Fake::default();
        fake.push_writes([Step::Error(io::ErrorKind::ConnectionReset)]);
        let mut stream = SendfileStream::new(fake, slot);
        stream.state = State::Head {
            carry: [0; 3],
            len: 0,
        };
        let error = expect_write_error(&mut stream, b"HTTP/1.1 200 OK\r\n\r\n");
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
    }

    #[test]
    fn write_head_without_plan_errors() {
        let slot = Arc::new(SendfileSlot::new());
        let mut stream = SendfileStream::new(Fake::default(), slot);
        stream.state = State::Head {
            carry: [0; 3],
            len: 0,
        };
        let error = expect_write_error(&mut stream, b"HTTP/1.1 200 OK\r\n\r\n");
        assert_eq!(error.to_string(), "sendfile plan disappeared");
    }

    #[test]
    fn write_placeholders_without_plan_errors() {
        let slot = Arc::new(SendfileSlot::new());
        let mut stream = SendfileStream::new(Fake::default(), slot);
        stream.state = State::Sending;
        let error = expect_write_error(&mut stream, b"body");
        assert_eq!(error.to_string(), "sendfile plan disappeared");
    }

    #[test]
    fn content_length_rejects_oversized_bodies() {
        let file = source(b"abc");
        let slot = Arc::new(SendfileSlot::new());
        slot.arm(file.clone(), 0, 3).unwrap();
        let mut stream = SendfileStream::new(Fake::default(), slot);
        assert_eq!(
            expect_write(&mut stream, b"HTTP/1.1 200 OK\r\n\r\n"),
            b"HTTP/1.1 200 OK\r\n\r\n".len()
        );
        let error = expect_write_error(&mut stream, &[0_u8; 4]);
        assert_eq!(error.to_string(), "sendfile body exceeds content length");
        assert_eq!(stream.plan.as_ref().unwrap().remaining, 3);

        let file = source(b"abc");
        let slot = Arc::new(SendfileSlot::new());
        slot.arm(file, 0, 3).unwrap();
        let mut stream = SendfileStream::new(Fake::default(), slot);
        let mut buffer = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
        buffer.extend_from_slice(&[0_u8; 4]);
        let error = expect_write_error(&mut stream, &buffer);
        assert_eq!(error.to_string(), "sendfile body exceeds content length");
        assert_eq!(stream.inner.output(), b"HTTP/1.1 200 OK\r\n\r\n".to_vec());
        assert_eq!(stream.plan.as_ref().unwrap().remaining, 3);
    }

    #[test]
    fn short_file_errors_before_content_length() {
        let file = source(b"ab");
        let slot = Arc::new(SendfileSlot::new());
        slot.arm(file, 0, 5).unwrap();
        let mut stream = SendfileStream::new(Fake::default(), slot);
        assert_eq!(
            expect_write(&mut stream, b"HTTP/1.1 200 OK\r\n\r\n"),
            b"HTTP/1.1 200 OK\r\n\r\n".len()
        );
        let error = expect_write_error(&mut stream, &[0_u8; 5]);
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(stream.inner.output(), b"HTTP/1.1 200 OK\r\n\r\nab".to_vec());
        assert_eq!(stream.plan.as_ref().unwrap().remaining, 3);
    }

    #[test]
    fn placeholder_retries_after_writable_ready() {
        let file = source(b"wxyz");
        let slot = Arc::new(SendfileSlot::new());
        slot.arm(file, 0, 4).unwrap();
        let fake = Fake::default();
        fake.push_sendfiles([SendfileStep::WouldBlock, SendfileStep::Read(2)]);
        fake.push_writables([WritableStep::Ready]);
        let mut stream = SendfileStream::new(fake, slot);
        assert_eq!(
            expect_write(&mut stream, b"HTTP/1.1 200 OK\r\n\r\n"),
            b"HTTP/1.1 200 OK\r\n\r\n".len()
        );

        assert_eq!(expect_write(&mut stream, &[0_u8; 4]), 4);
        assert_eq!(
            stream.inner.output(),
            b"HTTP/1.1 200 OK\r\n\r\nwxyz".to_vec()
        );
        assert_eq!(stream.inner.writable_calls.get(), 1);
        assert!(matches!(stream.state, State::Idle));
        assert!(stream.plan.is_none());
    }

    #[test]
    fn placeholder_pending_writable_resumes_later() {
        let file = source(b"wxyz");
        let slot = Arc::new(SendfileSlot::new());
        slot.arm(file, 0, 4).unwrap();
        let fake = Fake::default();
        fake.push_sendfiles([SendfileStep::WouldBlock, SendfileStep::Read(4)]);
        fake.push_writables([WritableStep::Pending]);
        let mut stream = SendfileStream::new(fake, slot);
        assert_eq!(
            expect_write(&mut stream, b"HTTP/1.1 200 OK\r\n\r\n"),
            b"HTTP/1.1 200 OK\r\n\r\n".len()
        );

        assert!(matches!(poll_write(&mut stream, &[0_u8; 4]), Poll::Pending));
        assert_eq!(stream.inner.output(), b"HTTP/1.1 200 OK\r\n\r\n".to_vec());
        assert_eq!(stream.plan.as_ref().unwrap().remaining, 4);

        assert_eq!(expect_write(&mut stream, &[0_u8; 4]), 4);
        assert_eq!(
            stream.inner.output(),
            b"HTTP/1.1 200 OK\r\n\r\nwxyz".to_vec()
        );
        assert_eq!(stream.inner.writable_calls.get(), 1);
        assert!(matches!(stream.state, State::Idle));
    }

    #[test]
    fn placeholder_writable_error_is_reported() {
        let file = source(b"wxyz");
        let slot = Arc::new(SendfileSlot::new());
        slot.arm(file, 0, 4).unwrap();
        let fake = Fake::default();
        fake.push_sendfiles([SendfileStep::WouldBlock]);
        fake.push_writables([WritableStep::Error(io::ErrorKind::PermissionDenied)]);
        let mut stream = SendfileStream::new(fake, slot);
        assert_eq!(
            expect_write(&mut stream, b"HTTP/1.1 200 OK\r\n\r\n"),
            b"HTTP/1.1 200 OK\r\n\r\n".len()
        );

        let error = expect_write_error(&mut stream, &[0_u8; 4]);
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(stream.plan.as_ref().unwrap().remaining, 4);
    }

    #[test]
    fn placeholder_sendfile_error_is_reported() {
        let file = source(b"wxyz");
        let slot = Arc::new(SendfileSlot::new());
        slot.arm(file, 0, 4).unwrap();
        let fake = Fake::default();
        fake.push_sendfiles([SendfileStep::Error(io::ErrorKind::PermissionDenied)]);
        let mut stream = SendfileStream::new(fake, slot);
        assert_eq!(
            expect_write(&mut stream, b"HTTP/1.1 200 OK\r\n\r\n"),
            b"HTTP/1.1 200 OK\r\n\r\n".len()
        );

        let error = expect_write_error(&mut stream, &[0_u8; 4]);
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(stream.inner.writable_calls.get(), 0);
    }

    #[test]
    fn placeholder_partial_send_then_retires() {
        let file = source(b"wxyz");
        let slot = Arc::new(SendfileSlot::new());
        slot.arm(file, 0, 4).unwrap();
        let fake = Fake::default();
        fake.push_sendfiles([SendfileStep::Read(2), SendfileStep::WouldBlock]);
        let mut stream = SendfileStream::new(fake, slot);
        assert_eq!(
            expect_write(&mut stream, b"HTTP/1.1 200 OK\r\n\r\n"),
            b"HTTP/1.1 200 OK\r\n\r\n".len()
        );

        assert_eq!(expect_write(&mut stream, &[0_u8; 4]), 2);
        assert_eq!(stream.plan.as_ref().unwrap().remaining, 2);
        assert!(matches!(stream.state, State::Sending));

        assert_eq!(expect_write(&mut stream, &[0_u8; 2]), 2);
        assert_eq!(
            stream.inner.output(),
            b"HTTP/1.1 200 OK\r\n\r\nwxyz".to_vec()
        );
        assert!(matches!(stream.state, State::Idle));
    }

    #[test]
    fn write_head_would_block_leaves_plan_for_later() {
        let file = source(b"ok");
        let slot = Arc::new(SendfileSlot::new());
        slot.arm(file, 0, 2).unwrap();
        let fake = Fake::default();
        fake.push_sendfiles([SendfileStep::WouldBlock]);
        let mut stream = SendfileStream::new(fake, slot);

        let head = b"HTTP/1.1 200 OK\r\n\r\n";
        let mut buffer = head.to_vec();
        buffer.extend_from_slice(&[0_u8; 2]);
        assert_eq!(expect_write(&mut stream, &buffer), head.len());
        assert_eq!(stream.inner.output(), head.to_vec());
        assert_eq!(stream.plan.as_ref().unwrap().remaining, 2);
        assert!(matches!(stream.state, State::Sending));

        assert_eq!(expect_write(&mut stream, &[0_u8; 2]), 2);
        assert_eq!(
            stream.inner.output(),
            [head.as_slice(), b"ok".as_slice()].concat()
        );
        assert!(matches!(stream.state, State::Idle));
    }

    #[test]
    fn drain_owed_covers_partial_pending_error_and_zero() {
        let slot = Arc::new(SendfileSlot::new());
        let fake = Fake::default();
        fake.push_writes([Step::Write(2), Step::Write(1)]);
        let mut stream = SendfileStream::new(fake, slot.clone());
        stream.owed = b"abcd".to_vec();
        assert_eq!(expect_write(&mut stream, b"x"), 1);
        assert_eq!(stream.inner.output(), b"abcdx".to_vec());
        assert!(stream.owed.is_empty());

        let fake = Fake::default();
        fake.push_writes([Step::Pending]);
        let mut stream = SendfileStream::new(fake, slot.clone());
        stream.owed = b"ab".to_vec();
        assert!(matches!(poll_write(&mut stream, b"x"), Poll::Pending));
        assert_eq!(stream.owed, b"ab".to_vec());

        let fake = Fake::default();
        fake.push_writes([Step::Error(io::ErrorKind::ConnectionReset)]);
        let mut stream = SendfileStream::new(fake, slot.clone());
        stream.owed = b"ab".to_vec();
        let error = expect_write_error(&mut stream, b"x");
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);

        let fake = Fake::default();
        fake.push_writes([Step::Write(0)]);
        let mut stream = SendfileStream::new(fake, slot);
        stream.owed = b"ab".to_vec();
        let error = expect_write_error(&mut stream, b"x");
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);
    }

    #[test]
    fn flush_and_shutdown_drain_owed() {
        let slot = Arc::new(SendfileSlot::new());

        let fake = Fake::default();
        let mut stream = SendfileStream::new(fake, slot.clone());
        stream.owed = b"abc".to_vec();
        assert!(matches!(poll_flush(&mut stream), Poll::Ready(Ok(()))));
        assert_eq!(stream.inner.output(), b"abc".to_vec());
        assert_eq!(stream.inner.flush_calls.get(), 1);

        let fake = Fake::default();
        fake.push_writes([Step::Pending]);
        let mut stream = SendfileStream::new(fake, slot.clone());
        stream.owed = b"de".to_vec();
        assert!(matches!(poll_flush(&mut stream), Poll::Pending));
        assert_eq!(stream.owed, b"de".to_vec());
        assert!(matches!(poll_flush(&mut stream), Poll::Ready(Ok(()))));
        assert_eq!(stream.inner.output(), b"de".to_vec());
        assert_eq!(stream.inner.flush_calls.get(), 1);

        let fake = Fake::default();
        fake.push_writes([Step::Error(io::ErrorKind::BrokenPipe)]);
        let mut stream = SendfileStream::new(fake, slot.clone());
        stream.owed = b"x".to_vec();
        let error = run_ready(std::future::poll_fn(|cx| {
            Pin::new(&mut stream).poll_flush(cx)
        }))
        .expect_err("flush fails");
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);

        let fake = Fake::default();
        fake.flushes
            .borrow_mut()
            .push_back(Step::Error(io::ErrorKind::PermissionDenied));
        let mut stream = SendfileStream::new(fake, slot.clone());
        let error = run_ready(std::future::poll_fn(|cx| {
            Pin::new(&mut stream).poll_flush(cx)
        }))
        .expect_err("flush fails");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);

        let fake = Fake::default();
        fake.flushes.borrow_mut().push_back(Step::Pending);
        let mut stream = SendfileStream::new(fake, slot.clone());
        assert!(matches!(poll_flush(&mut stream), Poll::Pending));
        assert!(matches!(poll_flush(&mut stream), Poll::Ready(Ok(()))));
        assert_eq!(stream.inner.flush_calls.get(), 2);

        let fake = Fake::default();
        let mut stream = SendfileStream::new(fake, slot.clone());
        stream.owed = b"xy".to_vec();
        assert!(matches!(poll_shutdown(&mut stream), Poll::Ready(Ok(()))));
        assert_eq!(stream.inner.output(), b"xy".to_vec());
        assert_eq!(stream.inner.shutdown_calls.get(), 1);

        let fake = Fake::default();
        fake.push_writes([Step::Error(io::ErrorKind::BrokenPipe)]);
        let mut stream = SendfileStream::new(fake, slot.clone());
        stream.owed = b"x".to_vec();
        let error = run_ready(std::future::poll_fn(|cx| {
            Pin::new(&mut stream).poll_shutdown(cx)
        }))
        .expect_err("shutdown fails");
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);

        let fake = Fake::default();
        fake.shutdowns
            .borrow_mut()
            .push_back(Step::Error(io::ErrorKind::PermissionDenied));
        let mut stream = SendfileStream::new(fake, slot.clone());
        let error = run_ready(std::future::poll_fn(|cx| {
            Pin::new(&mut stream).poll_shutdown(cx)
        }))
        .expect_err("shutdown fails");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);

        let fake = Fake::default();
        fake.shutdowns.borrow_mut().push_back(Step::Pending);
        let mut stream = SendfileStream::new(fake, slot);
        assert!(matches!(poll_shutdown(&mut stream), Poll::Pending));
        assert!(matches!(poll_shutdown(&mut stream), Poll::Ready(Ok(()))));
        assert_eq!(stream.inner.shutdown_calls.get(), 2);
    }

    #[test]
    fn idle_unarmed_stream_passes_writes_through() {
        let slot = Arc::new(SendfileSlot::new());
        let mut stream = SendfileStream::new(Fake::default(), slot);
        assert_eq!(expect_write(&mut stream, b"plain"), 5);
        assert_eq!(expect_write(&mut stream, b""), 0);
        assert_eq!(stream.inner.output(), b"plain".to_vec());
        assert_eq!(stream.inner.write_calls.get(), 1);
    }

    #[test]
    fn vectored_writes_cover_short_error_and_pending_paths() {
        let slot = Arc::new(SendfileSlot::new());
        let mut stream = SendfileStream::new(Fake::default(), slot.clone());
        let bufs = [IoSlice::new(b"ab"), IoSlice::new(b""), IoSlice::new(b"cd")];
        assert!(matches!(
            poll_vectored(&mut stream, &bufs),
            Poll::Ready(Ok(4))
        ));
        assert_eq!(stream.inner.output(), b"abcd".to_vec());
        assert!(!stream.is_write_vectored());

        let fake = Fake {
            vectored: true,
            ..Fake::default()
        };
        let stream = SendfileStream::new(fake, slot.clone());
        assert!(stream.is_write_vectored());

        let fake = Fake::default();
        fake.push_writes([Step::Write(1)]);
        let mut stream = SendfileStream::new(fake, slot.clone());
        let bufs = [IoSlice::new(b"ab"), IoSlice::new(b"cd")];
        assert!(matches!(
            poll_vectored(&mut stream, &bufs),
            Poll::Ready(Ok(1))
        ));
        assert_eq!(stream.inner.output(), b"a".to_vec());

        let fake = Fake::default();
        fake.push_writes([Step::Write(2), Step::Error(io::ErrorKind::ConnectionReset)]);
        let mut stream = SendfileStream::new(fake, slot.clone());
        let bufs = [IoSlice::new(b"ab"), IoSlice::new(b"cd")];
        let error = run_ready(std::future::poll_fn(|cx| {
            Pin::new(&mut stream).poll_write_vectored(cx, &bufs)
        }))
        .expect_err("vectored write fails");
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
        assert_eq!(stream.inner.output(), b"ab".to_vec());

        let fake = Fake::default();
        fake.push_writes([Step::Write(2), Step::Pending]);
        let mut stream = SendfileStream::new(fake, slot.clone());
        let bufs = [IoSlice::new(b"ab"), IoSlice::new(b"cd")];
        assert!(matches!(
            poll_vectored(&mut stream, &bufs),
            Poll::Ready(Ok(2))
        ));
        assert_eq!(stream.inner.output(), b"ab".to_vec());

        let fake = Fake::default();
        fake.push_writes([Step::Pending]);
        let mut stream = SendfileStream::new(fake, slot.clone());
        let bufs = [IoSlice::new(b"ab")];
        assert!(matches!(poll_vectored(&mut stream, &bufs), Poll::Pending));
        assert!(stream.inner.output().is_empty());

        let mut stream = SendfileStream::new(Fake::default(), slot);
        assert!(matches!(
            poll_vectored(&mut stream, &[]),
            Poll::Ready(Ok(0))
        ));
    }

    #[test]
    fn read_delegates_to_inner() {
        let fake = Fake::default();
        fake.read_data.borrow_mut().extend_from_slice(b"abc");
        let mut stream = SendfileStream::new(fake, Arc::new(SendfileSlot::new()));
        let mut cx = context();

        let mut first = [0_u8; 2];
        let mut read = ReadBuf::new(&mut first);
        assert!(matches!(
            Pin::new(&mut stream).poll_read(&mut cx, &mut read),
            Poll::Ready(Ok(()))
        ));
        assert_eq!(read.filled(), b"ab");

        let mut second = [0_u8; 2];
        let mut read = ReadBuf::new(&mut second);
        assert!(matches!(
            Pin::new(&mut stream).poll_read(&mut cx, &mut read),
            Poll::Ready(Ok(()))
        ));
        assert_eq!(read.filled(), b"c");

        let mut third = [0_u8; 2];
        let mut read = ReadBuf::new(&mut third);
        assert!(matches!(
            Pin::new(&mut stream).poll_read(&mut cx, &mut read),
            Poll::Ready(Ok(()))
        ));
        assert!(read.filled().is_empty());
    }

    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd"
    ))]
    #[cfg(unix)]
    #[test]
    fn sendfile_errno_maps_would_block_and_os_errors() {
        let error = sendfile_errno(nix::errno::Errno::EAGAIN);
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        let error = sendfile_errno(nix::errno::Errno::EIO);
        assert_eq!(error.raw_os_error(), Some(nix::errno::Errno::EIO as i32));
    }

    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    #[cfg(unix)]
    #[test]
    fn darwin_sendfile_result_keeps_partial_writes() {
        assert_eq!(darwin_sendfile_result(Ok(()), 9).unwrap(), 9);
        assert_eq!(
            darwin_sendfile_result(Err(nix::errno::Errno::EPIPE), 4).unwrap(),
            4
        );
        let error = darwin_sendfile_result(Err(nix::errno::Errno::EAGAIN), 0).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        let error = darwin_sendfile_result(Err(nix::errno::Errno::EIO), 0).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(nix::errno::Errno::EIO as i32));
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
        use tokio::io::AsyncWriteExt;

        let file = source(b"file-data");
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
        let output = stream.inner.output();
        assert_eq!(
            output
                .windows(b"file-data".len())
                .filter(|window| *window == b"file-data")
                .count(),
            2
        );
        assert_eq!(stream.inner.sendfile_calls.get(), 2);
    }

    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd"
    ))]
    #[tokio::test]
    async fn tcp_target_sends_file_bytes_and_reports_writable() {
        use tokio::io::AsyncReadExt;
        use tokio::net::{TcpListener, TcpStream};

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let client = TcpStream::connect(address).await.unwrap();
        let (mut server, _) = listener.accept().await.unwrap();
        client.writable().await.unwrap();

        let file = source(b"tcp-payload");
        assert_eq!(client.try_sendfile(&file, 0, 11).unwrap(), 11);
        let mut first = [0_u8; 11];
        server.read_exact(&mut first).await.unwrap();
        assert_eq!(&first, b"tcp-payload");

        assert_eq!(client.try_sendfile(&file, 4, 7).unwrap(), 7);
        let mut second = [0_u8; 7];
        server.read_exact(&mut second).await.unwrap();
        assert_eq!(&second, b"payload");

        let mut cx = context();
        assert!(matches!(client.poll_writable(&mut cx), Poll::Ready(Ok(()))));
    }
}

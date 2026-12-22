//! Ask the running daemon to stop over the local transport (`daemon/stop`).
//!
//! Windows has no SIGTERM, so `daemon restart`, takeover and the installer
//! stop the daemon with this request instead. Only the owner-only local
//! transport (the Unix socket or the named pipe, both restricted to the
//! current user) carries it: the daemon answers it in its local connection
//! loop, never in the shared dispatcher the MCP HTTP listener uses.
//!
//! The Unix daemon answers it too; only the socket's owner can reach it.

use scenery_ipc::{blocking, Endpoint};
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

/// The method name the daemon's local connection loop answers.
pub const STOP_METHOD: &str = "daemon/stop";

/// Largest reply frame accepted, so a bad length cannot force a huge allocation.
const MAX_FRAME: usize = 1024 * 1024;

/// The daemon agreed to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StopAck {
    /// The pid the daemon reported, checked against the kernel's server pid.
    pub pid: u32,
}

/// Send `daemon/stop` to the daemon at `endpoint` and wait for its ack.
///
/// Blocking. Frames are a 4-byte big-endian length then JSON, as on the rest
/// of the local transport; frames without an `id` (notifications) are
/// skipped. `timeout` bounds the connect and the whole wait for the ack; a
/// read timeout is returned as `TimedOut` on every platform. Returns
/// `PermissionDenied` unless the kernel-reported server pid equals the pid
/// in the ack, so a stand-in that answers on the endpoint is never taken
/// for the daemon.
///
/// For a caller that has no pid in advance (it takes the pid from the ack).
/// A caller that means to stop one particular pid uses
/// [`request_stop_to_pid`], which sends nothing to any other server.
pub fn request_stop(endpoint: &Endpoint, timeout: Duration) -> io::Result<StopAck> {
    StopRequest::connect(endpoint, timeout)?.send()
}

/// [`request_stop`], but only to the server `expected_pid`: the kernel's
/// server pid is checked right after the connect, before anything is
/// written, and a pipe served by any other pid gets nothing
/// (`PermissionDenied`).
pub fn request_stop_to_pid(
    endpoint: &Endpoint,
    expected_pid: u32,
    timeout: Duration,
) -> io::Result<StopAck> {
    StopRequest::connect_to_pid(endpoint, expected_pid, timeout)?.send()
}

/// A connection to the daemon endpoint on which no stop has been sent yet.
/// Lets a caller act on the verified server pid (for example open and pin a
/// handle to it) between the connect and the send.
pub struct StopRequest {
    stream: blocking::Stream,
    server_pid: Option<u32>,
    deadline: Instant,
}

impl StopRequest {
    /// Connect; `timeout` bounds the connect and, later, the wait for the ack.
    pub fn connect(endpoint: &Endpoint, timeout: Duration) -> io::Result<StopRequest> {
        let deadline = Instant::now() + timeout;
        let stream = blocking::Stream::connect(endpoint, timeout)?;
        let server_pid = stream.server_pid();
        Ok(StopRequest {
            stream,
            server_pid,
            deadline,
        })
    }

    /// Connect, and refuse (`PermissionDenied`, nothing written) unless the
    /// kernel-reported server pid is `expected_pid`.
    pub fn connect_to_pid(
        endpoint: &Endpoint,
        expected_pid: u32,
        timeout: Duration,
    ) -> io::Result<StopRequest> {
        let request = StopRequest::connect(endpoint, timeout)?;
        if request.server_pid != Some(expected_pid) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "the daemon endpoint is not served by pid {expected_pid}; no stop request was sent"
                ),
            ));
        }
        Ok(request)
    }

    /// The kernel-reported pid of the process serving the endpoint.
    pub fn server_pid(&self) -> Option<u32> {
        self.server_pid
    }

    /// Send `daemon/stop` and wait for the ack (see [`request_stop`]).
    pub fn send(mut self) -> io::Result<StopAck> {
        let body = serde_json::to_vec(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": STOP_METHOD, "params": {}
        }))
        .map_err(io::Error::other)?;
        let len = u32::try_from(body.len()).map_err(io::Error::other)?;
        let stream = &mut self.stream;
        stream.write_all(&len.to_be_bytes()).map_err(timed_out)?;
        stream.write_all(&body).map_err(timed_out)?;
        stream.flush().map_err(timed_out)?;

        let reply = loop {
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the daemon did not answer the stop request in time",
                ));
            }
            stream.set_timeouts(Some(remaining), Some(remaining))?;
            let frame = read_frame(stream)?;
            let value: serde_json::Value = serde_json::from_slice(&frame)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            if value.get("id").is_some() {
                break value;
            }
        };

        if let Some(error) = reply.get("error") {
            let message = error
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("unknown error");
            return Err(io::Error::other(format!(
                "the daemon refused the stop request: {message}"
            )));
        }
        let result = reply.get("result");
        let stopping = result
            .and_then(|r| r.get("stopping"))
            .and_then(|s| s.as_bool())
            .unwrap_or(false);
        let pid = result
            .and_then(|r| r.get("pid"))
            .and_then(|p| p.as_u64())
            .and_then(|p| u32::try_from(p).ok());
        let pid = match (stopping, pid) {
            (true, Some(pid)) => pid,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the daemon's answer to the stop request is not a stop ack",
                ))
            }
        };
        if self.server_pid != Some(pid) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the process answering on the daemon endpoint is not the pid it reported",
            ));
        }
        Ok(StopAck { pid })
    }
}

/// Read one length-prefixed frame.
fn read_frame(stream: &mut blocking::Stream) -> io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).map_err(timed_out)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the daemon's reply frame is too large",
        ));
    }
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf).map_err(timed_out)?;
    Ok(buf)
}

/// A read or write timeout is `WouldBlock` on Unix sockets and `TimedOut`
/// on Windows pipes; report both as `TimedOut`.
fn timed_out(e: io::Error) -> io::Error {
    if e.kind() == io::ErrorKind::WouldBlock {
        io::Error::new(io::ErrorKind::TimedOut, e)
    } else {
        e
    }
}

/// A daemon endpoint of its own for a test, under `root` (a temp dir).
#[cfg(test)]
pub(crate) fn test_endpoint(root: &std::path::Path) -> Endpoint {
    #[cfg(unix)]
    let endpoint = Endpoint::from_override(
        root.join("agent.sock")
            .to_str()
            .expect("temp dir path is UTF-8"),
    );
    #[cfg(windows)]
    let endpoint = Endpoint::in_data_dir(root);
    endpoint.expect("test endpoint")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Serve one connection on `endpoint`: read one frame, then answer with a
    /// notification and `answer`.
    fn serve_once(rt: &tokio::runtime::Runtime, endpoint: &Endpoint, answer: serde_json::Value) {
        let mut listener = rt
            .block_on(async { scenery_ipc::IpcListener::bind(endpoint) })
            .unwrap();
        rt.spawn(async move {
            let stream = listener.accept().await.unwrap();
            let (mut reader, mut writer) = stream.into_split();
            let mut len = [0u8; 4];
            reader.read_exact(&mut len).await.unwrap();
            let mut buf = vec![0u8; u32::from_be_bytes(len) as usize];
            reader.read_exact(&mut buf).await.unwrap();
            for frame in [
                serde_json::json!({"jsonrpc": "2.0", "method": "notifications/message"}),
                answer,
            ] {
                let body = serde_json::to_vec(&frame).unwrap();
                writer
                    .write_all(&(body.len() as u32).to_be_bytes())
                    .await
                    .unwrap();
                writer.write_all(&body).await.unwrap();
            }
            writer.flush().await.unwrap();
            // Keep the connection open until the client has read the answer.
            let mut rest = [0u8; 1];
            let _ = reader.read(&mut rest).await;
        });
    }

    #[test]
    fn request_stop_rejects_an_ack_naming_another_pid() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = test_endpoint(dir.path());
        let rt = tokio::runtime::Runtime::new().unwrap();
        serve_once(
            &rt,
            &endpoint,
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": {"stopping": true, "pid": 1}}),
        );
        let err = request_stop(&endpoint, Duration::from_secs(5)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
    }

    #[test]
    fn request_stop_accepts_an_ack_naming_the_server_pid() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = test_endpoint(dir.path());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let pid = std::process::id();
        serve_once(
            &rt,
            &endpoint,
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": {"stopping": true, "pid": pid}}),
        );
        let ack = request_stop(&endpoint, Duration::from_secs(5)).unwrap();
        assert_eq!(ack, StopAck { pid });
    }

    #[test]
    fn request_stop_to_pid_sends_nothing_to_another_server() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let dir = tempfile::tempdir().unwrap();
        let endpoint = test_endpoint(dir.path());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut listener = rt
            .block_on(async { scenery_ipc::IpcListener::bind(&endpoint) })
            .unwrap();
        let got_frame = Arc::new(AtomicBool::new(false));
        let seen = got_frame.clone();
        rt.spawn(async move {
            let stream = listener.accept().await.unwrap();
            let (mut reader, _writer) = stream.into_split();
            let mut byte = [0u8; 1];
            if matches!(reader.read(&mut byte).await, Ok(n) if n > 0) {
                seen.store(true, Ordering::SeqCst);
            }
        });
        // This test process serves the endpoint, so any other pid is wrong.
        let other_pid = std::process::id().wrapping_add(1);
        let err = request_stop_to_pid(&endpoint, other_pid, Duration::from_secs(5)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
        std::thread::sleep(Duration::from_millis(200));
        assert!(!got_frame.load(Ordering::SeqCst), "a stop frame was sent");
    }

    #[test]
    fn request_stop_to_pid_accepts_the_expected_server() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = test_endpoint(dir.path());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let pid = std::process::id();
        serve_once(
            &rt,
            &endpoint,
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": {"stopping": true, "pid": pid}}),
        );
        let ack = request_stop_to_pid(&endpoint, pid, Duration::from_secs(5)).unwrap();
        assert_eq!(ack, StopAck { pid });
    }

    #[test]
    fn request_stop_to_nothing_fails_within_the_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = test_endpoint(dir.path());
        let started = Instant::now();
        let result = request_stop(&endpoint, Duration::from_millis(500));
        assert!(result.is_err(), "nothing is listening: {result:?}");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn request_stop_to_a_silent_server_times_out() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = test_endpoint(dir.path());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut listener = rt
            .block_on(async { scenery_ipc::IpcListener::bind(&endpoint) })
            .unwrap();
        rt.spawn(async move {
            let _stream = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(10)).await;
        });
        let started = Instant::now();
        let err = request_stop(&endpoint, Duration::from_millis(500)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}

//! Line socket helper: write one request and read up to the first newline (or EOF). Used by
//! [`crate::snapctl`] (TCP JSON-RPC) and [`crate::lights`] (Unix line protocol); both speak
//! "request in, one reply line out". Generic over the stream type.

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

const MAX: usize = 4 * 1024 * 1024;

/// Limit for write and read of a single daemon request. 3 s is extremely generous (snapserver
/// and the dirigera daemon normally answer within milliseconds) and only applies to a real
/// hang: a daemon that accepts the connection but never answers. Without it the calling HTTP
/// handler would block forever.
const IO_TIMEOUT: Duration = Duration::from_secs(3);

/// Writes `request`, reads up to the first `\n` (or EOF/MAX) and returns the trimmed reply.
/// Fails with `ErrorKind::TimedOut` after [`IO_TIMEOUT`] if the daemon accepts but does not
/// answer completely.
pub async fn exchange<S>(stream: S, request: &[u8]) -> std::io::Result<String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    exchange_with_timeout(stream, request, IO_TIMEOUT).await
}

/// Core of [`exchange`] with an explicit timeout, so that tests can use a short one.
async fn exchange_with_timeout<S>(
    mut stream: S,
    request: &[u8],
    dur: Duration,
) -> std::io::Result<String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let io = async {
        stream.write_all(request).await?;
        let mut buf = Vec::with_capacity(512);
        let mut tmp = [0u8; 8192];
        loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.contains(&b'\n') || buf.len() > MAX {
                break;
            }
        }
        Ok::<_, std::io::Error>(String::from_utf8_lossy(&buf).trim().to_string())
    };
    match timeout(dur, io).await {
        Ok(res) => res,
        Err(_elapsed) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "linesock: daemon does not answer (timeout)",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::{exchange, exchange_with_timeout};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn times_out_on_a_hanging_peer() {
        // The server accepts and reads the request but never answers; it stays alive so that
        // no EOF ends the read.
        let (client, mut server) = tokio::io::duplex(64);
        tokio::spawn(async move {
            let mut b = [0u8; 16];
            let _ = server.read(&mut b).await;
            // Never answer, keep the connection open.
            std::future::pending::<()>().await;
        });
        let err = exchange_with_timeout(client, b"PING\n", Duration::from_millis(50))
            .await
            .expect_err("must time out");
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn writes_request_and_reads_to_newline() {
        let (client, mut server) = tokio::io::duplex(64);
        tokio::spawn(async move {
            let mut b = [0u8; 16];
            let n = server.read(&mut b).await.unwrap();
            assert_eq!(&b[..n], b"PING\n");
            server.write_all(b"  PONG  \n").await.unwrap();
        });
        let out = exchange(client, b"PING\n").await.unwrap();
        assert_eq!(out, "PONG"); // trimmed
    }

    #[tokio::test]
    async fn eof_without_newline_returns_the_rest() {
        let (client, server) = tokio::io::duplex(64);
        tokio::spawn(async move {
            let mut s = server;
            s.write_all(b"PART").await.unwrap();
            drop(s); // EOF without newline
        });
        let out = exchange(client, b"x").await.unwrap();
        assert_eq!(out, "PART");
    }
}

//! Reading media datagrams in batches without waiting for future ones.

use std::future::Future;
use std::task::Poll;
use std::time::Duration;

use bytes::Bytes;

/// Wait up to `first_wait` for one datagram, then take every datagram that is
/// already queued (up to `max` in total) and return at once.
///
/// An empty batch means nothing arrived within `first_wait`.
///
/// The desktop viewer used to restart a 2 ms timeout for every further
/// datagram. On a busy stream a new shard nearly always lands within 2 ms, so
/// the batch kept growing across several frames, and a frame that had already
/// arrived waited for later ones before it was decoded. Android fixed this in
/// its own loop earlier; both now share this helper.
pub async fn read_batch(
    conn: &quinn::Connection,
    first_wait: Duration,
    max: usize,
) -> Result<Vec<Bytes>, quinn::ConnectionError> {
    let first = match tokio::time::timeout(first_wait, conn.read_datagram()).await {
        Ok(result) => result?,
        Err(_) => return Ok(Vec::new()),
    };
    let mut batch = Vec::with_capacity(max.clamp(1, 256));
    batch.push(first);
    std::future::poll_fn(|cx| {
        while batch.len() < max {
            match std::pin::pin!(conn.read_datagram()).poll(cx) {
                Poll::Ready(Ok(next)) => batch.push(next),
                // Hand back what was read; the next call reports the error.
                Poll::Ready(Err(_)) | Poll::Pending => break,
            }
        }
        Poll::Ready(())
    })
    .await;
    Ok(batch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;
    use streambeam_net::{Identity, client_config, server_config};

    async fn pair() -> (quinn::Endpoint, quinn::Connection, quinn::Connection) {
        let host = Identity::generate().unwrap();
        let client = Identity::generate().unwrap();
        let server = quinn::Endpoint::server(
            server_config(&host).unwrap(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
        )
        .unwrap();
        let addr = server.local_addr().unwrap();
        let mut ep = quinn::Endpoint::client(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        ep.set_default_client_config(client_config(&client, host.public_key()).unwrap());
        let accept = tokio::spawn(async move {
            let conn = server.accept().await.unwrap().await.unwrap();
            (server, conn)
        });
        let client_conn = ep.connect(addr, "localhost").unwrap().await.unwrap();
        let (server, host_conn) = accept.await.unwrap();
        drop(ep);
        (server, host_conn, client_conn)
    }

    #[tokio::test]
    async fn takes_what_is_queued_and_does_not_wait_for_more() {
        let (_server, host, client) = pair().await;
        for i in 0..5u8 {
            host.send_datagram(vec![i; 100].into()).unwrap();
        }
        // Let all five arrive before reading.
        let mut first = read_batch(&client, Duration::from_secs(5), 64)
            .await
            .unwrap();
        while first.len() < 5 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            first.extend(
                read_batch(&client, Duration::from_secs(5), 64)
                    .await
                    .unwrap(),
            );
        }
        assert_eq!(first.len(), 5);

        // Nothing queued: returns empty after `first_wait`, not later.
        let t = std::time::Instant::now();
        let empty = read_batch(&client, Duration::from_millis(30), 64)
            .await
            .unwrap();
        assert!(empty.is_empty());
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test]
    async fn respects_the_batch_limit() {
        let (_server, host, client) = pair().await;
        for i in 0..10u8 {
            host.send_datagram(vec![i; 100].into()).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let batch = read_batch(&client, Duration::from_secs(5), 4)
            .await
            .unwrap();
        assert_eq!(batch.len(), 4);
        assert_eq!(batch[0][0], 0);
    }

    /// The desktop viewer's backlog detection needs a whole backlog in one batch.
    #[tokio::test]
    async fn a_large_backlog_comes_back_in_one_batch() {
        let (_server, host, client) = pair().await;
        for _ in 0..1000 {
            host.send_datagram_wait(vec![7; 100].into()).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        let batch = read_batch(&client, Duration::from_secs(5), 4096)
            .await
            .unwrap();
        assert!(batch.len() > 900, "got {}", batch.len());
    }

    #[tokio::test]
    async fn a_closed_connection_is_an_error() {
        let (_server, host, client) = pair().await;
        host.close(0u32.into(), b"bye");
        let err = read_batch(&client, Duration::from_secs(5), 64).await;
        assert!(err.is_err());
    }
}

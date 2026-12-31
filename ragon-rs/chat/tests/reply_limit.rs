//! A messenger server's reply is read up to a limit (specs/DREAMFERENCE_RAGON_CHAT.md): the
//! bridge stops reading there, whatever length the server goes on to send (tracker #5199).

use std::future::Future;
use std::net::Ipv4Addr;
use std::time::Duration;

use ragon_chat::discord::DiscordApi;
use ragon_chat::matrix::MatrixApi;
use ragon_chat::wechat_ilink::IlinkApi;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const MIB: usize = 1024 * 1024;

/// A stand-in whose replies name no length: `bytes` of body, and then neither more nor an end.
async fn unending(bytes: usize) -> String {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut request = [0u8; 4096];
                let _ = stream.read(&mut request).await;
                let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"pad\":\"";
                let _ = stream.write_all(head.as_bytes()).await;
                let block = vec![b'a'; MIB];
                for _ in 0..bytes / MIB {
                    if stream.write_all(&block).await.is_err() {
                        return;
                    }
                }
                // Held open: a reader without a limit waits here for the rest.
                tokio::time::sleep(Duration::from_secs(600)).await;
                drop(stream);
            });
        }
    });
    root
}

/// What `call` failed with, when it gave up by itself and did not wait for the body's end.
async fn refused<T: std::fmt::Debug, E: std::fmt::Display>(call: impl Future<Output = Result<T, E>>) -> String {
    let done = tokio::time::timeout(Duration::from_secs(15), call).await;
    done.expect("the reply is still being read").expect_err("the reply was taken whole").to_string()
}

#[tokio::test]
#[ignore = "bug #5199"]
async fn a_discord_reply_is_read_up_to_a_limit() {
    let api = DiscordApi::new(&unending(17 * MIB).await, "token");
    let why = refused(async { api.send("1", serde_json::json!({})).await.map_err(|err| err.description) }).await;
    assert!(why.contains("larger than the bridge reads"), "{why}");
    let why = refused(async { api.upload("1", "a.txt", b"a").await.map_err(|err| err.description) }).await;
    assert!(why.contains("larger than the bridge reads"), "{why}");
}

#[tokio::test]
#[ignore = "bug #5199"]
async fn a_matrix_reply_and_file_are_read_up_to_a_limit() {
    let api = MatrixApi::new(&unending(65 * MIB).await, "token");
    let why = refused(async { api.sync(None).await.map_err(|err| err.error) }).await;
    assert!(why.contains("larger than the bridge reads"), "{why}");
    let why = refused(async { api.upload("a.txt", vec![b'a']).await.map_err(|err| err.error) }).await;
    assert!(why.contains("larger than the bridge reads"), "{why}");
    let why = refused(async { api.download("mxc://server/media").await.map_err(|err| err.error) }).await;
    assert!(why.contains("larger than the bridge takes"), "{why}");
}

#[tokio::test]
#[ignore = "bug #5199"]
async fn a_wechat_reply_is_read_up_to_a_limit() {
    let api = IlinkApi::new(&unending(17 * MIB).await, "token");
    let why = refused(async { api.send_text("user", "hello", "context").await.map_err(|err| err.message) }).await;
    assert!(why.contains("larger than the bridge reads"), "{why}");
}

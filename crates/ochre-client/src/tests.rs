#![expect(clippy::unwrap_used, reason = "tests")]

use super::*;
use ochre_wire::{ClientMessage, Empty, ServerMessage, WireError, method};
use std::time::Duration;

fn client() -> (Client, crate::LinkEnd) {
    let (link, end) = Link::pair();
    (Client::over(link, &tokio::runtime::Handle::current()), end)
}

#[tokio::test]
async fn an_answer_reaches_the_call_with_its_id() {
    let (client, mut host) = client();
    let call = tokio::spawn({
        let client = client.clone();
        async move { client.call::<method::Ping>(Empty {}).await }
    });
    let Some(ClientMessage::Request { id, method, .. }) = host.incoming.recv().await else {
        panic!("a request");
    };
    assert_eq!(method, "ping");
    host.outgoing
        .send(ServerMessage::ok(id, serde_json::json!({})))
        .await
        .unwrap();
    assert_eq!(call.await.unwrap(), Ok(Empty {}));
}

#[tokio::test]
async fn answers_match_their_calls_out_of_order() {
    let (client, mut host) = client();
    let first = tokio::spawn({
        let client = client.clone();
        async move { client.call_raw("a", serde_json::json!(1)).await }
    });
    let Some(ClientMessage::Request { id: a, .. }) = host.incoming.recv().await else {
        panic!()
    };
    let second = tokio::spawn({
        let client = client.clone();
        async move { client.call_raw("b", serde_json::json!(2)).await }
    });
    let Some(ClientMessage::Request { id: b, .. }) = host.incoming.recv().await else {
        panic!()
    };
    assert_ne!(a, b);
    host.outgoing
        .send(ServerMessage::ok(b, "second".into()))
        .await
        .unwrap();
    host.outgoing
        .send(ServerMessage::ok(a, "first".into()))
        .await
        .unwrap();
    assert_eq!(first.await.unwrap(), Ok("first".into()));
    assert_eq!(second.await.unwrap(), Ok("second".into()));
}

#[tokio::test]
async fn a_wire_error_comes_back_as_one() {
    let (client, mut host) = client();
    let call = tokio::spawn({
        let client = client.clone();
        async move { client.call_raw("x", serde_json::Value::Null).await }
    });
    let Some(ClientMessage::Request { id, .. }) = host.incoming.recv().await else {
        panic!()
    };
    let error = WireError::new("forbidden", "no");
    host.outgoing
        .send(ServerMessage::err(id, error.clone()))
        .await
        .unwrap();
    assert_eq!(call.await.unwrap(), Err(ClientError::Wire(error)));
}

#[tokio::test]
async fn a_wrong_shaped_answer_is_a_decode_error() {
    let (client, mut host) = client();
    let call = tokio::spawn({
        let client = client.clone();
        async move {
            client
                .call::<method::ListThreads>(ochre_wire::ListThreadsParams {
                    include_archived: false,
                })
                .await
        }
    });
    let Some(ClientMessage::Request { id, .. }) = host.incoming.recv().await else {
        panic!()
    };
    host.outgoing
        .send(ServerMessage::ok(id, "nope".into()))
        .await
        .unwrap();
    assert!(matches!(call.await.unwrap(), Err(ClientError::Decode(_))));
}

#[tokio::test]
async fn a_call_on_a_closed_link_fails_and_so_does_one_waiting() {
    let (client, host) = client();
    let waiting = tokio::spawn({
        let client = client.clone();
        async move { client.call_raw("x", serde_json::Value::Null).await }
    });
    tokio::task::yield_now().await;
    drop(host);
    assert_eq!(waiting.await.unwrap(), Err(ClientError::Closed));
    assert_eq!(
        client.call_raw("y", serde_json::Value::Null).await,
        Err(ClientError::Closed)
    );
}

#[tokio::test(start_paused = true)]
async fn a_call_gives_up_after_the_timeout() {
    let (link, _host) = Link::pair();
    let client = Client::over_with(
        link,
        &tokio::runtime::Handle::current(),
        Some(Duration::from_secs(5)),
    );
    let call = tokio::spawn(async move { client.call_raw("slow", serde_json::Value::Null).await });
    assert_eq!(call.await.unwrap(), Err(ClientError::Timeout));
}

#[tokio::test]
async fn everything_but_answers_goes_to_listeners() {
    let (client, host) = client();
    let mut feed = client.listen();
    host.outgoing
        .send(ServerMessage::Synchronized { seq: 7 })
        .await
        .unwrap();
    assert_eq!(
        *feed.recv().await.unwrap(),
        ServerMessage::Synchronized { seq: 7 }
    );
}

#[tokio::test]
async fn the_hello_is_kept_for_late_askers() {
    let (client, host) = client();
    let hello = ServerMessage::Hello {
        protocol: 1,
        host_id: "h".into(),
        home_id: "m".into(),
        features: vec![],
    };
    host.outgoing.send(hello.clone()).await.unwrap();
    tokio::task::yield_now().await;
    assert_eq!(*client.hello().await.unwrap(), hello);
}

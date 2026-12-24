use super::*;
use axum::{Router, routing::get};
use std::sync::Arc;
use tokio::{
    net::TcpStream,
    sync::{Notify, oneshot},
    time::{sleep, timeout},
};

#[tokio::test]
async fn planned_stop_stops_accepting_but_finishes_in_flight_http() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let app = Router::new().route(
        "/work",
        get({
            let (entered, release) = (entered.clone(), release.clone());
            move || async move {
                entered.notify_one();
                release.notified().await;
                "finished"
            }
        }),
    );
    let (stop, signal) = oneshot::channel();
    let server = tokio::spawn(serve_until(
        listener,
        app,
        async {
            signal.await.unwrap();
        },
        Duration::from_secs(5),
        None,
    ));
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let reply = tokio::spawn(client.get(format!("http://{address}/work")).send());
    timeout(Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    stop.send(()).unwrap();
    timeout(Duration::from_secs(2), async {
        while let Ok(Ok(_)) = timeout(Duration::from_millis(100), TcpStream::connect(address)).await
        {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("listening socket must close before accepted requests finish");
    assert!(!server.is_finished());
    release.notify_one();
    let result = timeout(Duration::from_secs(2), reply)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(result.text().await.unwrap(), "finished");
    assert_eq!(
        timeout(Duration::from_secs(2), server)
            .await
            .unwrap()
            .unwrap(),
        Ok(())
    );
}

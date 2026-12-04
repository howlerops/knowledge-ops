#![allow(clippy::unwrap_used)]
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

#[tokio::test]
async fn probe() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let pa = l.local_addr().unwrap();
    let h = tokio::spawn(async move {
        let (s, _) = l.accept().await.unwrap();
        let mut r = BufReader::new(s);
        let mut line = String::new();
        r.read_line(&mut line).await.unwrap();
        let _ = r.get_mut().write_all(b"HTTP/1.1 502 no\r\n\r\n").await;
        line
    });
    let addr: std::net::SocketAddr = "203.0.113.9:8443".parse().unwrap();
    let c = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(format!("http://{pa}")).unwrap())
        .resolve_to_addrs("model.example", &[addr])
        .build().unwrap();
    let _ = c.post("https://model.example:8443/x").send().await;
    println!("PROXY SAW: {}", h.await.unwrap());
}

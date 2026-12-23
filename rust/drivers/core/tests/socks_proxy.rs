//! OGANESSON_V1 T4.1(F1/F2):`socks5` 代理真连通 + 代理不可用 fail-closed。
//!
//! 判据:
//! 1. 经 `proxy::client_for("socks5://…")` 的 HTTP 请求只能走 SOCKS5 隧道
//!    (mock 自己应答;若客户端仍走直连必败 —— `203.0.113.10` 不可达);
//! 2. 代理端口不可达时请求必须以错误终止,绝不回落到直连(本地 HTTP 服务在
//!    场,直连本可成功)。
use hermes_core_drivers::proxy;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

/// 极简 SOCKS5 服务端:无认证 + CONNECT,把目标地址回报后由测试断言,
/// 再在隧道内直接应答一条 HTTP 响应(证明请求字节确实经由隧道)。
async fn socks5_mock(expected_port: u16) -> (u16, oneshot::Receiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        // greeting: VER NMETHODS METHODS...
        let mut head = [0u8; 2];
        sock.read_exact(&mut head).await.unwrap();
        assert_eq!(head[0], 5, "socks version");
        let mut methods = vec![0u8; head[1] as usize];
        sock.read_exact(&mut methods).await.unwrap();
        sock.write_all(&[5, 0]).await.unwrap(); // no auth
                                                // request: VER CMD RSV ATYP ADDR PORT
        let mut req = [0u8; 4];
        sock.read_exact(&mut req).await.unwrap();
        assert_eq!(req[0], 5);
        assert_eq!(req[1], 1, "CONNECT");
        let target_port = match req[3] {
            1 => {
                let mut addr = [0u8; 4];
                sock.read_exact(&mut addr).await.unwrap();
                let mut p = [0u8; 2];
                sock.read_exact(&mut p).await.unwrap();
                u16::from_be_bytes(p)
            }
            3 => {
                let mut len = [0u8; 1];
                sock.read_exact(&mut len).await.unwrap();
                let mut host = vec![0u8; len[0] as usize];
                sock.read_exact(&mut host).await.unwrap();
                let mut p = [0u8; 2];
                sock.read_exact(&mut p).await.unwrap();
                u16::from_be_bytes(p)
            }
            other => panic!("unexpected address type {other}"),
        };
        assert_eq!(target_port, expected_port, "CONNECT target port");
        sock.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
            .await
            .unwrap(); // success
                       // 读完 HTTP 请求头(隧道内字节),再回一整条 HTTP 响应。
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        while !buf.ends_with(b"\r\n\r\n") {
            sock.read_exact(&mut byte).await.unwrap();
            buf.push(byte[0]);
        }
        assert!(String::from_utf8_lossy(&buf).starts_with("GET /health HTTP/1.1"));
        sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .unwrap();
        let _ = tx.send(());
    });
    (port, rx)
}

#[tokio::test]
async fn socks5_proxy_carries_the_request_through_the_tunnel() {
    // 目标主机是不可达的文档地址:只有走 SOCKS 隧道(mock 应答)才可能成功。
    let target_port = 18080u16;
    let (proxy_port, done) = socks5_mock(target_port).await;
    let client = proxy::client_for(&format!("socks5://127.0.0.1:{proxy_port}"), false).unwrap();
    let resp = client
        .get(format!("http://203.0.113.10:{target_port}/health"))
        .send()
        .await
        .expect("request must travel through the socks5 tunnel");
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.text().await.unwrap(), "ok");
    done.await.unwrap();
}

#[tokio::test]
async fn unreachable_proxy_fails_closed_instead_of_going_direct() {
    // 本地直连目标(若客户端回落直连,这一请求会成功)。
    let direct = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let direct_port = direct.local_addr().unwrap().port();
    let direct_task = tokio::spawn(async move {
        if let Ok((mut sock, _)) = direct.accept().await {
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await;
            let _ = sock
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\ndirect",
                )
                .await;
        }
    });
    // 取一个确定无人监听的端口:绑定后立刻释放。
    let unused = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let client = proxy::client_for(&format!("socks5://127.0.0.1:{unused}"), false).unwrap();
    let err = client
        .get(format!("http://127.0.0.1:{direct_port}/"))
        .send()
        .await
        .expect_err("unreachable proxy must fail closed, never fall back to direct");
    assert!(
        !format!("{err}").contains("direct"),
        "no direct fallback: {err}"
    );
    direct_task.abort();
}

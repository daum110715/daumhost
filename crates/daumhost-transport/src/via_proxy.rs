use daumhost_core::error::{CoreError, CoreResult};
use rustls_pki_types::ServerName;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

const DOH_ENDPOINTS: &[&str] = &[
    "https://223.5.5.5/resolve",
    "https://1.1.1.1/dns-query",
];

/// Resolves a hostname using DNS-over-HTTPS (bypassing broken system resolvers or Clash fake-IPs).
pub async fn resolve_over_https(host: &str) -> CoreResult<String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .build()
        .map_err(|e| CoreError::Internal(e.to_string()))?;

    for base in DOH_ENDPOINTS {
        let url = format!("{base}?name={host}&type=A");
        if let Ok(resp) = client
            .get(&url)
            .header("accept", "application/dns-json")
            .send()
            .await
        {
            if let Ok(json) = resp.json::<serde_json::Value>().await {
                if let Some(answers) = json.get("Answer").and_then(|v| v.as_array()) {
                    for ans in answers {
                        if ans.get("type").and_then(|t| t.as_u64()) == Some(1) {
                            if let Some(ip) = ans.get("data").and_then(|d| d.as_str()) {
                                return Ok(ip.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    Err(CoreError::Internal("no answer over HTTPS DNS".into()))
}

pub async fn resolve_host(host: &str) -> CoreResult<String> {
    if host.parse::<IpAddr>().is_ok() {
        return Ok(host.to_string());
    }
    let sys = tokio::net::lookup_host((host, 443));
    let doh = resolve_over_https(host);
    tokio::pin!(sys);
    tokio::pin!(doh);

    let first = tokio::select! {
        res = &mut sys => match res {
            Ok(mut addrs) => addrs.find(|a| a.is_ipv4()).map(|a| a.ip().to_string()),
            Err(_) => None,
        },
        res = &mut doh => res.ok(),
    };

    if let Some(ip) = first {
        // Avoid Clash/proxy fake-IP 198.18.0.0/15 if DoH answers within 1s
        if ip.starts_with("198.18.") || ip.starts_with("198.19.") {
            if let Ok(Ok(real)) =
                tokio::time::timeout(Duration::from_secs(1), resolve_over_https(host)).await
            {
                return Ok(real);
            }
        }
        return Ok(ip);
    }
    resolve_over_https(host).await
}

async fn bridge_upgraded<S>(mut stream: S, host: &str, host_header: &str, path: &str) -> CoreResult<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nConnection: Upgrade\r\nUpgrade: daumhost-ssh\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await?;
    stream.flush().await?;

    // Read HTTP response headers up to \r\n\r\n, preserving any trailing bytes (head)
    let mut header_buf = Vec::with_capacity(512);
    let mut tmp = [0u8; 4096];
    let head_offset = loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Err(CoreError::Internal(format!(
                "{host} closed connection before 101"
            )));
        }
        header_buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = header_buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if header_buf.len() > 8192 {
            return Err(CoreError::Internal("bridge response header too large".into()));
        }
    };

    let header_str = String::from_utf8_lossy(&header_buf[..head_offset]);
    let status_line = header_str.lines().next().unwrap_or("unknown");
    if !status_line.starts_with("HTTP/1.1 101") && !status_line.starts_with("HTTP/1.0 101") {
        return Err(CoreError::Denied(format!("{host_header} answered {status_line}")));
    }

    let mut stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    if head_offset < header_buf.len() {
        stdout.write_all(&header_buf[head_offset..]).await?;
        stdout.flush().await?;
    }

    let (mut sr, mut sw) = tokio::io::split(stream);
    let up = tokio::io::copy(&mut stdin, &mut sw);
    let down = tokio::io::copy(&mut sr, &mut stdout);
    tokio::select! {
        _ = up => {}
        _ = down => {}
    }
    Ok(())
}

/// Runs as ssh ProxyCommand (`daumhostd via https://<host>/<token>` or `http://<host>/<token>`),
/// establishing TLS when `https://`, upgrading to `daumhost-ssh`, and bridging stdin/stdout.
pub async fn run_via_proxy(raw_url: &str) -> CoreResult<()> {
    let parsed = reqwest::Url::parse(raw_url)
        .map_err(|_| CoreError::InvalidInput("usage: daumhostd via https://<host>/<token>".into()))?;
    let secure = parsed.scheme().eq_ignore_ascii_case("https");
    if !secure && !parsed.scheme().eq_ignore_ascii_case("http") {
        return Err(CoreError::InvalidInput(
            "via URL must use https:// or http://".into(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| CoreError::InvalidInput("missing host in via URL".into()))?;
    let port = parsed.port_or_known_default().unwrap_or(if secure { 443 } else { 80 });
    let path = parsed.path();
    let addr = resolve_host(host).await?;

    let tcp = tokio::time::timeout(
        Duration::from_secs(20),
        TcpStream::connect((addr.as_str(), port)),
    )
    .await
    .map_err(|_| CoreError::Internal(format!("no answer from {host}")))?
    .map_err(|e| CoreError::Internal(e.to_string()))?;
    let _ = tcp.set_nodelay(true);

    let host_header = match parsed.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    };

    if secure {
        let mut root_store = rustls::RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls_cfg = rustls::ClientConfig::builder()
            .with_root_certificates(root_store)
            .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(tls_cfg));
        let server_name = ServerName::try_from(host.to_string())
            .map_err(|_| CoreError::InvalidInput(format!("invalid TLS server name: {host}")))?;
        let tls_stream = tokio::time::timeout(
            Duration::from_secs(20),
            connector.connect(server_name, tcp),
        )
        .await
        .map_err(|_| CoreError::Internal(format!("TLS handshake timeout with {host}")))?
        .map_err(|e| CoreError::Internal(format!("TLS handshake failed with {host}: {e}")))?;
        bridge_upgraded(tls_stream, host, &host_header, path).await
    } else {
        bridge_upgraded(tcp, host, &host_header, path).await
    }
}

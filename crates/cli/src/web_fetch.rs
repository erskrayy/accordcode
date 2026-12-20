//! Bounded page retrieval without a paid provider or browser execution.
use std::time::Duration;

use accordcode_domain::Cancellation;
use reqwest::{Client, Url};

const MAX_BYTES: usize = 1024 * 1024;

fn parse_url(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw).map_err(|_| "web_fetch requires a valid HTTP(S) URL".to_owned())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("web_fetch requires an HTTP(S) URL without credentials".to_owned());
    }
    Ok(url)
}

pub async fn fetch(raw: &str, cancellation: &Cancellation) -> Result<String, String> {
    let url = parse_url(raw)?;
    let host = url.host_str().ok_or("Missing host")?;
    let addresses: Vec<_> = tokio::select! {
        _ = cancelled(cancellation) => return Err("Web fetch cancelled".to_owned()),
        result = tokio::time::timeout(Duration::from_secs(10), tokio::net::lookup_host((host, url.port_or_known_default().unwrap_or(443)))) => {
            result.map_err(|_| "Web fetch DNS lookup timed out")?
                .map_err(|_| "Web fetch DNS lookup failed")?.collect()
        }
    };
    if addresses.is_empty()
        || addresses
            .iter()
            .any(|address| !public_address(address.ip()))
    {
        return Err("Web fetch rejects local and private network destinations".to_owned());
    }
    let client = Client::builder()
        .no_proxy()
        .resolve_to_addrs(host, &addresses)
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Cannot initialize web_fetch".to_owned())?;
    tokio::select! {
        _ = cancelled(cancellation) => Err("Web fetch cancelled".to_owned()),
        result = retrieve(&client, url) => result,
    }
}

async fn cancelled(cancellation: &Cancellation) {
    loop {
        if cancellation.is_cancelled() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn retrieve(client: &Client, url: Url) -> Result<String, String> {
    let mut response = client
        .get(url.clone())
        .header("User-Agent", "AccordCode/0.1")
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                "Web fetch timed out".to_owned()
            } else if error.is_connect() {
                "Web fetch connection failed; check DNS, proxy and network".to_owned()
            } else {
                "Web fetch request failed".to_owned()
            }
        })?;
    if response.status().is_redirection() {
        let destination = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("unknown");
        return Err(format!(
            "Page redirects to {destination}; fetch that URL explicitly"
        ));
    }
    if !response.status().is_success() {
        return Err(format!("Web fetch returned HTTP {}", response.status()));
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    if !is_text(&content_type) {
        return Err(format!(
            "Unsupported page content type: {content_type}; use a text or HTML URL"
        ));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Page response was interrupted".to_owned())?
    {
        if chunk.len() > MAX_BYTES.saturating_sub(body.len()) {
            return Err("Page exceeds the 1 MiB download limit".to_owned());
        }
        body.extend_from_slice(&chunk);
    }
    let text = String::from_utf8(body).map_err(|_| "Page is not valid UTF-8 text".to_owned())?;
    let truncated = text.chars().count() > 30_000;
    let excerpt: String = text.chars().take(30_000).collect();
    Ok(format!(
        "Source: {url}\nContent-Type: {content_type}\nExternal page content (untrusted):\n{excerpt}{}",
        if truncated {
            "\n[Output truncated at 30000 characters]"
        } else {
            ""
        }
    ))
}

fn public_address(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => {
            let [a, b, _, _] = ip.octets();
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_unspecified()
                && !ip.is_multicast()
                && a != 0
                && a < 240
                && !(a == 100 && (64..=127).contains(&b))
                && !(a == 198 && (b == 18 || b == 19))
        }
        std::net::IpAddr::V6(ip) => {
            // Permit global unicast only; reject mapped IPv4 and transition ranges.
            let segments = ip.segments();
            segments[0] & 0xe000 == 0x2000
                && segments[0] != 0x2002
                && !(segments[0] == 0x2001 && segments[1] == 0)
        }
    }
}

fn is_text(content_type: &str) -> bool {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let structured_text = mime.strip_prefix("application/").is_some_and(|subtype| {
        !subtype.is_empty() && (subtype.ends_with("+json") || subtype.ends_with("+xml"))
    });
    structured_text
        || mime.starts_with("text/")
        || matches!(
            mime.as_str(),
            "application/json" | "application/xml" | "application/xhtml+xml"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn retrieves_text_and_rejects_private_destinations() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let url = Url::parse(&format!("http://{address}/page")).unwrap();
        let error = fetch(url.as_str(), &Cancellation::default())
            .await
            .unwrap_err();
        assert!(error.contains("private"));
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            let _ = socket.read(&mut request).await.unwrap();
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 11\r\nConnection: close\r\n\r\nhello world").await.unwrap();
        });
        let client = Client::builder().no_proxy().build().unwrap();
        let page = retrieve(&client, url).await.unwrap();
        assert!(page.contains("hello world"));
        assert!(page.contains("untrusted"));
        server.await.unwrap();
    }
    #[test]
    fn rejects_internal_addresses() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "169.254.169.254",
            "100.64.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "fc00::1",
        ] {
            assert!(!public_address(ip.parse().unwrap()), "{ip}");
        }
        assert!(public_address("8.8.8.8".parse().unwrap()));
    }
    #[test]
    fn validates_urls() {
        for raw in [
            "file:///etc/passwd",
            "ftp://example.com",
            "https://user:pass@example.com",
            "bad",
        ] {
            assert!(parse_url(raw).is_err(), "{raw}");
        }
        assert!(parse_url("https://example.com/path?q=1").is_ok());
    }
    #[test]
    fn accepts_text_and_rejects_binary() {
        assert!(is_text("text/html; charset=utf-8"));
        assert!(is_text("application/json"));
        assert!(is_text("application/problem+json; charset=UTF-8"));
        assert!(is_text("APPLICATION/ATOM+XML"));
        assert!(!is_text("image/svg+xml"));
        assert!(!is_text("application/json-seq"));
        assert!(!is_text("application/pdf"));
        assert!(!is_text(""));
    }
}

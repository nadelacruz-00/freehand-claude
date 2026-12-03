//! A plain HTTP/1.1 client for the local service's own API: one request per connection, 127.0.0.1 only.
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;
use url::Url;

pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }
}

/// Splits a whole response into status, headers and body (chunked bodies are joined).
pub fn parse_response(raw: &[u8]) -> Option<Reply> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..end]);
    let mut lines = head.split("\r\n");
    let status = lines.next()?.split(' ').nth(1)?.parse().ok()?;
    let headers: Vec<(String, String)> = lines.filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_string(), value.trim().to_string())).collect();
    let mut reply = Reply { status, headers, body: raw[end + 4..].to_vec() };
    if reply.header("transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        reply.body = dechunk(&reply.body);
    } else if let Some(length) = reply.header("content-length").and_then(|v| v.parse::<usize>().ok()) {
        reply.body.truncate(length);
    }
    Some(reply)
}

fn dechunk(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(end) = data.windows(2).position(|w| w == b"\r\n") {
        let size = usize::from_str_radix(String::from_utf8_lossy(&data[..end]).split(';').next().unwrap_or("").trim(),
                                         16).unwrap_or(0);
        if size == 0 || data.len() < end + 2 + size {
            break;
        }
        out.extend_from_slice(&data[end + 2..end + 2 + size]);
        data = &data[(end + 4 + size).min(data.len())..];
    }
    out
}

/// Calls *route* on the service at *address* (its page address, token included): GET without a body, POST with one.
pub fn call(address: &str, route: &str, body: Option<&Value>, timeout: Duration) -> Result<Value, String> {
    let url = Url::parse(address).map_err(|e| e.to_string())?;
    let host = format!("{}:{}", url.host_str().unwrap_or("127.0.0.1"), url.port_or_known_default().unwrap_or(80));
    let addr: SocketAddr = host.parse().map_err(|_| "The local service has no local address.".to_string())?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout).map_err(|e| e.to_string())?;
    stream.set_read_timeout(Some(timeout)).ok();
    stream.set_write_timeout(Some(timeout)).ok();
    let token = crate::token(address);
    let payload = body.map(|b| b.to_string()).unwrap_or_default();
    let method = if body.is_some() { "POST" } else { "GET" };
    let request = format!("{method} {route} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\n\
                           Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                          payload.len());
    stream.write_all(request.as_bytes()).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let reply = parse_response(&raw).ok_or("The local service sent an unreadable reply.")?;
    let data: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
    if !(200..300).contains(&reply.status) {
        let error = data.get("error").and_then(Value::as_str).unwrap_or("The local service refused this operation.");
        return Err(error.to_string());
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_are_read_whole_and_chunked_bodies_joined() {
        let reply = parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nokextra").unwrap();
        assert_eq!((reply.status, reply.body.as_slice()), (200, &b"ok"[..]));
        let raw = b"HTTP/1.1 404 Not Found\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n";
        let chunked = parse_response(raw).unwrap();
        assert_eq!((chunked.status, chunked.body.as_slice()), (404, &b"abcde"[..]));
        assert!(parse_response(b"garbage").is_none());
    }
}

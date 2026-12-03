//! Run from source, the window shows this checkout's UI files (src/freehand/web/) even while an older background
//! service keeps a turn or a terminal alive. The page loads through this local proxy: every request still goes to the
//! service, so its sign-in check, redirects, streams and security headers stay in charge, and only the body of a UI
//! file it served is swapped for the file on disk.
use crate::http::parse_response;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

const TYPES: [(&str, &str); 4] = [("html", "text/html; charset=utf-8"), ("js", "text/javascript; charset=utf-8"),
                                  ("css", "text/css; charset=utf-8"), ("svg", "image/svg+xml")];

/// Starts the proxy on a free local port, forwarding to the `127.0.0.1:port` in *upstream*, which a restarted
/// service may change. Returns the proxy's port.
pub fn start(root: PathBuf, upstream: Arc<Mutex<String>>) -> io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let (root, upstream) = (root.clone(), upstream.lock().map(|u| u.clone()).unwrap_or_default());
            thread::spawn(move || { let _ = handle(client, &root, &upstream); });
        }
    });
    Ok(port)
}

fn files(root: &Path) -> HashMap<String, (PathBuf, &'static str)> {
    let mut files = HashMap::new();
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = Path::new(&name).extension().and_then(|e| e.to_str())
            .and_then(|ext| TYPES.iter().find(|(known, _)| *known == ext)).map(|(_, kind)| *kind);
        if let (Some(kind), true) = (kind, entry.path().is_file()) {
            let route = if name == "index.html" { "/".to_string() } else { format!("/{name}") };
            files.insert(route, (entry.path(), kind));
        }
    }
    files
}

fn read_head(stream: &mut TcpStream) -> io::Result<(String, Vec<u8>)> {
    let mut data = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = data.split_off(end + 4);
            return Ok((String::from_utf8_lossy(&data).into_owned(), rest));
        }
        if data.len() > 65536 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "request head too large"));
        }
        let n = stream.read(&mut buffer)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        data.extend_from_slice(&buffer[..n]);
    }
}

fn handle(mut client: TcpStream, root: &Path, upstream: &str) -> io::Result<()> {
    let (head, rest) = read_head(&mut client)?;
    let mut lines = head.trim_end().split("\r\n");
    let request_line = lines.next().unwrap_or("").to_string();
    let mut parts = request_line.split(' ');
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or("/"));
    let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
    let get = |name: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone());
    let own = format!("http://{}", get("host").unwrap_or_default());
    let upgrade = get("upgrade").is_some();
    // The service accepts only its own Host and Origin (DNS rebinding, cross-site requests): the proxy is its page.
    let mut out = format!("{request_line}\r\n");
    for (key, value) in &headers {
        let value = match key.to_ascii_lowercase().as_str() {
            "host" => upstream.to_string(),
            "origin" if *value == own => format!("http://{upstream}"),
            "connection" if !upgrade => continue,
            "keep-alive" => continue,
            _ => value.clone(),
        };
        out += &format!("{key}: {value}\r\n");
    }
    if !upgrade {
        out += "Connection: close\r\n";                 // one request per connection: each one is looked at
    }
    out += "\r\n";
    let mut server = TcpStream::connect(upstream)?;
    server.write_all(out.as_bytes())?;
    server.write_all(&rest)?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let token = query.split('&').any(|pair| pair == "token" || pair.starts_with("token="));
    let file = if method == "GET" && !token { files(root).remove(path) } else { None };
    let Some((file, kind)) = file else {
        let (mut to_server, mut from_client) = (server.try_clone()?, client.try_clone()?);
        let sending = thread::spawn(move || {
            let _ = io::copy(&mut from_client, &mut to_server);
            let _ = to_server.shutdown(Shutdown::Write);
        });
        let _ = io::copy(&mut server, &mut client);
        let _ = client.shutdown(Shutdown::Both);
        let _ = sending.join();
        return Ok(());
    };
    let mut raw = Vec::new();
    server.read_to_end(&mut raw)?;
    let reply = match parse_response(&raw) {
        Some(reply) => reply,
        None => return client.write_all(&raw),
    };
    // A 404 comes after the service's sign-in check: the service is older than a file added to the UI since.
    let added = reply.status == 404 && path != "/";
    if reply.status != 200 && !added {
        return client.write_all(&raw);
    }
    let mut body = std::fs::read(&file)?;
    if path == "/" {
        // the service puts the chosen theme on the page (server.themed); the page from disk keeps it
        if let Some(theme) = theme(&String::from_utf8_lossy(&reply.body)) {
            let page = String::from_utf8_lossy(&body).replacen("<html", &format!("<html data-theme=\"{theme}\""), 1);
            body = page.into_bytes();
        }
    }
    let mut response = "HTTP/1.1 200 OK\r\n".to_string();
    for (key, value) in &reply.headers {
        let lower = key.to_ascii_lowercase();
        let dropped = ["content-length", "content-encoding", "etag", "last-modified", "content-type",
                       "cache-control", "connection", "transfer-encoding"].contains(&lower.as_str())
            || (added && lower == "content-security-policy");  // the 404's policy is for an error page
        if !dropped {
            response += &format!("{key}: {value}\r\n");
        }
    }
    response += &format!("Content-Type: {kind}\r\nCache-Control: no-store\r\nContent-Length: {}\r\n\
                          Connection: close\r\n\r\n", body.len());
    client.write_all(response.as_bytes())?;
    client.write_all(&body)
}

fn theme(page: &str) -> Option<&'static str> {
    let tag = page.lines().find(|line| line.starts_with("<html"))?;
    let tag = &tag[..tag.find('>').unwrap_or(tag.len())];
    ["light", "dark"].into_iter().find(|theme| tag.contains(&format!(" data-theme=\"{theme}\"")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    type Answer = Box<dyn Fn(&str) -> Vec<u8> + Send>;

    // A stand-in service: answers each request with what the test set, and passes on what it was sent.
    fn service(answers: Arc<Mutex<Answer>>) -> (u16, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen, requests) = mpsc::channel();
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let (head, mut body) = read_head(&mut stream).unwrap();
                let length = head.lines().find_map(|l| l.strip_prefix("Content-Length: "))
                    .and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
                while body.len() < length {
                    let mut more = [0u8; 1024];
                    let n = stream.read(&mut more).unwrap();
                    body.extend_from_slice(&more[..n]);
                }
                let request = head + &String::from_utf8_lossy(&body);
                let answer = (answers.lock().unwrap())(&request);
                seen.send(request).unwrap();
                stream.write_all(&answer).unwrap();
            }
        });
        (port, requests)
    }

    fn fetch(port: u16, request: &str) -> crate::http::Reply {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        parse_response(&raw).unwrap()
    }

    fn get(port: u16, path: &str) -> crate::http::Reply {
        fetch(port, &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"))
    }

    fn reply(status: &str, headers: &str, body: &str) -> Vec<u8> {
        format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
    }

    #[test]
    fn the_checkout_ui_replaces_only_bodies_the_service_agreed_to_serve() {
        let root = std::env::temp_dir().join(format!("freehand-ui-source-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("index.html"), "<!doctype html>\n<html lang=\"en\">\ncurrent page").unwrap();
        std::fs::write(root.join("app.js"), "current script").unwrap();
        std::fs::write(root.join("private.json"), "not a UI asset").unwrap();
        std::fs::write(root.join("splash.js"), "new script").unwrap();
        let old: Answer = Box::new(|_| reply("200 OK", "Content-Security-Policy: default-src 'self'\r\nETag: old\r\n\
            X-Content-Type-Options: nosniff\r\n", "<!doctype html>\n<html lang=\"en\" data-theme=\"dark\">\nold UI"));
        let answers = Arc::new(Mutex::new(old));
        let (service_port, requests) = service(answers.clone());
        let upstream = Arc::new(Mutex::new(format!("127.0.0.1:{service_port}")));
        let port = start(root.clone(), upstream).unwrap();

        let page = get(port, "/");
        assert_eq!(String::from_utf8_lossy(&page.body),
                   "<!doctype html>\n<html data-theme=\"dark\" lang=\"en\">\ncurrent page", "the theme is kept");
        assert_eq!(page.header("content-security-policy"), Some("default-src 'self'"));
        assert_eq!(page.header("cache-control"), Some("no-store"));
        assert_eq!(page.header("content-type"), Some("text/html; charset=utf-8"));
        assert_eq!(page.header("etag"), None);
        let sent = requests.recv().unwrap();
        assert!(sent.contains(&format!("Host: 127.0.0.1:{service_port}\r\n")), "the service sees its own Host");
        assert!(sent.contains("Connection: close\r\n"));
        std::fs::write(root.join("app.js"), "edited after launch").unwrap();
        assert_eq!(get(port, "/app.js").body, b"edited after launch");
        assert!(get(port, "/private.json").body.ends_with(b"old UI"), "not a UI file: the service's answer");
        requests.try_iter().count();

        for status in ["303 See Other", "401 Unauthorized", "403 Forbidden", "503 Service Unavailable"] {
            *answers.lock().unwrap() = Box::new(move |_| reply(status, "Location: /\r\n", "service response"));
            let kept = get(port, "/");
            assert_eq!((kept.body.as_slice(), kept.header("location")), (&b"service response"[..], Some("/")),
                       "{status}");
        }
        // a file added to the UI after the service started: the old service does not know it
        *answers.lock().unwrap() = Box::new(|_| reply("404 Not Found", "Content-Security-Policy: none\r\n", "nope"));
        let added = get(port, "/splash.js");
        assert_eq!((added.status, added.body.as_slice()), (200, &b"new script"[..]));
        assert_eq!(added.header("content-security-policy"), None);
        assert_eq!(get(port, "/missing.js").status, 404);
        *answers.lock().unwrap() = Box::new(|_| reply("403 Forbidden", "", "sign in"));
        assert_eq!(get(port, "/splash.js").body, b"sign in", "a refused sign-in is never bypassed");
        *answers.lock().unwrap() = Box::new(|_| reply("303 See Other", "Location: /\r\n", ""));
        assert_eq!(get(port, "/?token=test-only").status, 303, "the service takes the token itself");
        requests.try_iter().count();

        *answers.lock().unwrap() =
            Box::new(|request| reply("200 OK", "", &request[request.find("\r\n\r\n").unwrap()..]));
        let body = "{\"changes\":{}}";
        let posted = fetch(port, &format!("POST /api/workbench/state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
            Origin: http://127.0.0.1:{port}\r\nContent-Length: {}\r\n\r\n{body}", body.len()));
        assert!(String::from_utf8_lossy(&posted.body).ends_with(body), "requests that change things pass whole");
        let sent = requests.recv().unwrap();
        assert!(sent.contains(&format!("Origin: http://127.0.0.1:{service_port}\r\n")),
                "the page's Origin is the service's");
        *answers.lock().unwrap() =
            Box::new(|_| b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: hi\n".to_vec());
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let events = format!("GET /api/sessions/test/events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        stream.write_all(events.as_bytes()).unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        assert!(raw.ends_with(b"\r\n\r\ndata: hi\n"), "streams pass untouched");
        std::fs::remove_dir_all(&root).unwrap();
    }
}

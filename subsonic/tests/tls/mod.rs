//! A small real server for tests, over http or https with a certificate of its
//! own: it notes every request that reaches it, so a test sees what the client
//! really sent. The certificates are made by openssl when a test runs.

#![allow(dead_code)] // Each test program uses a part of it.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

/// An authority, and the certificates it signs. Only in memory: openssl gets
/// its files in a directory that goes right after.
pub struct Certificates {
    authority: Vec<u8>,
    key: Vec<u8>,
}

/// A directory of openssl's files, removed with it.
struct Files(PathBuf);

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone)]
pub struct Certificate {
    pub der: Vec<u8>,
    config: Arc<rustls::ServerConfig>,
}

impl Certificates {
    pub fn new() -> Self {
        let files = Files::new();
        files.openssl(&[
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:P-256",
            "-nodes",
            "-keyout",
            "ca.key",
            "-out",
            "ca.pem",
            "-subj",
            "/CN=Test authority",
            "-days",
            "3650",
        ]);
        Self {
            authority: files.read("ca.pem"),
            key: files.read("ca.key"),
        }
    }

    /// The same, the only authority this program trusts from now on.
    ///
    /// # Safety
    /// It changes the environment: no other thread may use it meanwhile, and
    /// no client may have been made before.
    pub unsafe fn trusted_by_this_program() -> Self {
        let certificates = Self::new();
        let files = Files::new();
        files.write("ca.pem", &certificates.authority);
        // SAFETY: the caller's word.
        unsafe { std::env::set_var("SSL_CERT_FILE", files.0.join("ca.pem")) };
        // The first client reads the authorities, once for the program.
        subsonic::Client::new("https://localhost", "", "");
        // SAFETY: as above.
        unsafe { std::env::remove_var("SSL_CERT_FILE") };
        certificates
    }

    /// Signed by itself, as made on a server at home.
    pub fn self_signed(&self, name: &str) -> Certificate {
        self.make(name, false, ["20250101000000Z", "21000101000000Z"])
    }

    pub fn self_signed_expired(&self, name: &str) -> Certificate {
        self.make(name, false, ["20200101000000Z", "20210101000000Z"])
    }

    /// Signed by the authority.
    pub fn trusted(&self, name: &str) -> Certificate {
        self.make(name, true, ["20250101000000Z", "21000101000000Z"])
    }

    /// Signed by the authority, and expired since.
    pub fn trusted_expired(&self, name: &str) -> Certificate {
        self.make(name, true, ["20250101000000Z", "20250601000000Z"])
    }

    fn make(&self, name: &str, signed: bool, valid: [&str; 2]) -> Certificate {
        let files = Files::new();
        files.write("ca.pem", &self.authority);
        files.write("ca.key", &self.key);
        let subject = format!("/CN={name}");
        let mut arguments = vec![
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:P-256",
            "-nodes",
            "-keyout",
            "own.key",
            "-out",
            "own.pem",
            "-subj",
            &subject,
            "-not_before",
            valid[0],
            "-not_after",
            valid[1],
            "-addext",
            "subjectAltName=IP:127.0.0.1,DNS:localhost",
            "-addext",
            "basicConstraints=critical,CA:FALSE",
        ];
        if signed {
            arguments.extend(["-CA", "ca.pem", "-CAkey", "ca.key"]);
        }
        files.openssl(&arguments);
        load(&files.0.join("own.pem"), &files.0.join("own.key"))
    }
}

impl Files {
    fn new() -> Self {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vumi-certificates-{}-{}",
            std::process::id(),
            NUMBER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("no temporary directory");
        Self(dir)
    }

    fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.0.join(name)).expect("openssl made no file")
    }

    fn write(&self, name: &str, content: &[u8]) {
        std::fs::write(self.0.join(name), content).expect("no file could be written");
    }

    fn openssl(&self, arguments: &[&str]) {
        let output = std::process::Command::new("openssl")
            .args(arguments)
            .current_dir(&self.0)
            .output()
            .expect("openssl is missing");
        assert!(
            output.status.success(),
            "openssl: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn load(pem: &Path, key: &Path) -> Certificate {
    let certificate = CertificateDer::from_pem_file(pem).expect("no certificate");
    let der = certificate.to_vec();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("no protocol versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![certificate],
            PrivateKeyDer::from_pem_file(key).expect("no key"),
        )
        .expect("the certificate does not work");
    Certificate {
        der,
        config: Arc::new(config),
    }
}

/// What the server does with the connections from now on.
#[derive(Clone, Default)]
struct Behaviour {
    /// None: plain http.
    certificate: Option<Certificate>,
    /// Every request is sent there instead, its path and query kept. "/music":
    /// that is where the server is.
    redirect: Option<String>,
    /// Another program's web page instead of a Subsonic server.
    other: bool,
    /// More than one request on a connection.
    keep: bool,
    /// It takes no token, and an API key only if it has those.
    no_tokens: bool,
    api_keys: bool,
    /// The song every stream gives.
    sound: Arc<Vec<u8>>,
}

pub struct Server {
    pub port: u16,
    behaviour: Arc<Mutex<Behaviour>>,
    /// The head of every request.
    requests: Arc<Mutex<Vec<String>>>,
    connections: Arc<AtomicU32>,
}

impl Server {
    pub fn http() -> Self {
        Self::start(Behaviour::default())
    }

    pub fn https(certificate: &Certificate) -> Self {
        Self::start(Behaviour {
            certificate: Some(certificate.clone()),
            ..Default::default()
        })
    }

    fn start(behaviour: Behaviour) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("no local port");
        let server = Self {
            port: listener.local_addr().expect("no local address").port(),
            behaviour: Arc::new(Mutex::new(behaviour)),
            requests: Arc::default(),
            connections: Arc::default(),
        };
        let behaviour = server.behaviour.clone();
        let requests = server.requests.clone();
        let connections = server.connections.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                connections.fetch_add(1, Ordering::SeqCst);
                let behaviour = behaviour.lock().unwrap().clone();
                let requests = requests.clone();
                std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                    match &behaviour.certificate {
                        Some(certificate) => {
                            let tls = rustls::ServerConnection::new(certificate.config.clone());
                            let tls = tls.expect("no TLS connection");
                            let mut stream = rustls::StreamOwned::new(tls, stream);
                            answer(&mut stream, &behaviour, &requests);
                            stream.conn.send_close_notify();
                            let _ = stream.flush();
                        }
                        None => answer(&mut { stream }, &behaviour, &requests),
                    }
                });
            }
        });
        server
    }

    /// "127.0.0.1:port", as typed without a scheme.
    pub fn address(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    pub fn url(&self, scheme: &str) -> String {
        format!("{scheme}://{}", self.address())
    }

    pub fn set_certificate(&self, certificate: &Certificate) {
        self.behaviour.lock().unwrap().certificate = Some(certificate.clone());
    }

    pub fn redirect_to(&self, url: &str) {
        self.behaviour.lock().unwrap().redirect = Some(url.to_owned());
    }

    pub fn be_another_program(&self) {
        self.behaviour.lock().unwrap().other = true;
    }

    pub fn take_no_tokens(&self, api_keys: bool) {
        let mut behaviour = self.behaviour.lock().unwrap();
        (behaviour.no_tokens, behaviour.api_keys) = (true, api_keys);
    }

    pub fn keep_connections(&self) {
        self.behaviour.lock().unwrap().keep = true;
    }

    pub fn set_sound(&self, sound: Vec<u8>) {
        self.behaviour.lock().unwrap().sound = Arc::new(sound);
    }

    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    /// Whether anything that came carries a login: the user name, the token
    /// or its salt, an API key.
    pub fn got_a_login(&self) -> bool {
        self.requests().iter().any(|head| {
            ["u=", "t=", "s=", "p=", "apiKey="]
                .iter()
                .any(|key| head.contains(&format!("?{key}")) || head.contains(&format!("&{key}")))
        })
    }

    /// Connections that came, those without a request too.
    pub fn connections(&self) -> u32 {
        self.connections.load(Ordering::SeqCst)
    }
}

fn answer(stream: &mut (impl Read + Write), behaviour: &Behaviour, requests: &Mutex<Vec<String>>) {
    let mut head = Vec::new();
    let mut part = [0u8; 4096];
    while !head.windows(4).any(|end| end == b"\r\n\r\n") {
        match stream.read(&mut part) {
            Ok(read) if read > 0 => head.extend_from_slice(&part[..read]),
            // No request: the client went after the handshake, or before it.
            _ => return,
        }
        // Not http (TLS asked of a plain server): a web server says so.
        if !head[0].is_ascii_alphabetic() {
            let _ = stream.write_all(b"HTTP/1.0 400 Bad Request\r\n\r\n");
            return;
        }
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let mut target = head.split(' ').nth(1).unwrap_or("").to_owned();
    let token = target.contains("?u=") || target.contains("&u=");
    let login = if behaviour.no_tokens {
        behaviour.api_keys && target.contains("apiKey=")
    } else {
        token
    };
    requests.lock().unwrap().push(head.clone());
    if let Some(to) = &behaviour.redirect {
        let Some(inside) = target.strip_prefix(to.as_str()) else {
            let _ = write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: {to}{target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            return;
        };
        target = inside.to_owned();
    }
    if target.starts_with("/rest/stream") && !behaviour.other {
        return give_sound(stream, &head, &behaviour.sound);
    }
    let (kind, body) = if behaviour.other {
        ("text/html", "<html>Another program</html>")
    } else if behaviour.no_tokens && token {
        (
            "application/json",
            r#"{"subsonic-response":{"status":"failed","version":"1.16.1","error":{"code":41,"message":"Token-based authentication not supported"}}}"#,
        )
    } else if behaviour.api_keys && target.starts_with("/rest/getOpenSubsonicExtensions") {
        (
            "application/json",
            r#"{"subsonic-response":{"status":"ok","version":"1.16.1","openSubsonicExtensions":[{"name":"apiKeyAuthentication","versions":[1]}]}}"#,
        )
    } else if login && target.starts_with("/rest/tokenInfo") {
        (
            "application/json",
            r#"{"subsonic-response":{"status":"ok","version":"1.16.1","tokenInfo":{"username":"anna"}}}"#,
        )
    } else if login {
        (
            "application/json",
            r#"{"subsonic-response":{"status":"ok","version":"1.16.1","type":"navidrome","serverVersion":"0.66.0"}}"#,
        )
    } else {
        (
            "application/json",
            r#"{"subsonic-response":{"status":"failed","version":"1.16.1","type":"navidrome","serverVersion":"0.66.0","error":{"code":10,"message":"missing parameter: 'u'"}}}"#,
        )
    };
    let connection = if behaviour.keep {
        "keep-alive"
    } else {
        "close"
    };
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: {connection}\r\n\r\n{body}",
        body.len()
    );
    if behaviour.keep {
        answer(stream, behaviour, requests);
    }
}

/// The sound from the byte asked for ("Range: bytes=N-"), at about four times
/// its pace (8 kHz, 16 bit), so a seek needs a new request.
fn give_sound(stream: &mut (impl Read + Write), head: &str, sound: &[u8]) {
    let from = head
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("range: bytes=")
                .map(str::to_owned)
        })
        .and_then(|range| range.trim_end_matches('-').parse::<usize>().ok())
        .filter(|from| *from < sound.len())
        .unwrap_or(0);
    let body = &sound[from..];
    let sent = write!(
        stream,
        "HTTP/1.1 206 Partial Content\r\nContent-Type: audio/x-wav\r\nAccept-Ranges: bytes\r\n\
         Content-Range: bytes {from}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        sound.len() - 1,
        sound.len(),
        body.len()
    );
    if sent.is_err() {
        return;
    }
    for part in body.chunks(8000) {
        if stream.write_all(part).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_millis(125));
    }
}

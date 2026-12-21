// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
//! Egress proxy for Google-backed workers: traffic to the vendor's domains is TLS-terminated, forwarded only for
//! allowlisted host/path pairs; traffic to any other host is tunneled untouched, so worker tools reach the network
//! like a developer's would.

use hudsucker::{
    Body, HttpContext, HttpHandler, Proxy, RequestOrResponse,
    certificate_authority::RcgenAuthority,
    hyper::{Method, Request, Response, StatusCode, header},
    rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair},
    rustls::crypto::aws_lc_rs,
};
use std::collections::HashSet;
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

struct Egress {
    addr: SocketAddr,
    ca_pem: String,
}

fn root() -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("SWARP_MITM_DIR") {
        return Ok(PathBuf::from(dir));
    }
    dirs::data_dir()
        .map(|d| d.join("swarp").join("mitm"))
        .ok_or_else(|| "no data directory".to_string())
}

/// Loads the persistent local CA, creating it on first use.
fn load_ca() -> Result<(String, KeyPair), String> {
    let dir = root()?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let (cert_path, key_path) = (dir.join("ca.pem"), dir.join("ca.key"));
    if let (Ok(cert), Ok(key)) = (
        std::fs::read_to_string(&cert_path),
        std::fs::read_to_string(&key_path),
    ) {
        return Ok((cert, KeyPair::from_pem(&key).map_err(|e| e.to_string())?));
    }
    let key = KeyPair::generate().map_err(|e| e.to_string())?;
    let mut params = CertificateParams::new(Vec::<String>::new()).map_err(|e| e.to_string())?;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params
        .distinguished_name
        .push(DnType::CommonName, "Local CA");
    let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
    std::fs::write(&cert_path, cert.pem()).map_err(|e| e.to_string())?;
    std::fs::write(&key_path, key.serialize_pem()).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600));
    }
    Ok((cert.pem(), key))
}

fn start(rules: &[String], vendor: &[String]) -> Result<Egress, String> {
    let (ca_pem, key) = load_ca()?;
    let issuer = Issuer::from_ca_cert_pem(&ca_pem, key).map_err(|e| e.to_string())?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let handler = Filter {
        rules: Arc::new(rules.iter().cloned().collect()),
        vendor: Arc::new(vendor.iter().map(|h| h.to_ascii_lowercase()).collect()),
        seen: Arc::default(),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        runtime.block_on(async move {
            let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
                return;
            };
            let ca = RcgenAuthority::new(issuer, 1_000, aws_lc_rs::default_provider());
            let Ok(proxy) = Proxy::builder()
                .with_listener(listener)
                .with_ca(ca)
                .with_rustls_connector(aws_lc_rs::default_provider())
                .with_http_handler(handler)
                .build()
            else {
                return;
            };
            let _ = proxy.start().await;
        });
    });
    Ok(Egress { addr, ca_pem })
}

/// Starts the process-wide egress filter on first use (the first call's rules win) and returns its
/// environment variables for a worker; the CA certificate is written into `dir` so no swarp path is exposed.
/// Errors when the filter is unavailable: callers must not run the worker.
pub fn env(
    rules: &[String],
    vendor: &[String],
    dir: &std::path::Path,
) -> Result<Vec<(String, String)>, String> {
    static EGRESS: OnceLock<Mutex<Option<Egress>>> = OnceLock::new();
    let mut guard = EGRESS
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| "egress lock poisoned".to_string())?;
    if guard.is_none() {
        *guard = Some(start(rules, vendor)?);
    }
    let e = guard.as_ref().expect("started above");
    let ca_copy = dir.join("ca.pem");
    std::fs::write(&ca_copy, &e.ca_pem).map_err(|e| e.to_string())?;
    let url = format!("http://{}", e.addr);
    Ok([
        "HTTPS_PROXY",
        "HTTP_PROXY",
        "ALL_PROXY",
        "https_proxy",
        "http_proxy",
        "all_proxy",
    ]
    .into_iter()
    .map(|k| (k.to_string(), url.clone()))
    .chain([
        ("NO_PROXY".to_string(), String::new()),
        ("no_proxy".to_string(), String::new()),
    ])
    .chain([(
        "SSL_CERT_FILE".to_string(),
        ca_copy.to_string_lossy().into_owned(),
    )])
    .collect())
}

#[derive(Clone)]
struct Filter {
    rules: Arc<HashSet<String>>,
    /// Domains whose hosts are filtered; every other host is tunneled as-is.
    vendor: Arc<HashSet<String>>,
    seen: Arc<Mutex<HashSet<String>>>,
}

/// Appends each distinct denied host/path once (no query, no body) to `<state>/swarp/egress-denied.log`.
fn log_denied(seen: &Mutex<HashSet<String>>, what: &str) {
    if !seen.lock().is_ok_and(|mut s| s.insert(what.to_string())) {
        return;
    }
    use std::io::Write;
    if let Some(dir) = dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .map(|d| d.join("swarp"))
        && std::fs::create_dir_all(&dir).is_ok()
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("egress-denied.log"))
    {
        let _ = writeln!(f, "{} {what}", crate::state::now());
    }
}

impl Filter {
    fn is_vendor(&self, host: &str) -> bool {
        self.vendor.iter().any(|d| {
            host == d
                || host
                    .strip_suffix(d.as_str())
                    .is_some_and(|h| h.ends_with('.'))
        })
    }
}

fn deny() -> Response<Body> {
    Response::builder()
        .status(StatusCode::FORBIDDEN)
        .body(Body::empty())
        .expect("static response")
}

impl HttpHandler for Filter {
    async fn should_intercept_connect(&mut self, _ctx: &HttpContext, req: &Request<Body>) -> bool {
        let host = req.uri().host().unwrap_or_default().to_ascii_lowercase();
        self.is_vendor(&host)
    }

    async fn handle_request(
        &mut self,
        _ctx: &HttpContext,
        req: Request<Body>,
    ) -> RequestOrResponse {
        let host = req
            .uri()
            .host()
            .map(str::to_string)
            .or_else(|| {
                req.headers()
                    .get(header::HOST)
                    .and_then(|h| h.to_str().ok())
                    .map(|h| h.split(':').next().unwrap_or(h).to_string())
            })
            .unwrap_or_default()
            .to_ascii_lowercase();
        if req.method() == Method::CONNECT {
            let prefix = format!("{host}/");
            return if !self.is_vendor(&host) || self.rules.iter().any(|r| r.starts_with(&prefix)) {
                req.into()
            } else {
                log_denied(&self.seen, &format!("CONNECT {host}"));
                deny().into()
            };
        }
        if !self.is_vendor(&host) {
            return req.into();
        }
        if !self.rules.contains(&format!("{host}{}", req.uri().path())) {
            log_denied(&self.seen, &format!("{host}{}", req.uri().path()));
            return deny().into();
        }
        req.into()
    }
}

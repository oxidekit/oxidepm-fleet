use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fleet_store::{private::PrivateDir, Store, StoreError};
use fleet_types::MessageId;
use fleetd::mailbox::thread;
use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::header::{HeaderMap, ALLOW, CONTENT_LENGTH, CONTENT_TYPE, HOST, WWW_AUTHENTICATE};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode, Version};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::{config::validate_address, dashboard, html, keys::Key};

const CSP: &str = "default-src 'none'; style-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'";
const CSS: &str = include_str!("assets/fleet.css");

pub struct Listener {
    socket: TcpListener,
    state: Arc<State>,
}

struct State {
    root: PathBuf,
    address: SocketAddr,
    key: Key,
}

impl Listener {
    pub async fn bind(root: &Path, address: SocketAddr) -> io::Result<Self> {
        validate_address(address)?;
        let socket = TcpListener::bind(address).await?;
        let home = PrivateDir::create(root)?;
        let key = Key::load_or_create(&home)?;
        Ok(Self {
            state: Arc::new(State {
                root: home.path().to_owned(),
                address: socket.local_addr()?,
                key,
            }),
            socket,
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.state.address
    }

    pub async fn serve(self) -> io::Result<()> {
        let slots = Arc::new(Semaphore::new(8));
        loop {
            let slot = slots
                .clone()
                .acquire_owned()
                .await
                .expect("slots stay open");
            let (socket, _) = self.socket.accept().await?;
            let state = self.state.clone();
            tokio::spawn(async move {
                let handler = service_fn(move |request| {
                    let state = state.clone();
                    async move { Ok::<_, Infallible>(state.respond(request).await) }
                });
                let mut http = http1::Builder::new();
                http.keep_alive(false)
                    .timer(TokioTimer::new())
                    .header_read_timeout(Duration::from_secs(5))
                    .max_headers(32)
                    .max_buf_size(16 * 1024);
                let connection = http.serve_connection(TokioIo::new(socket), handler);
                let _ = timeout(Duration::from_secs(15), connection).await;
                drop(slot);
            });
        }
    }
}

impl State {
    async fn respond(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let method = request.method();
        let headers = request.headers();
        let head = *method == Method::HEAD;
        let path = request.uri().path();
        let reply = if !host_ok(headers, self.address.port()) {
            text(StatusCode::FORBIDDEN, "Host forbidden")
        } else if !matches!(*method, Method::GET | Method::HEAD) {
            text(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed")
        } else if !self.key.accepts(headers) {
            text(StatusCode::UNAUTHORIZED, "Fleet web key required")
        } else if request.version() != Version::HTTP_11
            || request.uri().authority().is_some()
            || request.uri().query().is_some()
        {
            text(StatusCode::BAD_REQUEST, "Unsupported request target")
        } else if path == "/assets/fleet.css" {
            Reply::ok("text/css; charset=utf-8", CSS)
        } else if let Some(page) = Page::for_path(path) {
            let root = self.root.clone();
            tokio::task::spawn_blocking(move || page.reply(&root))
                .await
                .ok()
                .flatten()
                .unwrap_or_else(|| text(StatusCode::SERVICE_UNAVAILABLE, "Fleet data unavailable"))
        } else {
            text(StatusCode::NOT_FOUND, "Page not found")
        };
        reply.response(head)
    }
}

fn host_ok(headers: &HeaderMap, port: u16) -> bool {
    let mut hosts = headers.get_all(HOST).iter();
    let Some(host) = hosts.next().and_then(|host| host.to_str().ok()) else {
        return false;
    };
    if hosts.next().is_some() {
        return false;
    }
    let port = port.to_string();
    let name = match host.split_once(':') {
        Some((name, supplied_port)) if supplied_port == port => name,
        None if port == "80" => host,
        _ => return false,
    };
    name == "127.0.0.1" || name.eq_ignore_ascii_case("localhost")
}

enum Page {
    Dashboard { json: bool },
    MorningReport,
    Thread { id: MessageId, json: bool },
}

impl Page {
    fn for_path(path: &str) -> Option<Self> {
        match path {
            "/" => Some(Self::Dashboard { json: false }),
            "/api/dashboard" => Some(Self::Dashboard { json: true }),
            "/morning-report" => Some(Self::MorningReport),
            _ => {
                let (id, json) = path
                    .strip_prefix("/threads/")
                    .map(|id| (id, false))
                    .or_else(|| path.strip_prefix("/api/threads/").map(|id| (id, true)))?;
                Some(Self::Thread {
                    id: id.parse().ok()?,
                    json,
                })
            }
        }
    }

    fn reply(self, root: &Path) -> Option<Reply> {
        match self {
            Self::MorningReport => Some(match dashboard::morning_report(root).ok()? {
                Some(report) => Reply::ok("text/html; charset=utf-8", html::report(&report)),
                None => text(StatusCode::NOT_FOUND, "No recorded morning report"),
            }),
            Self::Dashboard { json } => {
                let data = dashboard::load(root, now()?).ok()?;
                Some(if json {
                    Reply::ok("application/json", serde_json::to_vec(&data).ok()?)
                } else {
                    Reply::ok("text/html; charset=utf-8", html::dashboard(&data))
                })
            }
            Self::Thread { id, json } => {
                let missing = || text(StatusCode::NOT_FOUND, "Thread is unavailable");
                let store = match Store::open_read_only(root) {
                    Ok(store) => store,
                    Err(StoreError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                        return Some(missing())
                    }
                    Err(_) => return None,
                };
                let Some(view) = thread::read(&store, id, now()?).ok()? else {
                    return Some(missing());
                };
                Some(if json {
                    Reply::ok("application/json", serde_json::to_vec(&view).ok()?)
                } else {
                    Reply::ok("text/html; charset=utf-8", html::thread(&view))
                })
            }
        }
    }
}

fn now() -> Option<u64> {
    Some(SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs())
}

struct Reply {
    status: StatusCode,
    media_type: &'static str,
    body: Bytes,
}

fn text(status: StatusCode, body: &'static str) -> Reply {
    Reply {
        status,
        media_type: "text/plain; charset=utf-8",
        body: body.into(),
    }
}

impl Reply {
    fn ok(media_type: &'static str, body: impl Into<Bytes>) -> Self {
        Self {
            status: StatusCode::OK,
            media_type,
            body: body.into(),
        }
    }

    fn response(self, head: bool) -> Response<Full<Bytes>> {
        let mut response = Response::builder()
            .status(self.status)
            .header(CONTENT_TYPE, self.media_type)
            .header(CONTENT_LENGTH, self.body.len())
            .header("content-security-policy", CSP)
            .header("cache-control", "no-store")
            .header("cross-origin-resource-policy", "same-origin")
            .header("referrer-policy", "no-referrer")
            .header("x-content-type-options", "nosniff");
        if self.status == StatusCode::UNAUTHORIZED {
            response =
                response.header(WWW_AUTHENTICATE, "Basic realm=\"Fleet\", charset=\"UTF-8\"");
        }
        if self.status == StatusCode::METHOD_NOT_ALLOWED {
            response = response.header(ALLOW, "GET, HEAD");
        }
        response
            .body(Full::new(if head { Bytes::new() } else { self.body }))
            .expect("valid static response headers")
    }
}

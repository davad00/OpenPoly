//! In-process replacement for the Python server: the `Backend` facade, the
//! local HTTP API (axum) and the TCP socket server for DCC plugins.

pub mod backend;
pub mod error;
pub mod http;
pub mod runtime_file;
pub mod sessions;
pub mod socket;

pub use backend::{AppliedFilters, AssetsRequest, Backend};
pub use error::BackendError;
pub use runtime_file::RuntimeInfo;
pub use sessions::{Sessions, Transport};

use std::net::{SocketAddr, TcpListener};

pub const DEFAULT_SOCKET_PORT: u16 = 13033;
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Ports to bind. `None` uses settings.ini (HTTP) or 13033 (socket); `Some(0)`
/// lets the OS choose and is never written back.
#[derive(Debug, Clone, Copy, Default)]
pub struct ServerConfig {
    pub http_port: Option<u16>,
    pub socket_port: Option<u16>,
}

/// Owns the tokio runtime (2 workers, threads `polydex-net`) running the
/// HTTP and socket servers.
pub struct ServerHandle {
    runtime: Option<tokio::runtime::Runtime>,
    pub http_port: u16,
    pub socket_port: u16,
}

fn bind(port: u16) -> std::io::Result<(TcpListener, bool)> {
    match TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port))) {
        Ok(l) => Ok((l, false)),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && port != 0 => {
            Ok((TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))?, true))
        }
        Err(e) => Err(e),
    }
}

impl ServerHandle {
    pub fn start(backend: Backend, config: ServerConfig) -> std::io::Result<Self> {
        let want_http = config.http_port.unwrap_or_else(|| backend.settings().local_api_port());
        let (http, http_fallback) = bind(want_http)?;
        let (sock, _) = bind(config.socket_port.unwrap_or(DEFAULT_SOCKET_PORT))?;
        http.set_nonblocking(true)?;
        sock.set_nonblocking(true)?;
        let http_port = http.local_addr()?.port();
        let socket_port = sock.local_addr()?.port();
        if http_fallback && config.http_port.is_none() {
            tracing::info!("port {want_http} in use; HTTP API moved to {http_port}");
            backend.settings().set_local_api_port(http_port);
        }
        backend.set_ports(http_port, socket_port);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("polydex-net")
            .enable_all()
            .build()?;
        let app = http::router(backend.clone());
        runtime.spawn(async move {
            match tokio::net::TcpListener::from_std(http) {
                Ok(l) => {
                    if let Err(err) = axum::serve(l, app).await {
                        tracing::error!("HTTP server stopped: {err}");
                    }
                }
                Err(err) => tracing::error!("HTTP listener failed: {err}"),
            }
        });
        socket::spawn(&runtime, backend.clone(), sock);
        if let Err(err) = runtime_file::write(&backend.paths().runtime_json(), &RuntimeInfo { http_port, socket_port, pid: std::process::id() }) {
            tracing::warn!("could not write runtime.json: {err}");
        }
        tracing::info!("HTTP API on 127.0.0.1:{http_port}, socket on 127.0.0.1:{socket_port}");
        Ok(Self { runtime: Some(runtime), http_port, socket_port })
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_background();
        }
    }
}

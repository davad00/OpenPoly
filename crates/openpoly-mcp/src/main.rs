//! `openpoly-mcp`: MCP server. Default transport is stdio (newline-delimited
//! JSON-RPC 2.0); `--http [addr]` serves Streamable HTTP instead (default
//! `127.0.0.1:8765`, endpoint `/mcp`). Reads the OpenPoly library at
//! `OPENPOLY_DATA_DIR` (or the default data dir); `--data-dir <path>`
//! overrides it.
use openpoly_core::AppPaths;
use std::io::{BufRead, Write};
use std::path::PathBuf;

const DEFAULT_HTTP_ADDR: &str = "127.0.0.1:8765";
const USAGE: &str = "openpoly-mcp [--data-dir <dir>] [--http [<host:port>]] [--path </mcp>]
  default: MCP over stdio
  --http   MCP Streamable HTTP on <host:port> (default 127.0.0.1:8765)
  --path   HTTP endpoint path (default /mcp)";

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    let mut paths = AppPaths::from_env();
    let mut http: Option<String> = None;
    let mut path = "/mcp".to_string();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--data-dir" => {
                if let Some(d) = args.next() {
                    paths = AppPaths::with_root(&PathBuf::from(d));
                }
            }
            "--http" => {
                let addr = match args.peek() {
                    Some(n) if !n.starts_with("--") => args.next().unwrap(),
                    _ => DEFAULT_HTTP_ADDR.to_string(),
                };
                http = Some(addr);
            }
            "--path" => {
                if let Some(p) = args.next() {
                    path = p;
                }
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return;
            }
            other => {
                eprintln!("unknown argument: {other}\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    let server = openpoly_mcp::Server::new(paths)
        .with_texture_generator(Box::new(openpoly_mcp::generators::TextureGen::from_env()))
        .with_model_generator(Box::new(openpoly_mcp::generators::ModelGen::from_env()));

    if let Some(addr) = http {
        let listener = match std::net::TcpListener::bind(&addr) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("cannot bind {addr}: {e}");
                std::process::exit(1);
            }
        };
        let local = listener.local_addr().map(|a| a.to_string()).unwrap_or(addr);
        let http = openpoly_mcp::http::HttpServer::new(server, &path);
        // Printed on stderr so scripts (and the tests) can read the bound port.
        eprintln!("openpoly-mcp listening on http://{local}{}", if path.starts_with('/') { path.clone() } else { format!("/{path}") });
        http.serve(listener);
        return;
    }

    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if let Some(resp) = server.handle_line(&line) {
            let _ = writeln!(out, "{resp}");
            let _ = out.flush();
        }
    }
}

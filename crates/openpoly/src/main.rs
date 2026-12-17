//! OpenPoly: GPUI desktop app (Rust rebuild of Polydex).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod asset_card;
mod asset_grid;
mod bridge;
mod command_bar;
mod context_menu;
mod create_model_page;
mod create_texture_page;
mod dcc_popup;
mod details_panel;
mod empty_state;
mod extra_pages;
mod local_page;
mod nav_tree;
mod online_login;
mod online_page;
mod preview_overlay;
mod recent_searches;
mod rename_dialog;
mod search_page;
mod settings_modal;
mod sidebar;
mod single_instance;
mod state;
mod stub_pages;
mod sync_page;
mod team_page;
mod tasks;
mod viewer3d;
mod text_input;
mod theme;
mod toast;
mod topbar;
mod workspace;

use gpui::{App, AppContext, Bounds, prelude::*, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use openpoly_core::AppPaths;
use openpoly_server::{Backend, ServerConfig, ServerHandle};
use std::time::Duration;

pub struct Startup {
    pub backend: Backend,
    pub server: Option<ServerHandle>,
    pub banner: Option<String>,
    pub fallback_icons: workspace::FallbackIcons,
}

fn init_logging(paths: &AppPaths) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    use tracing_subscriber::EnvFilter;
    let _ = std::fs::create_dir_all(&paths.logs);
    let appender = tracing_appender::rolling::daily(&paths.logs, "openpoly.log");
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(writer).with_ansi(false).init();
    Some(guard)
}

fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!("panic: {info}");
        single_instance::message_box("OpenPoly crashed", &format!("{info}\n\nSee the log folder for details."));
        default(info);
    }));
}

fn smoke_exit_after() -> Option<u64> {
    let args: Vec<String> = std::env::args().collect();
    let pos = args.iter().position(|a| a == "--smoke-exit-after")?;
    args.get(pos + 1)?.parse().ok()
}

/// Backend methods refuse the UI thread, so start everything on a worker.
fn start_backend(paths: AppPaths) -> anyhow::Result<Startup> {
    std::thread::Builder::new()
        .name("polydex-startup".into())
        .spawn(move || -> anyhow::Result<Startup> {
            let semantic = std::sync::Arc::new(openpoly_semantic::OnnxSemantic::new(&paths.data));
            let online: std::sync::Arc<dyn openpoly_online::OnlineLibrary> = if std::env::var_os("OPENPOLY_OFFLINE").is_some() {
                std::sync::Arc::new(openpoly_online::NullOnline)
            } else {
                match openpoly_online::PoliigonOnline::new(&paths.data, &paths.cache) {
                    Ok(o) => std::sync::Arc::new(o),
                    Err(err) => {
                        tracing::warn!("online library unavailable: {err}");
                        std::sync::Arc::new(openpoly_online::NullOnline)
                    }
                }
            };
            let backend = Backend::with_services(paths, semantic, online)?;
            let (server, banner) = match ServerHandle::start(backend.clone(), ServerConfig::default()) {
                Ok(s) => (Some(s), None),
                Err(err) => {
                    tracing::error!("could not start the local servers: {err}");
                    (None, Some(format!("The local API and DCC socket could not start: {err}")))
                }
            };
            let fallback_icons = workspace::FallbackIcons::create(&backend.paths().cache.join("fallback"));
            if backend.db_rebuilt() {
                tracing::warn!("library database was corrupt and has been rebuilt");
            }
            Ok(Startup { backend, server, banner, fallback_icons })
        })?
        .join()
        .map_err(|_| anyhow::anyhow!("backend startup panicked"))?
}

fn main() -> anyhow::Result<()> {
    let paths = AppPaths::from_env();
    paths.ensure()?;
    let _log_guard = init_logging(&paths);
    install_panic_hook();

    let _instance = match single_instance::acquire() {
        Some(guard) => guard,
        None => {
            tracing::info!("another instance is running; asking it to focus");
            single_instance::focus_existing(&paths);
            return Ok(());
        }
    };

    let smoke = smoke_exit_after();
    let startup = start_backend(paths)?;
    tracing::info!("OpenPoly {} starting", openpoly_server::VERSION);

    gpui_platform::application().run(move |cx: &mut App| {
        text_input::bind_keys(cx);
        actions::bind_keys(cx);
        let bounds = Bounds::centered(None, size(px(1400.), px(900.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("OpenPoly".into()), ..Default::default() }),
            window_min_size: Some(size(px(900.), px(600.))),
            ..Default::default()
        };
        let mut startup = Some(startup);
        cx.open_window(options, move |window, cx| {
            let s = startup.take().expect("window built once");
            cx.new(|cx| workspace::Workspace::new(s, window, cx))
        })
        .detach_and_log_err(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
        if let Some(secs) = smoke {
            cx.spawn(async move |cx| {
                cx.background_executor().timer(Duration::from_secs(secs)).await;
                tracing::info!("--smoke-exit-after {secs}: quitting");
                // cx.quit() alone does not guarantee the process ends: backend
                // server threads are never joined. Force exit if shutdown stalls.
                std::thread::spawn(|| {
                    std::thread::sleep(Duration::from_secs(3));
                    std::process::exit(0);
                });
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        }
    });
    // Backend threads are not joined; end the process once the UI loop returns.
    std::process::exit(0)
}

//! Event bridge: a std thread subscribes to the backend broadcast bus and
//! forwards events into an `async_channel` the GPUI foreground loop awaits.

use openpoly_core::BackendEvent;
use openpoly_server::Backend;
use tokio::sync::broadcast::error::RecvError;

pub fn start(backend: &Backend) -> async_channel::Receiver<BackendEvent> {
    let (tx, rx) = async_channel::unbounded();
    let mut sub = backend.subscribe();
    std::thread::Builder::new()
        .name("polydex-ui-bridge".into())
        .spawn(move || loop {
            match sub.blocking_recv() {
                Ok(ev) => {
                    if tx.send_blocking(ev).is_err() {
                        break;
                    }
                }
                Err(RecvError::Lagged(n)) => {
                    tracing::debug!("UI bridge lagged by {n} events");
                    // Missed events: ask the UI to reload everything.
                    if tx.send_blocking(BackendEvent::EngineStatusChanged { busy: true }).is_err() {
                        break;
                    }
                }
                Err(RecvError::Closed) => break,
            }
        })
        .expect("spawn UI bridge thread");
    rx
}

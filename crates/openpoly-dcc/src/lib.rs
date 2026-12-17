//! DCC integration (port of `dcc_manager.py` and `dcc_clients/*`): install
//! discovery for Blender, Cinema 4D and 3ds Max, the `dcc_clients.json`
//! record store, plugin package installation and the importer tray.
pub mod blender;
pub mod c4d;
pub mod clients;
pub mod discovery;
pub mod env;
pub mod install;
pub mod max;
pub mod tray;

pub use clients::{DccKind, InstallStore};
pub use discovery::{DccInstall, DccManager, DccStatus, DccVersionStatus};
pub use env::Env;
pub use install::InstallError;
pub use tray::{TRAY_CAP, TrayError};

/// Result of "Send to <DCC>".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    /// `import_asset` went to this many connected sessions.
    Sent(usize),
    /// No plugin is connected; the asset waits in the tray.
    Queued,
}

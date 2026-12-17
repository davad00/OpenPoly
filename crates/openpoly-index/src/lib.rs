//! The library index: SQLite schema and `DatabaseApi`, file classifier,
//! grouper, scanner/indexer thread, watcher and known-library discovery.

pub mod classify;
pub mod db;
pub mod group;
pub mod known_libraries;
pub mod query;
pub mod relation;
pub mod scanner;
pub mod schema;
pub mod volume;
pub mod watcher;

pub use classify::{FileClass, classify, classify_name};
pub use db::{DatabaseApi, IndexError, clean_path};
pub use group::{GroupedAsset, group, promote_previews, provider_for, provider_source};
pub use query::{AssetPage, AssetQuery, SortOption, validate_paging};
pub use relation::{Relation, check_relation, normalize};
pub use scanner::{Callbacks, Indexer, IndexerHandle, Job, ScanStats};
pub use volume::is_slow_volume;
pub use watcher::{Coalescer, Watcher};

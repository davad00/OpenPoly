//! The schema-10100 tables plus our migration 20000.

pub const SCHEMA_VERSION: i64 = 20000;

pub const SCHEMA_10100: &str = r#"
CREATE TABLE IF NOT EXISTS assets (
    id INTEGER PRIMARY KEY,
    name TEXT,
    type INTEGER,
    thumbnail_path TEXT,
    thumbnail_path_override TEXT,
    toplevel_dir_id INTEGER,
    directory_id INTEGER,
    directory_path TEXT,
    sub_assets TEXT,
    data_files TEXT,
    hide_toplevel_auto INTEGER,
    hide_toplevel_user INTEGER,
    provider_source TEXT,
    is_parent INTEGER,
    metadata TEXT,
    needs_link INTEGER DEFAULT 1
);
CREATE TABLE IF NOT EXISTS data_files (
    id INTEGER PRIMARY KEY,
    file_name TEXT,
    toplevel_dir_id INTEGER,
    directory_id INTEGER,
    absolute_directory TEXT,
    sub_file_path TEXT,
    extension INTEGER,
    type INTEGER,
    sub_type INTEGER,
    created_time_in_ms INTEGER,
    last_modified_time_in_ms INTEGER,
    import_group TEXT,
    resolution TEXT,
    has_asset_reference INTEGER,
    byte_size INTEGER
);
CREATE TABLE IF NOT EXISTS directories (
    id INTEGER PRIMARY KEY,
    name TEXT,
    display_name TEXT,
    parent_id INTEGER,
    hierarchy_ids TEXT,
    hierarchy_names TEXT,
    toplevel_dir_id INTEGER,
    toplevel_dir_path TEXT,
    absolute_path TEXT,
    state INTEGER,
    process_start_ms INTEGER,
    process_end_ms INTEGER,
    priority INTEGER
);
CREATE TABLE IF NOT EXISTS events (
    id INTEGER PRIMARY KEY,
    event_name TEXT,
    event_data TEXT,
    meta TEXT
);
CREATE TABLE IF NOT EXISTS asset_relationships (
    id INTEGER PRIMARY KEY,
    source_asset INTEGER,
    reference_assets TEXT,
    relation INTEGER,
    metadata TEXT
);
CREATE TABLE IF NOT EXISTS pending_model_file_references (
    id INTEGER PRIMARY KEY,
    model_asset_id INTEGER,
    kind INTEGER,
    ref_dir TEXT,
    ref_file_name TEXT
);
CREATE TABLE IF NOT EXISTS prior_downloads (
    id INTEGER PRIMARY KEY,
    asset_id TEXT,
    library_id TEXT,
    asset_name TEXT,
    file_options TEXT,
    downloaded_at INTEGER,
    local_path TEXT,
    file_names TEXT,
    download_id TEXT,
    status TEXT
);
CREATE TABLE IF NOT EXISTS schema_migrations (
    id INTEGER PRIMARY KEY,
    version INTEGER,
    path TEXT,
    applied_at INT
);
"#;

pub const MIGRATION_20000: &str = r#"
ALTER TABLE assets ADD COLUMN tray_order INTEGER;
CREATE INDEX IF NOT EXISTS idx_assets_directory_path ON assets(directory_path);
CREATE INDEX IF NOT EXISTS idx_assets_name ON assets(name);
CREATE INDEX IF NOT EXISTS idx_data_files_directory_id ON data_files(directory_id);
"#;

//! How a folder relates to the existing libraries (`get_toplevel_directory_relation`).

use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Relation {
    /// The folder is already a library.
    Exists { toplevel_id: i64 },
    /// Inside a folder OpenPoly writes to.
    Excluded,
    /// Inside an existing library.
    Child { toplevel_id: i64 },
    /// Contains existing libraries.
    Parent { toplevel_ids: Vec<i64>, toplevel_names: Vec<String> },
    New,
}

impl Relation {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Exists { .. } => "exists",
            Self::Excluded => "excluded",
            Self::Child { .. } => "child",
            Self::Parent { .. } => "parent",
            Self::New => "new",
        }
    }
}

/// Canonical (when possible), lower-cased, `\`-separated, no trailing separator.
pub fn normalize(path: &Path) -> String {
    let p = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut s = p.to_string_lossy().replace('/', "\\").to_lowercase();
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s
}

/// Whether normalised `child` equals or lies inside normalised `parent`.
pub fn is_within(child: &str, parent: &str) -> bool {
    child == parent || child.starts_with(&format!("{}\\", parent.trim_end_matches('\\')))
}

/// `toplevels` are (id, display name, path) of the libraries.
pub fn check_relation(candidate: &Path, toplevels: &[(i64, String, String)], excluded: &[&Path]) -> Relation {
    let c = normalize(candidate);
    let tops: Vec<(i64, &str, String)> = toplevels.iter().map(|(id, n, p)| (*id, n.as_str(), normalize(Path::new(p)))).collect();
    if let Some((id, _, _)) = tops.iter().find(|(_, _, p)| *p == c) {
        return Relation::Exists { toplevel_id: *id };
    }
    if excluded.iter().any(|e| is_within(&c, &normalize(e))) {
        return Relation::Excluded;
    }
    if let Some((id, _, _)) = tops.iter().find(|(_, _, p)| is_within(&c, p)) {
        return Relation::Child { toplevel_id: *id };
    }
    let inside: Vec<&(i64, &str, String)> = tops.iter().filter(|(_, _, p)| is_within(p, &c)).collect();
    if !inside.is_empty() {
        return Relation::Parent {
            toplevel_ids: inside.iter().map(|t| t.0).collect(),
            toplevel_names: inside.iter().map(|t| t.1.to_string()).collect(),
        };
    }
    Relation::New
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relations() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for d in ["lib/a/b", "other", "data/cache", "big/x", "big/y"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let lib = root.join("lib").display().to_string();
        let x = root.join("big").join("x").display().to_string();
        let y = root.join("big").join("y").display().to_string();
        let tops = vec![(1, "lib".to_string(), lib.clone()), (2, "x".into(), x), (3, "y".into(), y)];
        let data = root.join("data");
        let ex = [data.as_path()];
        assert_eq!(check_relation(Path::new(&lib.to_uppercase()), &tops, &ex), Relation::Exists { toplevel_id: 1 });
        assert_eq!(check_relation(&root.join("lib").join("a").join("b"), &tops, &ex), Relation::Child { toplevel_id: 1 });
        assert_eq!(check_relation(&root.join("data").join("cache"), &tops, &ex), Relation::Excluded);
        assert_eq!(
            check_relation(&root.join("big"), &tops, &ex),
            Relation::Parent { toplevel_ids: vec![2, 3], toplevel_names: vec!["x".into(), "y".into()] }
        );
        assert_eq!(check_relation(&root.join("other"), &tops, &ex), Relation::New);
        // "lib2" is a sibling, not a child of "lib".
        assert!(!is_within("c:\\lib2", "c:\\lib"));
        assert!(is_within(&normalize(&root.join("lib").join("a")), &normalize(&root.join("lib"))));
    }
}

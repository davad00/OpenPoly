//! Name search tiers, fusion (port of `ranking.py`), search history and the
//! semantic-search hook.

pub mod fusion;
pub mod history;
pub mod name;
pub mod semantic;

pub use fusion::{Candidate, CandidateId, FusionParams, Source, fuse};
pub use history::{SearchEntry, SearchHistory};
pub use name::{NameHit, NameIndex, SharedNameIndex};
pub use semantic::{NullSemantic, decode_image_arg, SemanticError, SemanticProvider, SemanticStatus};

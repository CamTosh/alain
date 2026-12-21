pub mod dependencies;
pub mod detail;
pub mod hash;
pub mod impact;
pub mod matcher;
pub mod model;
pub mod pipeline;
pub mod schema;

pub use detail::{attach_hunks, paginate, HunkSource};
pub use matcher::{diff_symbols, diff_units, MatchContext};
pub use model::{
    Container, ContainerKind, ContainerOrigin, FileUnit, Language, ParseQuality, Symbol,
    SymbolKind, SymbolMetadata, Token,
};
pub use pipeline::{build_response, line_stats, InputTimings};
pub use schema::{
    Change, ChangeType, ContainerChange, Coverage, DiffRequest, DiffResponse, EffectiveMode,
    FileChange, FileChangeType, Options, RequestSource, SkipReason, SkippedFile, Stats,
};

//! lumeo-core: the shared low-level layer under lumeo-xlsx, lumeo-docx and lumeo-pptx.
//!
//! - [`package`]: safe intake with [`limits::Limits`], part access, byte-preserving
//!   deterministic serialization.
//! - [`rels`] / [`content_types`]: the part graph.
//! - [`save`]: atomic saves that refuse to overwrite changed or Office-locked files.
//! - [`receipt`] / [`refusal`]: one change-report and one error format for agents.
//! - [`agent`]: the `FormatEngine` contract and `Session` (plan/commit/undo/verify/save).
//! - [`program`]: the command name every printed command line uses.

#![allow(deprecated)] // quick-xml unescape_value; revisit when pinning quick-xml

pub mod agent;
pub mod content_types;
pub mod limits;
pub mod package;
pub mod program;
pub mod receipt;
pub mod refusal;
pub mod rels;
pub mod save;
pub mod xml;
pub mod xmltree;

pub use agent::{Check, CheckStatus, FormatEngine, Session, VerifyReport};
pub use limits::Limits;
pub use package::{Fingerprint, Package};
pub use program::{program, PROGRAM};
pub use receipt::{Cause, ItemChange, PartChange, PartChangeKind, Receipt};
pub use refusal::{FixOption, Refusal, RefusalKind, Result};

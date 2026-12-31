//! The programs of `docs/tutorial/README.md` are the binaries in `steps/`.
//! This library holds what the tutorial shows failing to compile.
//!
//! Step 16: a required field cannot be left out through `Default`.
//!
//! ```compile_fail,E0277
//! use tutorial::team::v1::{Team, TeamSpec};
//!
//!     let forgotten = Team { spec: TeamSpec { members: Some(2), ..Default::default() }, ..Default::default() };
//! ```
//!
//! nor through a builder:
//!
//! ```compile_fail,E0277
//! use tutorial::team::v1::TeamSpec;
//!
//!     let spec = TeamSpec::builder().members(2).build();
//! ```
//!
//! and cannot be set twice:
//!
//! ```compile_fail,E0277
//! use tutorial::team::v1::{TeamSpec, TeamSpecColor};
//!
//!     let spec = TeamSpec::builder().color(TeamSpecColor::Blue).color(TeamSpecColor::Red).build();
//! ```

#[rustfmt::skip]
#[path = "../steps/team.rs"]
pub mod team;

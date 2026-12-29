//! Collectors: each turns the walk's events into one kind of fact (see [`crate::walk`]).

pub mod blocking;
pub mod callsites;
pub mod clocks;
pub mod error_text;
pub mod instances;
pub mod items;
pub mod json;
pub mod offload;
pub mod panics;
pub mod refs;
pub mod sections;
pub mod swallowed;
pub mod wrappers;

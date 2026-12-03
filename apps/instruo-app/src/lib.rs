//! The editor's portable logic. The GUI holds no edit logic of its own: every
//! change goes through [`doc::Doc`].

pub mod doc;
pub mod recent;
pub mod selftest;

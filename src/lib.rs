#![forbid(unsafe_code)]
//! herdr <-> Matrix: a chat attached to one agent at a time; agents that
//! need the owner while away post in it too.

pub mod app;
pub mod bot;
pub mod chats;
pub mod commands;
pub mod error;
pub mod files;
pub mod gate;
pub mod helper;
pub mod herdr;
pub mod inbox;
pub mod json;
pub mod kind;
pub mod matrix;
pub mod media;
pub mod process;
pub mod render;
pub mod seen;
pub mod state;
#[cfg(test)]
mod testutil;
pub mod voice;
pub mod wake;
pub mod worker;

pub use error::{Error, Result};

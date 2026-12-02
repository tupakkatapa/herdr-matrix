//! The bot against herdr and a homeserver in memory, scenario by scenario.

mod calls;
mod chat;
mod choices;
mod confined;
mod contacts;
mod fakes;
mod features;
mod files;
mod gaps;
mod kinds;
mod limits;
mod local;
mod reactions;
mod restarts;
#[path = "../../src/testutil.rs"]
mod testutil;
mod threads;
mod voice;

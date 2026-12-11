//! The bot against herdr and a homeserver in memory, scenario by scenario.

mod backfill;
mod calls;
mod chat;
mod choices;
mod confined;
mod fakes;
mod features;
mod files;
mod gaps;
mod hooks;
mod kinds;
mod limits;
mod local;
mod own_chats;
mod polls;
mod reactions;
mod restarts;
mod seen;
mod status;
mod syncs;
#[path = "../../src/testutil.rs"]
mod testutil;
mod threads;
mod typing;
mod voice;
mod wakes;

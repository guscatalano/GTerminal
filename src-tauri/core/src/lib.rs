//! What GTerminal's window clients share: the session daemon (`mux`) - its
//! protocol, its client, the state directory and config - none of which
//! depends on a window toolkit.

pub mod agent;
pub mod git;
pub mod claude_plugin;
pub mod hermes_plugin;
pub mod hooks;
pub mod mux;

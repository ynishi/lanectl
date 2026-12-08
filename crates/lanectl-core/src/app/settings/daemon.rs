//! The settings of how the daemon is reached: the address its local server
//! listens on.
//!
//! ```text
//!   [daemon]
//!   listen = "127.0.0.1:0"    127.0.0.1:PORT or [::1]:PORT; port 0 lets the system choose a free one
//!
//!   file / env ──ListenAddr::parse──> PartialDaemon { listen } ──merge_daemon──> DaemonSettings { listen }
//!                                                                     └──> the entry `daemon.listen` of `config show`
//! ```
//!
//! # Invariants
//!
//! - `daemon.listen` is [`DEFAULT_LISTEN`] (`127.0.0.1:0`) unless a layer
//!   writes it, and is listed by `config show` whether or not a layer did.
//! - Its host is a loopback host of this machine; the rule is the domain's
//!   ([`ListenAddr`]), and a layer cannot hold anything else, because the
//!   readers of the file and the environment refuse it naming the key.
//!
//! # Errors
//!
//! None of its own: what a layer cannot write is refused when the layer is
//! read.

use super::key::DaemonKey;
use super::layered::{Stack, add};
use super::{ConfigValue, SettingEntry};
use crate::domain::listen::ListenAddr;

/// The address the daemon's server listens on, when no layer says.
pub const DEFAULT_LISTEN: ListenAddr = ListenAddr::DEFAULT;

/// How the daemon is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaemonSettings {
    listen: ListenAddr,
}

impl DaemonSettings {
    /// The address the daemon's local server listens on. Its port is 0 when
    /// the system is to choose one.
    pub const fn listen(&self) -> ListenAddr {
        self.listen
    }
}

/// What one layer wrote about the daemon.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialDaemon {
    /// The address the daemon's server listens on.
    pub listen: Option<ListenAddr>,
}

/// Puts the `daemon` keys of the layers together.
pub(super) fn merge_daemon(stack: &Stack<'_>, entries: &mut Vec<SettingEntry>) -> DaemonSettings {
    let listen = stack.pick(DEFAULT_LISTEN, |p| p.daemon.listen);
    add(
        entries,
        DaemonKey::Listen.key().into(),
        ConfigValue::Text(listen.value.to_string()),
        listen.layer,
    );
    DaemonSettings {
        listen: listen.value,
    }
}

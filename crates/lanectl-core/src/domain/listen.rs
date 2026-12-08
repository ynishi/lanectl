//! The address the daemon's local server listens on: a loopback host and a
//! port.
//!
//! ```text
//!   "127.0.0.1:<port>" ──ListenAddr::parse──> ListenAddr { V4, port }   ──Display──> "127.0.0.1:<port>"
//!   "[::1]:<port>"     ──ListenAddr::parse──> ListenAddr { V6, port }   ──Display──> "[::1]:<port>"
//!   anything else      ──ListenAddr::parse──> ListenAddrError
//! ```
//!
//! # Invariants
//!
//! - The host is 127.0.0.1 or ::1 and nothing else. The server has no access
//!   control of its own, so it must be reachable from this machine only; a host
//!   name (`localhost`), a wildcard (`0.0.0.0`, `::`) and any other address are
//!   refused, not resolved.
//! - The port is a whole number from 0 to 65535 written in decimal. Port 0
//!   lets the operating system choose a free port when the server binds.
//! - [`ListenAddr::parse`] accepts exactly the text [`Display`](core::fmt::Display)
//!   writes, so a value read back from what was written is the same value.
//!
//! # Errors
//!
//! - [`ListenAddrError::NotLoopback`]: the host is not 127.0.0.1 or ::1. Write
//!   one of the two.
//! - [`ListenAddrError::NotHostPort`]: the text is not a host and a port apart
//!   by `:` (no port, or an IPv6 host without brackets). Write
//!   `127.0.0.1:PORT` or `[::1]:PORT`.
//! - [`ListenAddrError::BadPort`]: the port is not a whole number from 0 to
//!   65535. Write one; 0 lets the system choose.

use core::fmt;

use thiserror::Error;

/// The loopback host the server listens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopbackHost {
    /// 127.0.0.1.
    V4,
    /// ::1, written `[::1]` before a port.
    V6,
}

/// The text of the IPv4 loopback host.
const V4_TEXT: &str = "127.0.0.1";

/// The text of the IPv6 loopback host, without its brackets.
const V6_TEXT: &str = "::1";

/// A loopback host and a port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListenAddr {
    host: LoopbackHost,
    port: u16,
}

/// Why a text is not a [`ListenAddr`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ListenAddrError {
    /// The host is not a loopback address of this machine.
    #[error(
        "{host:?} is not accepted as the host; only 127.0.0.1 and [::1] are, because the \
         daemon's server has no access control and must be reachable from this machine only"
    )]
    NotLoopback {
        /// The host as written.
        host: String,
    },
    /// The text is not a host and a port.
    #[error("{text:?} is not host:port; write 127.0.0.1:PORT or [::1]:PORT")]
    NotHostPort {
        /// The text as written.
        text: String,
    },
    /// The port is not a whole number from 0 to 65535.
    #[error(
        "{port:?} is not a port; write a whole number from 0 to 65535 (0 lets the system \
         choose a free one)"
    )]
    BadPort {
        /// The port as written.
        port: String,
    },
}

impl ListenAddr {
    /// 127.0.0.1, port 0: the system chooses a free port.
    pub const DEFAULT: Self = Self {
        host: LoopbackHost::V4,
        port: 0,
    };

    /// The address of `host` and `port`.
    pub const fn new(host: LoopbackHost, port: u16) -> Self {
        Self { host, port }
    }

    /// The host.
    pub const fn host(&self) -> LoopbackHost {
        self.host
    }

    /// The port; 0 lets the system choose.
    pub const fn port(&self) -> u16 {
        self.port
    }

    /// Reads `127.0.0.1:<port>` or `[::1]:<port>`, and nothing else.
    ///
    /// # Errors
    ///
    /// [`ListenAddrError::NotHostPort`] for a text that is not a host and a
    /// port, [`ListenAddrError::NotLoopback`] for a host that is not 127.0.0.1
    /// or ::1, and [`ListenAddrError::BadPort`] for a port that is not a whole
    /// number from 0 to 65535.
    pub fn parse(text: &str) -> Result<Self, ListenAddrError> {
        let not_host_port = || ListenAddrError::NotHostPort {
            text: text.to_owned(),
        };
        let (host, port) = match text.strip_prefix('[') {
            Some(rest) => {
                let (inside, after) = rest.split_once(']').ok_or_else(not_host_port)?;
                let port = after.strip_prefix(':').ok_or_else(not_host_port)?;
                let host = match inside {
                    V6_TEXT => LoopbackHost::V6,
                    _ => {
                        return Err(ListenAddrError::NotLoopback {
                            host: inside.to_owned(),
                        });
                    }
                };
                (host, port)
            }
            None => {
                let (written, port) = text.rsplit_once(':').ok_or_else(not_host_port)?;
                // An IPv6 host is written in brackets, so that its own `:`
                // cannot be read as the one before the port.
                if written.contains(':') {
                    return Err(not_host_port());
                }
                let host = match written {
                    V4_TEXT => LoopbackHost::V4,
                    _ => {
                        return Err(ListenAddrError::NotLoopback {
                            host: written.to_owned(),
                        });
                    }
                };
                (host, port)
            }
        };
        Ok(Self::new(host, port_of(port)?))
    }
}

/// A port written in decimal digits, from 0 to 65535.
fn port_of(text: &str) -> Result<u16, ListenAddrError> {
    let bad = || ListenAddrError::BadPort {
        port: text.to_owned(),
    };
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(bad());
    }
    text.parse::<u16>().map_err(|_| bad())
}

impl fmt::Display for ListenAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.host {
            LoopbackHost::V4 => write!(f, "{V4_TEXT}:{}", self.port),
            LoopbackHost::V6 => write!(f, "[{V6_TEXT}]:{}", self.port),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_forms_parse_and_print_back() {
        let v4 = ListenAddr::parse("127.0.0.1:0").unwrap();
        assert_eq!(v4, ListenAddr::new(LoopbackHost::V4, 0));
        assert_eq!(v4, ListenAddr::DEFAULT);
        assert_eq!(v4.to_string(), "127.0.0.1:0");
        let v6 = ListenAddr::parse("[::1]:8080").unwrap();
        assert_eq!(v6.host(), LoopbackHost::V6);
        assert_eq!(v6.port(), 8080);
        assert_eq!(v6.to_string(), "[::1]:8080");
        let top = ListenAddr::parse("127.0.0.1:65535").unwrap();
        assert_eq!(top.port(), 65535);
        assert_eq!(ListenAddr::parse(&top.to_string()), Ok(top));
    }

    #[test]
    fn a_host_that_is_not_loopback_is_refused_naming_it() {
        for (text, host) in [
            ("0.0.0.0:80", "0.0.0.0"),
            ("192.168.1.2:80", "192.168.1.2"),
            ("localhost:80", "localhost"),
            ("[::]:80", "::"),
        ] {
            assert_eq!(
                ListenAddr::parse(text),
                Err(ListenAddrError::NotLoopback {
                    host: host.to_owned()
                }),
                "{text}"
            );
        }
    }

    #[test]
    fn a_text_without_a_port_or_brackets_is_not_host_and_port() {
        for text in ["127.0.0.1", "[::1]", "[::1", "::1:80", ""] {
            assert!(
                matches!(
                    ListenAddr::parse(text),
                    Err(ListenAddrError::NotHostPort { .. })
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn a_port_out_of_range_or_not_decimal_is_refused() {
        for text in [
            "127.0.0.1:70000",
            "127.0.0.1:-1",
            "127.0.0.1:",
            "127.0.0.1:+80",
            "[::1]:x",
        ] {
            assert!(
                matches!(
                    ListenAddr::parse(text),
                    Err(ListenAddrError::BadPort { .. })
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn the_message_of_a_refused_host_says_why_only_loopback_is_accepted() {
        let message = ListenAddr::parse("0.0.0.0:80").unwrap_err().to_string();
        assert!(message.contains("127.0.0.1"), "{message}");
        assert!(message.contains("[::1]"), "{message}");
        assert!(message.contains("this machine only"), "{message}");
    }
}

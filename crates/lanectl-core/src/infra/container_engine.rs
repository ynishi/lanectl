//! The container engine port on this machine: the engine's own command line,
//! asked which of the volumes a container store names a container uses.
//!
//! ```text
//!   volumes_in_use(engine, volumes)
//!       for each volume:  <engine> ps --filter volume=<volume> --format {{.ID}}
//!                            stdout: one container id for each line ──> any non-blank line: in use
//!       none in use ──> Busy::Idle        some ──> Busy::InUse(those, in the order named)
//!       any of them failed ──> Read::Failed
//! ```
//!
//! # Invariants
//!
//! - The engine is started as a program with its arguments as separate words,
//!   never through a shell, with no input, and with the environment of lanectl.
//!   The name of a volume is a [`ContainerVolume`], which cannot be read as an
//!   option.
//! - The words of the engine's answer are read here and nowhere else: the use
//!   case is given a [`Busy`].
//! - An answer is all or nothing. An engine that cannot be started, does not
//!   answer within [`ENGINE_TIMEOUT`] (and is killed), ends with a status other
//!   than 0, or prints what is not text is [`Read::Failed`] for the whole of
//!   the volumes, never "idle": not knowing is not a volume that is free to
//!   remove.
//! - Only running containers are asked (`ps` without `-a`). A stopped container
//!   that holds a volume is the engine's to refuse when the volume is removed.

use core::time::Duration;
use std::process::Stdio;

use tokio::process::Command;

use crate::app::ports::ContainerEngine;
use crate::domain::cleanup::ToolProgram;
use crate::domain::holding::{Busy, ContainerVolume, Volumes};
use crate::domain::worktree::Read;

/// How long the engine has to answer for one volume before it is killed. An
/// engine that does not answer is a daemon that is not there or is stuck, which
/// a few seconds do not tell from one that is slow, and a use case that waits
/// holds the clean of every other holding.
pub const ENGINE_TIMEOUT: Duration = Duration::from_secs(20);

/// Asks a container engine (`docker` or one that answers alike) which volumes
/// are in use.
#[derive(Debug, Clone, Copy)]
pub struct ContainerEngineCli {
    limit: Duration,
}

impl Default for ContainerEngineCli {
    fn default() -> Self {
        Self::new(ENGINE_TIMEOUT)
    }
}

impl ContainerEngineCli {
    /// An adapter that gives the engine `limit` to answer for each volume.
    pub const fn new(limit: Duration) -> Self {
        Self { limit }
    }

    /// Whether a container uses `volume`; `None` when that could not be told.
    async fn in_use(&self, engine: &ToolProgram, volume: &ContainerVolume) -> Option<bool> {
        let mut command = Command::new(engine.as_str());
        command
            .arg("ps")
            .arg("--filter")
            .arg(format!("volume={volume}"))
            .arg("--format")
            .arg("{{.ID}}")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let output = match tokio::time::timeout(self.limit, command.output()).await {
            Ok(Ok(output)) => output,
            Ok(Err(error)) => {
                tracing::warn!(engine = %engine, %error, "the container engine could not be started");
                return None;
            }
            Err(_) => {
                tracing::warn!(engine = %engine, "the container engine did not answer in time");
                return None;
            }
        };
        if !output.status.success() {
            tracing::warn!(engine = %engine, status = %output.status, "the container engine ended with a failure");
            return None;
        }
        let Ok(text) = String::from_utf8(output.stdout) else {
            tracing::warn!(engine = %engine, "the container engine printed what is not text");
            return None;
        };
        Some(text.lines().any(|line| !line.trim().is_empty()))
    }
}

impl ContainerEngine for ContainerEngineCli {
    async fn volumes_in_use(&self, engine: &ToolProgram, volumes: &Volumes) -> Read<Busy> {
        let mut used = Vec::new();
        for volume in volumes.iter() {
            match self.in_use(engine, volume).await {
                Some(true) => used.push(volume.clone()),
                Some(false) => {}
                None => return Read::Failed,
            }
        }
        if used.is_empty() {
            Read::Got(Busy::Idle)
        } else {
            Read::Got(Busy::InUse(used))
        }
    }
}

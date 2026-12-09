//! No store: the store port of a command that is a client of the daemon.
//!
//! `run` and `acquire` ask the daemon for everything the store held for them,
//! so they open no store. Their `App` still has a store port; this adapter
//! answers it, and every call fails with [`StoreError::Closed`].
//!
//! # Invariants
//!
//! - Nothing is opened, created or read: a command that is a client of the
//!   daemon leaves the state directory alone.

use std::future::Future;

use crate::app::ports::{Store, StoreError, StoreTx};

/// A store that is not there.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoStore;

impl Store for NoStore {
    fn read<F, R>(&self, _f: F) -> impl Future<Output = Result<R, StoreError>> + Send
    where
        F: FnOnce(&dyn StoreTx) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static,
    {
        std::future::ready(Err(StoreError::Closed))
    }

    fn write<F, R>(&self, _f: F) -> impl Future<Output = Result<R, StoreError>> + Send
    where
        F: FnOnce(&mut dyn StoreTx) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static,
    {
        std::future::ready(Err(StoreError::Closed))
    }
}

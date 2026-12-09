//! The errors of the ports in JSON: their message, as the text shows it.

use serde::{Serialize, Serializer};

use crate::app::ports::{IdentifyError, LanesError, RunnerError, StoreError};

macro_rules! as_message {
    ($($error:ty),+) => {$(
        impl Serialize for $error {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }
    )+};
}

as_message!(IdentifyError, LanesError, RunnerError, StoreError);

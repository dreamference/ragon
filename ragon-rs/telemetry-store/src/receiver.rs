//! The endpoints: one for each component, for this account only. A frame is four bytes of length and one
//! OTLP JSON message, together at most [`ragon_log::telemetry::RECORD_MAX_BYTES`].

use crate::Config;

pub(crate) fn serve(_config: Config) -> i32 {
    todo!("the receiver")
}

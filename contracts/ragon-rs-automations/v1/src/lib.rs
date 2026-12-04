#[cfg(agreed_interface_real)]
include!(concat!(env!("OUT_DIR"), "/real_lib.rs"));

#[cfg(not(agreed_interface_real))]
mod definition;
#[cfg(not(agreed_interface_real))]
mod standin;

#[cfg(not(agreed_interface_real))]
pub use definition::*;

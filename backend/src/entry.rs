mod config;
pub mod imports;
mod protocol;
mod rule_data;
pub use config::{Profile, Snapshot};

fn profile_revision(text: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

#[cfg(not(windows))]
include!("lib.rs");
#[cfg(windows)]
include!("windows_backend.rs");

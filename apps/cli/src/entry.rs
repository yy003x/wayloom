mod desktop;
#[cfg(not(windows))]
include!("main.rs");
#[cfg(windows)]
include!("windows.rs");

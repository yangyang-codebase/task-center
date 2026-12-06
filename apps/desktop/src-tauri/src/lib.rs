pub mod backup;
pub mod codex;
pub mod codex_transport;
pub mod local_time;
#[cfg(any(feature = "desktop", test))]
mod review;
pub mod storage;
#[cfg(any(feature = "desktop", test))]
mod study_timer;
pub mod tasks;

#[cfg(feature = "desktop")]
mod desktop;

#[cfg(feature = "desktop")]
pub use desktop::{builder, uninstall_cleanup_exit_code};

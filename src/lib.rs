//! PartSlide moves free space between partitions of one GPT disk.
//!
//! The core (`layout`, `plan`, `gpt`, `ntfs`, `journal`, `mover`) is portable, has no `unsafe`,
//! and is tested with simulated crashes. Everything that talks to Windows lives in `win`.

pub mod gpt;
pub mod journal;
pub mod layout;
pub mod mover;
pub mod ntfs;
pub mod plan;
#[cfg(windows)]
pub mod win;

//! Everything that talks to Windows. `sys` holds the only `unsafe` code of the project.

mod disk;
pub mod folder;
mod inventory;
mod job;
mod sys;
mod tools;

pub use disk::{Access, RawDisk};
pub use inventory::list_disks;
pub use job::{Event, Job, Runner, state_dir};
pub use sys::{fonts_dir, is_elevated, on_battery, relaunch_as_admin};
pub use tools::{Health, check_volume, health, min_size, move_page_file, page_files};

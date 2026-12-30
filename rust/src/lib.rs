//! KingBox engine. Android platform calls live behind the host interface.
#![deny(unsafe_op_in_unsafe_fn)]

pub mod bili;
pub mod catalog;
pub mod deeplink;
mod disk;
pub mod douyin;
pub mod download;
mod downloads;
pub mod engine;
pub mod history;
pub mod media;
pub mod music;
pub mod net;
pub mod platform;
pub mod settings;
pub mod tasks;
pub mod transfer;
pub mod ui;

#[cfg(target_os = "android")]
mod android;

mod storage;

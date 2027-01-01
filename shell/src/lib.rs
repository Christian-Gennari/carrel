//! Carrel shell library.
//!
//! `store` is pure Rust and has no GTK dependency; everything else is the
//! GTK4 interface. The crash-writer test helper uses the store through this
//! library crate.

pub mod app;
pub mod backlight;
pub mod battery;
pub mod daemon;
pub mod editor;
pub mod export;
pub mod files;
pub mod files_conflict;
pub mod first_run;
pub mod first_run_defaults;
pub mod focus;
pub mod fonts;
pub mod goal;
#[cfg(test)]
mod gtk_tests;
pub mod handoff;
pub mod history;
pub mod i18n;
pub mod icons;
pub mod idle;
pub mod keys;
pub mod locale;
pub mod markdown;
pub mod nav;
pub mod palette;
pub mod paper;
pub mod quote_trigger;
pub mod quotes;
pub mod settings;
pub mod settings_page;
pub mod setup;
pub mod smart_quotes;
pub mod spell;
pub mod speller;
pub mod stall;
pub mod storage;
pub mod store;
pub mod sync;
pub mod theme;
pub mod time;
pub mod trash;
pub mod ui;
pub mod wifi;

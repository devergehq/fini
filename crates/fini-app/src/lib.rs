//! Fini's GPUI application (14 "Crate layout": the only crate that
//! depends on gpui). See README.md for the module layout and who owns what.

// Shell (build-app-shell).
pub mod app;
pub mod icons;
pub mod design_capture;
pub mod launch;
pub mod areas;
pub mod commands;
pub mod keymap;
pub mod menus;
pub mod palette;
pub mod platform;
pub mod spec;
pub mod state;
pub mod theme;
pub mod timefmt;
pub mod views;

// Feature areas: one module each, registered in `areas::all`.
pub mod accounts;
pub mod storage;
pub mod attachments;
pub mod calendar;
pub mod compose;
pub mod help;
pub mod inbox;
pub mod integration;
pub mod reader;
pub mod search;
pub mod settings;
pub mod update;

//! # DDF - Enhanced Docker Compose tools
//!
//! Library behind the `ddf` command line tool.
//!
//! | Layer | Modules |
//! |---|---|
//! | Entry | [`app`] (wiring), [`options`] (flags → action plan), [`commands`] (implementations) |
//! | Domain | [`compose`], [`ports`], [`dockerfile`], [`matcher`], [`select`] |
//! | Safety | [`backup`], [`cache`], [`editor`] |
//! | Infrastructure | [`config`], [`server`], [`notify`], [`clipboard`], [`logging`], [`util`], [`yaml`] |
//! | Presentation | [`ui`] (markup renderer, syntax highlighter, prompts) |

pub mod app;
pub mod backup;
pub mod cache;
pub mod clipboard;
pub mod commands;
pub mod compose;
pub mod confcmd;
pub mod config;
pub mod dockerfile;
pub mod dockerx;
pub mod editor;
pub mod eol;
pub mod error;
pub mod logging;
pub mod logs;
pub mod matcher;
pub mod notify;
pub mod options;
pub mod pathx;
pub mod ports;
pub mod project;
pub mod search;
pub mod searchcmd;
pub mod select;
pub mod server;
pub mod ui;
pub mod util;
pub mod yaml;
pub mod yamltext;

#[doc(hidden)]
pub mod testutil;

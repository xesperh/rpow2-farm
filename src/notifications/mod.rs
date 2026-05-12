//! Notification backends \u2014 forward farm events to external channels.
//!
//! Currently supports Telegram. Add more backends (Discord/Slack/email)
//! by implementing similar `run_*_notifier` functions in submodules and
//! wiring them up in `main.rs`.

pub mod telegram;

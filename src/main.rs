//! twitch dlp ui: download Twitch VODs and clips without a terminal.
//!
//! The window only chooses the external `twitch-dlp` executable and prepares
//! work; the engine itself is never replaced, installed or upgraded here.

mod app;

use app::settings::{ENGINE_ARG, ENGINE_ENV, engine_settings_from};

fn main() -> eframe::Result {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments
        .iter()
        .any(|argument| matches!(argument.as_str(), "--help" | "-h"))
    {
        println!("{}", usage());
        return Ok(());
    }
    app::view::run(engine_settings_from(
        arguments,
        std::env::var(ENGINE_ENV).ok(),
    ))
}

fn usage() -> String {
    format!(
        "TDLP — download Twitch VODs and clips\n\n\
         Usage: tdlp [{ENGINE_ARG} PATH]\n\n\
         {ENGINE_ARG} PATH      path to the twitch-dlp executable\n\
         {ENGINE_ENV}       default engine path when {ENGINE_ARG} is not set\n\n\
         TDLP verifies the engine and its dependencies; it never installs anything."
    )
}

//! twitch dlp ui: download Twitch VODs and clips without a terminal.
//!
//! The window only chooses the external `twitch-dlp` executable and prepares
//! work; the engine itself is never replaced, installed or upgraded here.

mod app;

use app::settings::{ENGINE_ARG, ENGINE_ENV, EngineSettings, engine_path_from};

fn main() -> eframe::Result {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments
        .iter()
        .any(|argument| matches!(argument.as_str(), "--help" | "-h"))
    {
        println!("{}", usage());
        return Ok(());
    }
    let executable = engine_path_from(arguments, std::env::var(ENGINE_ENV).ok());
    app::view::run(EngineSettings::new(executable))
}

fn usage() -> String {
    format!(
        "twitch dlp ui — descarga VODs y clips de Twitch\n\n\
         Uso: twitch-dlp-ui [{ENGINE_ARG} RUTA]\n\n\
         {ENGINE_ARG} RUTA      ruta del ejecutable de twitch-dlp\n\
         {ENGINE_ENV}       ruta por defecto si no se pasa {ENGINE_ARG}\n\n\
         La app comprueba el motor y sus dependencias; no instala nada.\n\
         La documentación de instalación está en README.md."
    )
}

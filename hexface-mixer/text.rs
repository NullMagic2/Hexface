//! Module: hexface.mixer.text
//! Purpose: Hold the words of the sound mixer in the languages of the session.
//! Created: 2026-12-22
//! Architecture: One table for each language, chosen once by the shared language preferences.
use hexface_core::utils::locale::Languages;
use std::sync::LazyLock;

pub struct Text {
    pub title: &'static str,
    pub device: &'static str,
    pub choose: &'static str,
    pub applications: &'static str,
    pub output: &'static str,
    pub system: &'static str,
    pub playing: &'static str,
    pub idle: &'static str,
    pub muted: &'static str,
    pub mute: &'static str,
    pub unmute: &'static str,
    pub volume: &'static str,
    pub unavailable: &'static str,
    pub close: &'static str,
}

static ENGLISH: Text = Text {
    title: "Sound mixer",
    device: "Device",
    choose: "Choose the sound device",
    applications: "Applications",
    output: "Output",
    system: "System sounds",
    playing: "Playing",
    idle: "Idle",
    muted: "Muted",
    mute: "Mute",
    unmute: "Unmute",
    volume: "Volume",
    unavailable: "No sound output is available",
    close: "Close",
};

static PORTUGUESE: Text = Text {
    title: "Mixer de som",
    device: "Dispositivo",
    choose: "Escolher o dispositivo de som",
    applications: "Aplicativos",
    output: "Saída",
    system: "Sons do sistema",
    playing: "Tocando",
    idle: "Inativo",
    muted: "Mudo",
    mute: "Silenciar",
    unmute: "Ativar o som",
    volume: "Volume",
    unavailable: "Nenhuma saída de som disponível",
    close: "Fechar",
};

pub fn text() -> &'static Text {
    static CHOSEN: LazyLock<&Text> = LazyLock::new(|| {
        let known = [("en", &ENGLISH), ("pt", &PORTUGUESE)];
        let languages = Languages::from_environment();
        languages.select(known.into_iter()).unwrap_or(&ENGLISH)
    });
    &CHOSEN
}

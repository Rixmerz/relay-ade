//! System symbol fonts as last-resort fallbacks, so terminal UIs (`❯`, `⎿`,
//! arrows, geometric shapes) render instead of empty boxes. Uses fontconfig
//! when present; without it the bundled fonts still work.

use eframe::egui::{FontData, FontDefinitions, FontFamily};
use std::process::Command;
use std::sync::Arc;

/// Color emoji fonts are skipped: egui cannot draw them.
const FALLBACKS: [&str; 3] = ["Noto Sans Symbols 2", "Noto Sans Symbols", "Noto Sans Math"];

fn fc_match(family: &str) -> Option<String> {
    let out = Command::new("fc-match")
        .args(["--format=%{file}", family])
        .output()
        .ok()?;
    let path = String::from_utf8(out.stdout).ok()?;
    (out.status.success() && !path.is_empty() && !path.contains("Color")).then_some(path)
}

/// macOS has no fontconfig; its symbol fonts sit at fixed paths.
const MAC_FALLBACKS: [&str; 2] = [
    "/System/Library/Fonts/Apple Symbols.ttf",
    "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
];

pub fn add_system_fallbacks(defs: &mut FontDefinitions) {
    let mut seen = Vec::new();
    let found = FALLBACKS.iter().filter_map(|f| fc_match(f)).chain(
        MAC_FALLBACKS
            .iter()
            .map(|p| p.to_string())
            .filter(|p| cfg!(target_os = "macos") && std::path::Path::new(p).exists()),
    );
    for path in found {
        if seen.contains(&path) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        defs.font_data
            .insert(path.clone(), Arc::new(FontData::from_owned(bytes)));
        let names: Vec<FontFamily> = defs.families.keys().cloned().collect();
        for fam in names {
            defs.families.entry(fam).or_default().push(path.clone());
        }
        seen.push(path);
    }
}

/// Nerd Fonts tried in order for the terminal; their icons draw prompt themes
/// such as Oh My Posh. Without one the bundled mono font is used.
const NERD_FONTS: [&str; 4] = [
    "JetBrainsMono Nerd Font Mono",
    "FiraCode Nerd Font Mono",
    "CaskaydiaCove Nerd Font Mono",
    "Symbols Nerd Font Mono",
];

/// Terminal font styles: the egui family names `term::font` looks up.
pub const TERM_STYLES: [(&str, &str); 4] = [
    ("term", "Regular"),
    ("term-bold", "Bold"),
    ("term-italic", "Italic"),
    ("term-bold-italic", "Bold Italic"),
];

/// The first installed Nerd Font in `style`, if fontconfig finds one. fc-match
/// always answers with something, so the file name must say it is a Nerd Font.
fn nerd_font(style: &str) -> Option<String> {
    NERD_FONTS
        .iter()
        .find_map(|f| fc_match(&format!("{f}:style={style}")).filter(|p| p.contains("NerdFont")))
}

/// Adds the four terminal families: a Nerd Font face first when installed,
/// then the whole monospace stack as fallback.
pub fn add_terminal_fonts(defs: &mut FontDefinitions) {
    let mono = defs
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();
    for (name, style) in TERM_STYLES {
        let mut stack = Vec::new();
        if let Some(path) = nerd_font(style)
            && let Ok(bytes) = std::fs::read(&path)
        {
            defs.font_data
                .insert(path.clone(), Arc::new(FontData::from_owned(bytes)));
            stack.push(path);
        }
        stack.extend(mono.iter().cloned());
        defs.families.insert(FontFamily::Name(name.into()), stack);
    }
}

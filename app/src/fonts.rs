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

/// `fc_match` for every pattern at once: each run is a process of its own, and
/// one after another they held the first frame back.
fn fc_match_all(patterns: &[String]) -> Vec<Option<String>> {
    std::thread::scope(|s| {
        let runs: Vec<_> = patterns
            .iter()
            .map(|p| s.spawn(move || fc_match(p)))
            .collect();
        runs.into_iter().map(|r| r.join().ok().flatten()).collect()
    })
}

/// macOS has no fontconfig; its symbol fonts sit at fixed paths.
const MAC_FALLBACKS: [&str; 2] = [
    "/System/Library/Fonts/Apple Symbols.ttf",
    "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
];

pub fn add_system_fallbacks(defs: &mut FontDefinitions) {
    let mut seen = Vec::new();
    let found = fc_match_all(&FALLBACKS.map(String::from))
        .into_iter()
        .flatten()
        .chain(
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

/// The first installed Nerd Font of each style, in the order of
/// `TERM_STYLES`. fc-match always answers with something, so the file name
/// must say it is a Nerd Font.
fn nerd_fonts() -> Vec<Option<String>> {
    let patterns: Vec<String> = TERM_STYLES
        .iter()
        .flat_map(|(_, style)| NERD_FONTS.map(|f| format!("{f}:style={style}")))
        .collect();
    fc_match_all(&patterns)
        .chunks(NERD_FONTS.len())
        .map(|found| {
            let nerd = found.iter().flatten().find(|p| p.contains("NerdFont"));
            nerd.cloned()
        })
        .collect()
}

/// Adds the four terminal families: a Nerd Font face first when installed,
/// then the whole monospace stack as fallback.
pub fn add_terminal_fonts(defs: &mut FontDefinitions) {
    let mono = defs
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();
    for ((name, _), nerd) in TERM_STYLES.iter().zip(nerd_fonts()) {
        let mut stack = Vec::new();
        if let Some(path) = nerd
            && let Ok(bytes) = std::fs::read(&path)
        {
            defs.font_data
                .insert(path.clone(), Arc::new(FontData::from_owned(bytes)));
            stack.push(path);
        }
        stack.extend(mono.iter().cloned());
        defs.families
            .insert(FontFamily::Name((*name).into()), stack);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fonts_found_at_once_are_the_ones_found_one_by_one() {
        let one_by_one: Vec<Option<String>> = TERM_STYLES
            .iter()
            .map(|(_, style)| {
                NERD_FONTS.iter().find_map(|f| {
                    fc_match(&format!("{f}:style={style}")).filter(|p| p.contains("NerdFont"))
                })
            })
            .collect();
        assert_eq!(nerd_fonts(), one_by_one);
    }

    /// Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "prints a timing"]
    fn measure_the_font_lookup() {
        let start = std::time::Instant::now();
        let mut defs = FontDefinitions::default();
        add_system_fallbacks(&mut defs);
        add_terminal_fonts(&mut defs);
        println!("{:?}", start.elapsed());
    }
}

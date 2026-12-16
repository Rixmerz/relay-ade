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

pub fn add_system_fallbacks(defs: &mut FontDefinitions) {
    let mut seen = Vec::new();
    for family in FALLBACKS {
        let Some(path) = fc_match(family) else {
            continue;
        };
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

//! The themes to choose from: those of EDS, the design system Relay shares with
//! other products, Relay's own two, the ones it ships and the ones the user
//! imports. The last two kinds come from a base16 scheme, sixteen colors with
//! fixed roles, and are tuned here until every text can be read.

use crate::eds;
use crate::theme::{DARK, LIGHT, Palette};
use eframe::egui::Color32;

/// The theme until the user picks one.
pub const DEFAULT: &str = "eds-original-dark";
/// Setting with the imported schemes, as a JSON list.
const IMPORTED: &str = "imported_themes";
/// A scheme is under 1 KB; a file far over that is something else.
const MAX_FILE: u64 = 64 * 1024;
/// The least contrast of text, and of an edge, against what is behind it.
const TEXT_MIN: f32 = 4.5;
const EDGE_MIN: f32 = 3.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Scheme {
    pub name: String,
    pub colors: [u32; 16],
}

/// One entry of the theme list. `key` is what the settings keep.
pub struct Entry {
    pub key: String,
    pub name: String,
    pub imported: bool,
}

const SHIPPED: [(&str, &str, [u32; 16]); 5] = [
    (
        "catppuccin-latte",
        "Catppuccin Latte",
        [
            0xeff1f5, 0xe6e9ef, 0xccd0da, 0xbcc0cc, 0xacb0be, 0x4c4f69, 0xdc8a78, 0x7287fd,
            0xd20f39, 0xfe640b, 0xdf8e1d, 0x40a02b, 0x179299, 0x1e66f5, 0x8839ef, 0xdd7878,
        ],
    ),
    (
        "catppuccin-frappe",
        "Catppuccin Frappé",
        [
            0x303446, 0x292c3c, 0x414559, 0x51576d, 0x626880, 0xc6d0f5, 0xf2d5cf, 0xbabbf1,
            0xe78284, 0xef9f76, 0xe5c890, 0xa6d189, 0x81c8be, 0x8caaee, 0xca9ee6, 0xeebebe,
        ],
    ),
    (
        "catppuccin-macchiato",
        "Catppuccin Macchiato",
        [
            0x24273a, 0x1e2030, 0x363a4f, 0x494d64, 0x5b6078, 0xcad3f5, 0xf4dbd6, 0xb7bdf8,
            0xed8796, 0xf5a97f, 0xeed49f, 0xa6da95, 0x8bd5ca, 0x8aadf4, 0xc6a0f6, 0xf0c6c6,
        ],
    ),
    (
        "catppuccin-mocha",
        "Catppuccin Mocha",
        [
            0x1e1e2e, 0x181825, 0x313244, 0x45475a, 0x585b70, 0xcdd6f4, 0xf5e0dc, 0xb4befe,
            0xf38ba8, 0xfab387, 0xf9e2af, 0xa6e3a1, 0x94e2d5, 0x89b4fa, 0xcba6f7, 0xf2cdcd,
        ],
    ),
    (
        "monokai",
        "Monokai",
        [
            0x272822, 0x383830, 0x49483e, 0x75715e, 0xa59f85, 0xf8f8f2, 0xf5f4f1, 0xf9f8f5,
            0xf92672, 0xfd971f, 0xf4bf75, 0xa6e22e, 0xa1efe4, 0x66d9ef, 0xae81ff, 0xcc6633,
        ],
    ),
];

/// Every theme on offer, the shared ones first and the imported ones last.
pub fn list(store: &relay_store::Store) -> Vec<Entry> {
    let entry = |key: &str, name: &str| Entry {
        key: key.into(),
        name: name.into(),
        imported: false,
    };
    let shared = eds::THEMES.iter().map(|t| entry(&eds_key(t), t.name));
    let mut out: Vec<_> = shared.collect();
    out.extend([entry("dark", "Relay dark"), entry("light", "Relay light")]);
    out.extend(SHIPPED.iter().map(|(key, name, _)| entry(key, name)));
    out.extend(imported(store).into_iter().map(|s| Entry {
        key: imported_key(&s.name),
        name: s.name,
        imported: true,
    }));
    out
}

fn eds_key(theme: &eds::Theme) -> String {
    format!("eds-{}", theme.id)
}

fn rgb(v: u32) -> Color32 {
    let [_, r, g, b] = v.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

/// Relay's roles from the shared tokens.
fn shared(t: &eds::Theme) -> Palette {
    Palette {
        sunken: rgb(t.terminal_background),
        canvas: rgb(t.surface_canvas),
        surface: rgb(t.surface_base),
        raised: rgb(t.surface_panel),
        selected: rgb(t.surface_selected),
        line: rgb(t.border_subtle),
        line_field: rgb(t.border_default),
        text: rgb(t.text_primary),
        text_2: rgb(t.text_secondary),
        muted: rgb(t.text_muted),
        baton: rgb(t.agent_state_running),
        baton_text: rgb(t.agent_state_running),
        waiting: rgb(t.agent_state_waiting),
        done: rgb(t.agent_state_completed),
        brick: rgb(t.agent_state_failed),
        selection: rgb(t.selection_background),
        found: rgb(t.selection_match),
        ansi: t.ansi.map(rgb),
    }
}

fn imported_key(name: &str) -> String {
    format!("imported:{name}")
}

/// The key of the theme in use.
pub fn current(store: &relay_store::Store) -> String {
    let key = store.setting(crate::THEME).ok().flatten();
    let key = key.unwrap_or_else(|| DEFAULT.into());
    if find(store, &key).is_some() {
        key
    } else {
        DEFAULT.into()
    }
}

/// The palette of theme `key`, and whether it is a light one.
pub fn find(store: &relay_store::Store, key: &str) -> Option<(Palette, bool)> {
    match key {
        "dark" => return Some((DARK, false)),
        "light" => return Some((LIGHT, true)),
        _ => {}
    }
    if let Some(t) = eds::THEMES.iter().find(|t| eds_key(t) == key) {
        return Some((shared(t), t.light));
    }
    if let Some((.., colors)) = SHIPPED.iter().find(|(k, ..)| *k == key) {
        return Some(derive(colors));
    }
    let all = imported(store);
    let scheme = all.iter().find(|s| imported_key(&s.name) == key)?;
    Some(derive(&scheme.colors))
}

fn imported(store: &relay_store::Store) -> Vec<Scheme> {
    let text = store.setting(IMPORTED).ok().flatten().unwrap_or_default();
    let list: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap_or_default();
    let scheme = |v: &serde_json::Value| {
        let colors: Vec<u32> = v["colors"]
            .as_array()?
            .iter()
            .filter_map(|c| hex(c.as_str()?))
            .collect();
        Some(Scheme {
            name: v["name"].as_str()?.to_string(),
            colors: colors.try_into().ok()?,
        })
    };
    list.iter().filter_map(scheme).collect()
}

fn save(store: &relay_store::Store, all: &[Scheme]) -> Result<(), String> {
    let list: Vec<_> = all
        .iter()
        .map(|s| {
            let colors = s.colors.map(|c| format!("{c:06x}"));
            serde_json::json!({"name": s.name, "colors": colors})
        })
        .collect();
    let text = serde_json::Value::from(list).to_string();
    store
        .set_setting(IMPORTED, &text)
        .map_err(|e| e.to_string())
}

/// Reads a base16 file and keeps its scheme, over one of the same name.
/// Returns its key.
pub fn import(store: &relay_store::Store, file: &std::path::Path) -> Result<String, String> {
    let fail = |e: std::io::Error| format!("The theme could not be read: {e}");
    if std::fs::metadata(file).map_err(fail)?.len() > MAX_FILE {
        return Err("This is not a base16 theme: the file is too large".into());
    }
    let text = String::from_utf8_lossy(&std::fs::read(file).map_err(fail)?).into_owned();
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let scheme = parse(&text, &stem)?;
    let key = imported_key(&scheme.name);
    let mut all = imported(store);
    all.retain(|s| s.name != scheme.name);
    all.push(scheme);
    save(store, &all)?;
    Ok(key)
}

/// Forgets imported theme `key`.
pub fn remove(store: &relay_store::Store, key: &str) -> Result<(), String> {
    let mut all = imported(store);
    all.retain(|s| imported_key(&s.name) != key);
    save(store, &all)
}

/// A base16 scheme: `base00` to `base0F`, one per line, in the old flat layout
/// or under `palette:`. `fallback` names one that does not say its name.
pub fn parse(text: &str, fallback: &str) -> Result<Scheme, String> {
    let mut colors = [None; 16];
    let mut name = None;
    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let value = scalar(rest);
        let key = key.trim().trim_matches(['"', '\'']).to_ascii_lowercase();
        if let Some(n) = key.strip_prefix("base").filter(|n| n.len() == 2) {
            let slot = usize::from_str_radix(n, 16).ok();
            if let Some(slot) = slot.and_then(|n| colors.get_mut(n)) {
                let color = hex(value).ok_or_else(|| {
                    format!("This is not a base16 theme: {key} is not a color like #1e1e2e")
                })?;
                *slot = Some(color);
            }
        } else if (key == "name" || key == "scheme") && !value.is_empty() {
            name.get_or_insert_with(|| value.chars().take(40).collect::<String>());
        }
    }
    if let Some(n) = colors.iter().position(Option::is_none) {
        return Err(format!(
            "This is not a base16 theme: base{n:02X} is missing"
        ));
    }
    Ok(Scheme {
        name: name.unwrap_or_else(|| fallback.to_string()),
        colors: colors.map(Option::unwrap_or_default),
    })
}

/// A YAML value on one line, without its quotes or the comment after it.
fn scalar(rest: &str) -> &str {
    let rest = rest.trim();
    for quote in ['"', '\''] {
        if let Some(inner) = rest.strip_prefix(quote) {
            return inner.split(quote).next().unwrap_or_default().trim();
        }
    }
    rest.split(" #").next().unwrap_or_default().trim()
}

fn hex(text: &str) -> Option<u32> {
    let digits = text.strip_prefix('#').unwrap_or(text);
    let good = digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit());
    good.then(|| u32::from_str_radix(digits, 16).ok()).flatten()
}

/// Relay's roles from a base16 scheme. The terminal keeps the scheme's own
/// background; the panels step away from it.
fn derive(c: &[u32; 16]) -> (Palette, bool) {
    let c = c.map(rgb);
    let (bg, fg) = (c[0], c[5]);
    // Above this, black reads better than white on the background.
    let light = luminance(bg) > 0.18;
    let step = |t| mix(bg, fg, t);
    let raised = if light {
        mix(bg, Color32::WHITE, 0.6)
    } else {
        step(0.09)
    };
    let (canvas, surface) = (step(0.03), step(0.05));
    let selected = step(if light { 0.1 } else { 0.15 });
    let all = [bg, canvas, surface, raised, selected];
    let text = readable(fg, &all, TEXT_MIN + 1.0, light);
    let read = |color| readable(color, &all, TEXT_MIN, light);
    let on_terminal = |color| readable(color, &[bg], TEXT_MIN, light);
    let text_2 = read(mix(fg, bg, 0.12));
    // A tint behind text gives way until the text reads on it.
    let behind = |tint: Color32, most: f32| {
        let steps = (0..=20u8).rev().map(|n| f32::from(n) / 20.0 * most);
        let mut tints = steps.map(|t| mix(bg, tint, t));
        tints
            .find(|b| [text, text_2].iter().all(|t| contrast(*t, *b) >= TEXT_MIN))
            .unwrap_or(bg)
    };
    let muted = read(mix(fg, bg, 0.35));
    let mut ansi = [
        c[0], c[8], c[11], c[10], c[13], c[14], c[12], c[5], c[3], c[8], c[11], c[10], c[13],
        c[14], c[12], c[7],
    ]
    .map(on_terminal);
    ansi[0] = if light { text } else { step(0.2) };
    ansi[7] = if light { muted } else { text_2 };
    ansi[15] = text;
    let palette = Palette {
        canvas,
        surface,
        raised,
        selected,
        sunken: bg,
        line: step(0.2),
        line_field: readable(step(0.45), &all, EDGE_MIN, light),
        text,
        text_2,
        muted,
        baton: readable(c[9], &[bg, canvas, surface, raised], TEXT_MIN, light),
        baton_text: read(c[9]),
        waiting: read(c[10]),
        done: read(c[11]),
        brick: read(c[8]),
        selection: behind(c[13], 0.4),
        found: behind(c[9], 0.5),
        ansi,
    };
    (palette, light)
}

/// `color`, taken towards black or white until it reads on every `behind`.
fn readable(color: Color32, behind: &[Color32], least: f32, light: bool) -> Color32 {
    let end = if light {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    let mut steps = (0..=40u8).map(|n| mix(color, end, f32::from(n) / 40.0));
    steps
        .find(|c| behind.iter().all(|b| contrast(*c, *b) >= least))
        .unwrap_or(end)
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t)
}

/// WCAG 2 relative luminance.
fn luminance(c: Color32) -> f32 {
    let part = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * part(c.r()) + 0.7152 * part(c.g()) + 0.0722 * part(c.b())
}

/// WCAG 2 contrast ratio, 1 to 21.
fn contrast(a: Color32, b: Color32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "system: \"base16\"\nname: \"Night Shop\" # a comment\npalette:\n";

    fn file(colors: &[u32; 16]) -> String {
        let lines = colors.iter().enumerate();
        let lines = lines.map(|(n, c)| format!("  base{n:02X}: \"#{c:06x}\" # role\n"));
        FILE.to_string() + &lines.collect::<String>()
    }

    /// Every text role on every background it can sit on.
    fn assert_readable(name: &str, p: &Palette) {
        let panels = [p.sunken, p.canvas, p.surface, p.raised, p.selected];
        for back in panels {
            for (role, c) in [
                ("text", p.text),
                ("text_2", p.text_2),
                ("muted", p.muted),
                ("baton_text", p.baton_text),
                ("waiting", p.waiting),
                ("done", p.done),
                ("brick", p.brick),
            ] {
                let r = contrast(c, back);
                assert!(r >= TEXT_MIN, "{name}: {role} has {r:.2}:1");
            }
            assert!(contrast(p.line_field, back) >= EDGE_MIN, "{name}: edge");
        }
        for (role, back) in [("selection", p.selection), ("found", p.found)] {
            for text in [p.text, p.text_2] {
                assert!(contrast(text, back) >= TEXT_MIN, "{name}: {role}");
            }
        }
        // The primary and the delete button write in the canvas color.
        for fill in [p.baton, p.brick] {
            assert!(contrast(p.canvas, fill) >= TEXT_MIN, "{name}: button");
        }
        for (n, c) in p.ansi.iter().enumerate().skip(1) {
            assert!(contrast(*c, p.sunken) >= TEXT_MIN, "{name}: ansi {n}");
        }
    }

    #[test]
    fn every_theme_can_be_read() {
        for t in eds::THEMES {
            assert_readable(t.name, &shared(t));
        }
        assert_readable("Relay dark", &DARK);
        assert_readable("Relay light", &LIGHT);
        for (key, name, colors) in &SHIPPED {
            let (p, light) = derive(colors);
            assert_readable(name, &p);
            assert_eq!(light, *key == "catppuccin-latte", "{name}");
        }
    }

    #[test]
    fn a_scheme_without_contrast_can_still_be_read() {
        assert_readable("grey", &derive(&[0x808080; 16]).0);
        assert_readable("dim", &derive(&[0x202020; 16]).0);
        assert_readable("pale", &derive(&[0xe0e0e0; 16]).0);
    }

    #[test]
    fn a_base16_file_is_read_in_both_layouts() {
        let colors = SHIPPED[3].2;
        let s = parse(&file(&colors), "x").unwrap();
        assert_eq!((s.name.as_str(), s.colors), ("Night Shop", colors));
        let flat = file(&colors)
            .replace("name:", "scheme:")
            .replace("  base", "base")
            .replace("\"#", "\"");
        assert_eq!(parse(&flat, "x").unwrap(), s);
        let unnamed = file(&colors).replace("name:", "author:");
        assert_eq!(parse(&unnamed, "night").unwrap().name, "night");
    }

    #[test]
    fn a_file_that_is_no_scheme_says_what_is_wrong() {
        let good = file(&SHIPPED[0].2);
        let short = good.replace("base0A", "other");
        assert!(
            parse(&short, "x")
                .unwrap_err()
                .contains("base0A is missing")
        );
        let bad = good.replace("#eff1f5", "#zzz");
        assert!(
            parse(&bad, "x")
                .unwrap_err()
                .contains("base00 is not a color")
        );
        assert!(parse("", "x").is_err());
    }

    #[test]
    fn an_imported_theme_stays_until_it_is_removed() {
        let store = relay_store::Store::in_memory().unwrap();
        let dir = std::env::temp_dir().join(format!("relay-theme-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("night.yaml");
        std::fs::write(&path, file(&SHIPPED[4].2)).unwrap();
        let key = import(&store, &path).unwrap();
        assert_eq!(import(&store, &path).unwrap(), key, "the same one, once");
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(list(&store).iter().filter(|e| e.imported).count(), 1);
        store.set_setting(crate::THEME, &key).unwrap();
        assert_eq!(current(&store), key);
        remove(&store, &key).unwrap();
        assert_eq!(current(&store), DEFAULT, "a theme that is gone");
    }
}

//! Colours and fonts.

use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Stroke, epaint::text::VariationCoords};
use std::sync::Arc;

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}
pub const DEEP: Color32 = hex(0x0f1c22);
pub const BASE: Color32 = hex(0x15262e);
pub const PANEL: Color32 = hex(0x1b3039);
pub const RAISED: Color32 = hex(0x264250);
pub const LINE: Color32 = hex(0x2d4a57);
pub const TEXT: Color32 = hex(0xe0eae8);
pub const MUTED: Color32 = hex(0x93abaf);
pub const LAMP: Color32 = hex(0xf2c14e);
pub const CORAL: Color32 = hex(0xee7f68);
pub const SKY: Color32 = hex(0x74bdf0);
pub const MOSS: Color32 = hex(0x93c988);
pub const LILAC: Color32 = hex(0xc0a6f2);
/// Text on the accent, on a server's colour, and on coral.
pub const ON_LAMP: Color32 = hex(0x2a2005);
pub const ON_COLOR: Color32 = hex(0x10201f);
pub const ON_CORAL: Color32 = hex(0x2b0f08);

/// Colours a host can have. Saved by position, so only add to the end.
pub const HOST: [Color32; 6] = [CORAL, SKY, MOSS, LILAC, LAMP, hex(0x6fd3c7)];
pub fn host(i: usize) -> Color32 {
    HOST[i % HOST.len()]
}

const ANSI: [u32; 16] = [
    0x22383f, 0xee7f68, 0x93c988, 0xf2c14e, 0x74bdf0, 0xc0a6f2, 0x6fd3c7, 0xc9d6d4, //
    0x5c7780, 0xff9d88, 0xafe0a5, 0xffd878, 0x9ad2fb, 0xd6c3fb, 0x95ebe0, 0xf4faf9,
];

/// The colour for a terminal palette position: 0-15, the 256-colour cube, then special ones.
pub fn terminal_rgb(i: usize) -> (u8, u8, u8) {
    let c = match i {
        0..=15 => hex(ANSI[i]),
        16..=231 => {
            let (i, step) = (i - 16, |v: usize| if v == 0 { 0 } else { 55 + 40 * v as u8 });
            Color32::from_rgb(step(i / 36), step(i / 6 % 6), step(i % 6))
        }
        232..=255 => Color32::from_gray(8 + 10 * (i - 232) as u8),
        257 => DEEP,
        259..=266 => hex(ANSI[i - 259]).gamma_multiply(0.7),
        _ => TEXT,
    };
    (c.r(), c.g(), c.b())
}

pub fn ui(size: f32) -> FontId {
    FontId::proportional(size)
}
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("ui-bold".into()))
}
pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}
pub fn bold_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("mono-bold".into()))
}

/// Opens a font without reading it into memory: some hold every Chinese character and are
/// 20 MB, and only the few parts in use are ever looked at.
fn map(path: &std::path::Path) -> Option<&'static [u8]> {
    let file = std::fs::File::open(path).ok()?;
    // SAFETY: Windows keeps an open file with a mapping from being changed or cut short.
    let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
    Some(Box::leak(Box::new(map)))
}

/// Uses fonts already in Windows, so the app carries none of its own.
pub fn fonts() -> FontDefinitions {
    let dir = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("Fonts");
    let mut f = FontDefinitions::default();
    let mut have = vec![];
    // Bahnschrift is one file with every weight in it.
    for (name, files, weight) in [
        ("ui", &["bahnschrift.ttf", "segoeui.ttf"][..], Some(450.0)),
        ("ui-bold", &["bahnschrift.ttf", "segoeuib.ttf"], Some(600.0)),
        ("mono", &["consola.ttf"], None),
        ("bold", &["consolab.ttf"], None),
        ("segoe", &["segoeui.ttf"], None),
        ("symbols", &["seguisym.ttf"], None),
        ("east", &["msyh.ttc", "msgothic.ttc", "YuGothM.ttc"], None),
        ("korean", &["malgun.ttf"], None),
    ] {
        let Some(bytes) = files.iter().find_map(|x| map(&dir.join(x))) else { continue };
        let mut data = FontData::from_static(bytes);
        if let Some(w) = weight {
            // Bahnschrift sits high in its line; this puts it in the middle of buttons and rows.
            data = data.tweak(FontTweak { coords: VariationCoords::new([(b"wght", w)]), y_offset_factor: 0.17, ..Default::default() });
        }
        f.font_data.insert(name.to_owned(), Arc::new(data));
        have.push(name);
    }
    let rest = f.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    let mut family = |fam: FontFamily, first: &[&str]| {
        let list = first.iter().filter(|n| have.contains(n)).map(|s| s.to_string()).chain(rest.clone()).collect();
        f.families.insert(fam, list);
    };
    family(FontFamily::Name("ui-bold".into()), &["ui-bold", "segoe", "symbols", "east", "korean"]);
    family(FontFamily::Name("mono-bold".into()), &["bold", "mono", "segoe", "symbols", "east", "korean"]);
    family(FontFamily::Proportional, &["ui", "segoe", "symbols", "east", "korean"]);
    family(FontFamily::Monospace, &["mono", "segoe", "symbols", "east", "korean"]);
    f
}

/// Colours for the few widgets egui draws itself: text fields and tooltips.
pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.options_mut(|o| {
        o.theme_preference = egui::ThemePreference::Dark;
        o.zoom_with_keyboard = false; // Ctrl and plus changes the terminal's text size instead.
    });
    ctx.all_styles_mut(|s| {
        let v = &mut s.visuals;
        v.override_text_color = Some(TEXT);
        v.panel_fill = PANEL;
        v.window_fill = RAISED;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.menu_corner_radius = 7.into();
        v.extreme_bg_color = DEEP;
        v.selection.bg_fill = LAMP.gamma_multiply(0.35);
        v.selection.stroke = Stroke::new(1.0, LAMP);
        v.text_cursor.stroke = Stroke::new(2.0, LAMP);
        s.interaction.tooltip_delay = 0.45;
        for f in s.text_styles.values_mut() {
            *f = ui(14.0);
        }
    });
}

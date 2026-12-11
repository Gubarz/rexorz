use super::{Theme, all, appearance::Interface, parse_color};
use anyhow::{Context, Result, ensure};
use ghostty_vt::style::{Palette, RgbColor};
use std::{
    collections::BTreeMap,
    fs,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, RwLock},
};

const MAX_THEME_BYTES: u64 = 2 * 1024 * 1024;

pub(crate) fn picker_options() -> gpui::PathPromptOptions {
    gpui::PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Import Theme File".into()),
    }
}

pub(crate) fn export_ghostty(path: &Path, theme: &Theme) -> Result<()> {
    let destination = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(destination)?;
    for (name, value) in [
        ("background", &theme.background),
        ("foreground", &theme.foreground),
        ("cursor-color", &theme.cursor),
        ("cursor-text", &theme.cursor_text),
        ("selection-background", &theme.selection_background),
        ("selection-foreground", &theme.selection_foreground),
    ] {
        writeln!(file, "{name} = #{value:06x}")?;
    }
    for (index, entry) in theme.palette.iter().enumerate() {
        writeln!(file, "palette = {index}=#{entry:06x}")?;
    }
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

fn directory() -> Result<PathBuf> {
    Ok(crate::config::preferences::config_path()?.with_file_name("themes"))
}
fn read_file(path: &Path) -> Result<Vec<u8>> {
    let f = fs::File::open(path)?;
    ensure!(f.metadata()?.is_file(), "select a regular theme file");
    let mut data = Vec::new();
    f.take(MAX_THEME_BYTES + 1).read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 <= MAX_THEME_BYTES,
        "theme file exceeds 2 MiB"
    );
    Ok(data)
}
fn catalog() -> &'static RwLock<Vec<Arc<Theme>>> {
    static CATALOG: OnceLock<RwLock<Vec<Arc<Theme>>>> = OnceLock::new();
    CATALOG.get_or_init(Default::default)
}

pub(crate) fn load_in_background(cx: &mut gpui::App) {
    use gpui::BorrowAppContext;
    cx.spawn(async |cx| {
        let imported = cx
            .background_executor()
            .spawn(async {
                let Ok(entries) = directory().and_then(|path| Ok(fs::read_dir(path)?)) else {
                    return Vec::new();
                };
                let mut paths: Vec<_> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|v| v == "json"))
                    .collect();
                paths.sort();
                paths
                    .into_iter()
                    .filter_map(|path| {
                        let theme = read_file(&path)
                            .and_then(|data| Ok(serde_json::from_slice::<Theme>(&data)?))
                            .ok()?;
                        theme.id.starts_with("imported-").then_some(Arc::new(theme))
                    })
                    .collect()
            })
            .await;
        if !imported.is_empty() {
            let _ = cx.update(|cx| {
                {
                    let mut catalog = catalog().write().unwrap_or_else(|e| e.into_inner());
                    for theme in imported {
                        if !catalog.iter().any(|item| item.id == theme.id) {
                            catalog.push(theme);
                        }
                    }
                }
                cx.update_global::<crate::Preferences, _>(|_, _| ());
            });
        }
    })
    .detach();
}

pub(in crate::config::theme) fn available() -> Vec<Arc<Theme>> {
    let imported = catalog().read().unwrap_or_else(|e| e.into_inner());
    all().iter().chain(imported.iter()).cloned().collect()
}
pub(crate) fn selected(id: Option<&str>, dark: bool) -> Arc<Theme> {
    static BUNDLED: OnceLock<std::collections::HashMap<&'static str, &'static Arc<Theme>>> =
        OnceLock::new();
    let bundled = BUNDLED.get_or_init(|| {
        all()
            .iter()
            .map(|theme| (theme.id.as_str(), theme))
            .collect()
    });
    if let Some(id) = id {
        if let Some(theme) = bundled.get(id).filter(|theme| theme.dark == dark) {
            return Arc::clone(theme);
        }
        if id.starts_with("imported-")
            && let Some(theme) = catalog()
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|theme| theme.id == id && theme.dark == dark)
        {
            return theme.clone();
        }
    }
    let fallback = if dark { "merino-dark" } else { "merino-light" };
    bundled.get(fallback).map_or_else(
        || Arc::new(Theme::fallback(dark)),
        |theme| Arc::clone(theme),
    )
}
fn hex(value: &str) -> Result<String> {
    let rgb =
        RgbColor::parse(value.trim()).with_context(|| format!("invalid RGB color {value}"))?;
    Ok(format!("{:02x}{:02x}{:02x}", rgb.r, rgb.g, rgb.b))
}
fn ghostty(data: &[u8]) -> Result<BTreeMap<String, String>> {
    let mut fields = BTreeMap::new();
    for line in std::str::from_utf8(data)?
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim().trim_matches('"');
        if key == "palette" {
            let (i, rgb) = Palette::parse_palette_entry(value)?;
            fields.insert(
                format!("palette-{}", i.0),
                format!("{:02x}{:02x}{:02x}", rgb.r, rgb.g, rgb.b),
            );
        } else if matches!(
            key,
            "background"
                | "foreground"
                | "cursor-color"
                | "cursor-text"
                | "selection-background"
                | "selection-foreground"
        ) {
            fields.insert(key.to_owned(), hex(value)?);
        }
    }
    ensure!(!fields.is_empty(), "file contains no Ghostty theme colors");
    Ok(fields)
}
fn iterm(data: &[u8]) -> Result<BTreeMap<String, String>> {
    let root = plist::Value::from_reader(Cursor::new(data))?;
    let dict = root
        .as_dictionary()
        .context("expected iTerm color dictionary")?;
    let mut fields = BTreeMap::new();
    for (key, val) in dict {
        let field = match key.as_str() {
            "Background Color" => "background".to_owned(),
            "Foreground Color" => "foreground".into(),
            "Cursor Color" => "cursor-color".into(),
            "Cursor Text Color" => "cursor-text".into(),
            "Selected Text Color" => "selection-foreground".into(),
            "Selection Color" => "selection-background".into(),
            _ => {
                let Some(i) = key
                    .strip_prefix("Ansi ")
                    .and_then(|v| v.strip_suffix(" Color"))
                    .and_then(|v| v.parse::<u8>().ok())
                else {
                    continue;
                };
                format!("palette-{i}")
            }
        };
        let rgb = val
            .as_dictionary()
            .context("expected iTerm RGB components")?;
        let component = |name: &str| -> Result<u8> {
            let value = rgb
                .get(name)
                .and_then(|v| {
                    v.as_real()
                        .or_else(|| v.as_signed_integer().map(|n| n as f64))
                })
                .with_context(|| format!("missing {name}"))?;
            ensure!((0. ..=1.).contains(&value), "color component out of range");
            Ok((value * 255.).round() as u8)
        };
        fields.insert(
            field,
            format!(
                "{:02x}{:02x}{:02x}",
                component("Red Component")?,
                component("Green Component")?,
                component("Blue Component")?
            ),
        );
    }
    ensure!(!fields.is_empty(), "file contains no iTerm colors");
    Ok(fields)
}

fn parse(path: &Path, data: &[u8], interface: Option<Interface>) -> Result<Theme> {
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .context("theme file has no name")?;
    let plist = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("itermcolors"))
        || data.starts_with(b"bplist")
        || data.iter().copied().find(|b| !b.is_ascii_whitespace()) == Some(b'<');
    let values = if plist { iterm(data)? } else { ghostty(data)? };
    theme_from_fields(name, &values, interface)
}

fn theme_from_fields(
    name: &str,
    values: &BTreeMap<String, String>,
    interface: Option<Interface>,
) -> Result<Theme> {
    if let Some(interface) = &interface {
        interface.validate()?;
    }
    let bg = values
        .get("background")
        .map(String::as_str)
        .unwrap_or("000000");
    let fg = values
        .get("foreground")
        .map(String::as_str)
        .unwrap_or("ffffff");
    let luminance = |c: u32| {
        let channel = |shift: u32| {
            let s = ((c >> shift) & 255) as f32 / 255.;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    };
    let bg = parse_color(bg).context("invalid background")?;
    let fg = parse_color(fg).context("invalid foreground")?;
    let dark = luminance(bg) < luminance(fg);
    // Content-derived identifiers allow files with the same display name to coexist.
    let interface_bytes = interface
        .as_ref()
        .map(serde_json::to_vec)
        .transpose()?
        .unwrap_or_default();
    let digest = values
        .iter()
        .flat_map(|(k, v)| k.bytes().chain([0]).chain(v.bytes()))
        .chain(name.bytes())
        .chain(interface_bytes)
        .fold(0xcbf29ce484222325u64, |hash, b| {
            (hash ^ u64::from(b)).wrapping_mul(0x100000001b3)
        });
    let standard = Palette::default();
    let palette = std::array::from_fn(|i| {
        let c = standard.0[i];
        values
            .get(&format!("palette-{i}"))
            .and_then(|value| parse_color(value))
            .unwrap_or_else(|| u32::from_be_bytes([0, c.r, c.g, c.b]))
    });
    let field = |key: &str, default| {
        values
            .get(key)
            .and_then(|value| parse_color(value))
            .unwrap_or(default)
    };
    Ok(Theme {
        id: format!("imported-{digest:016x}"),
        name: name.to_owned(),
        dark,
        background: field("background", bg),
        foreground: field("foreground", fg),
        cursor: field("cursor-color", fg),
        cursor_text: field("cursor-text", bg),
        selection_background: field("selection-background", fg),
        selection_foreground: field("selection-foreground", bg),
        palette,
        interface,
    })
}
pub(crate) fn from_path(path: &Path, interface: Option<Interface>) -> Result<Arc<Theme>> {
    persist(parse(path, &read_file(path)?, interface)?, false)
}

pub(crate) fn from_inline(args: serde_json::Value) -> Result<Arc<Theme>> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct InlineTheme {
        name: String,
        colors: BTreeMap<String, serde_json::Value>,
        interface: Option<Interface>,
    }

    let InlineTheme {
        name,
        colors,
        interface,
    } = serde_json::from_value(args)?;
    let name = name.trim();
    ensure!(!name.is_empty(), "theme name must contain text");
    ensure!(
        colors.contains_key("background") && colors.contains_key("foreground"),
        "colors must include background and foreground"
    );
    let mut fields = BTreeMap::new();
    let mut insert = |key: String, value: &serde_json::Value| -> Result<()> {
        let rgb = value
            .as_str()
            .and_then(parse_color)
            .with_context(|| format!("expected a six-digit RGB hex color for {key}"))?;
        fields.insert(key, format!("{rgb:06x}"));
        Ok(())
    };
    for (key, value) in colors {
        if key == "palette" {
            let entries = value
                .as_array()
                .context("palette must be an array of colors")?;
            ensure!(entries.len() <= 256, "palette allows at most 256 colors");
            for (index, color) in entries.iter().enumerate() {
                insert(format!("palette-{index}"), color)?;
            }
        } else {
            let field = match key.as_str() {
                "background" | "foreground" => key.as_str(),
                "cursor" => "cursor-color",
                "cursor_text" => "cursor-text",
                "selection_background" => "selection-background",
                "selection_foreground" => "selection-foreground",
                _ => anyhow::bail!("unknown theme color field {key}"),
            };
            insert(field.to_owned(), &value)?;
        }
    }
    persist(theme_from_fields(name, &fields, interface)?, false)
}

pub(crate) fn save_edited(theme: Theme) -> Result<Arc<Theme>> {
    persist(theme, true)
}

fn persist(mut theme: Theme, replace: bool) -> Result<Arc<Theme>> {
    ensure!(
        theme.id.strip_prefix("imported-").is_some_and(|id| {
            !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        }),
        "invalid custom theme identifier"
    );
    let mut themes = catalog().write().unwrap_or_else(|e| e.into_inner());
    let out = directory()?;
    fs::create_dir_all(&out)?;
    let base = theme.id.clone();
    let mut copy = 0usize;
    loop {
        let path = out.join(format!("{}.json", theme.id));
        if !replace && path.try_exists()? {
            let saved: Theme = serde_json::from_slice(&read_file(&path)?)?;
            if theme == saved {
                break;
            }
            // Editing a custom theme keeps its ID. Preserve that edit on reimport.
            copy += 1;
            theme.id = format!("{base}-{copy:x}");
            continue;
        }
        let mut staged = tempfile::NamedTempFile::new_in(&out)?;
        serde_json::to_writer(staged.as_file_mut(), &theme)?;
        staged.flush()?;
        staged.as_file().sync_all()?;
        if replace {
            staged.persist(path)?;
        } else if let Err(e) = staged.persist_noclobber(path) {
            if e.error.kind() == std::io::ErrorKind::AlreadyExists {
                continue;
            }
            return Err(e.into());
        }
        break;
    }
    let theme = Arc::new(theme);
    if let Some(entry) = themes.iter_mut().find(|entry| entry.id == theme.id) {
        *entry = theme.clone();
    } else {
        themes.push(theme.clone());
    }
    Ok(theme)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_appearance_roundtrips_and_distinguishes_named_themes() -> Result<()> {
        let values = BTreeMap::from([
            ("background".into(), "1b0c17".into()),
            ("foreground".into(), "ffe6f2".into()),
        ]);
        let interface: Interface = serde_json::from_value(serde_json::json!({
            "style":"glass","window_opacity":80,"pane_opacity":60,
            "active_pane_border":"accent",
            "colors":{
                "background":"#1B0C17","panel":"#281321","field":"#341A2C",
                "text":"#FFE6F2","muted":"#B891A7","line":"#68304F",
                "selected":"#68304F","hover":"#452039","accent":"#E0218A"
            }
        }))?;
        let theme = theme_from_fields("Pink", &values, Some(interface.clone()))?;
        let encoded = serde_json::to_vec(&theme)?;
        let decoded: Theme = serde_json::from_slice(&encoded)?;
        assert!(decoded == theme);
        assert_eq!(decoded.focus_color("accent"), 0xe0218a);
        assert_eq!(
            theme_from_fields("Pink", &values, Some(interface.clone()))?.id,
            theme.id
        );
        let opaque = Interface {
            window_opacity: Some(100),
            ..interface
        };
        assert_ne!(
            theme_from_fields("Pink", &values, Some(opaque))?.id,
            theme.id
        );
        Ok(())
    }

    #[test]
    fn ghostty_import_preserves_palette_and_light_classification() {
        let theme = parse(
            Path::new("Paper"),
            b"background = #ffffff\nforeground = #151515\npalette = 4=#5094ff\n",
            None,
        )
        .unwrap();
        assert!(!theme.dark);
        assert_eq!(theme.palette_color(4), 0x5094ff);
        assert!(parse(Path::new("junk"), b"font-size=14", None).is_err());
    }
    #[test]
    fn imports_binary_and_xml_iterm_colors() {
        let rgb = plist::Dictionary::from_iter([
            ("Red Component", plist::Value::Real(1.0)),
            ("Green Component", plist::Value::Real(0.0)),
            ("Blue Component", plist::Value::Real(0.5)),
        ]);
        let dict = plist::Value::Dictionary(plist::Dictionary::from_iter([(
            "Ansi 2 Color",
            plist::Value::Dictionary(rgb),
        )]));
        let mut binary = Vec::new();
        let mut xml = Vec::new();
        dict.to_writer_binary(&mut binary).unwrap();
        dict.to_writer_xml(&mut xml).unwrap();
        for data in [xml, binary] {
            assert_eq!(
                parse(Path::new("Sample.itermcolors"), &data, None)
                    .unwrap()
                    .palette_color(2),
                0xff0080
            );
        }
    }
}

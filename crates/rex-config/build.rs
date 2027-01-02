use std::{env, fs, io::Write, path::PathBuf};

const SOURCE: &str = "themes.json";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed={SOURCE}");
    let output = PathBuf::from(env::var("OUT_DIR")?).join("themes.rs");
    let mut output = fs::File::create(output)?;
    let themes: Vec<serde_json::Value> = serde_json::from_slice(&fs::read(SOURCE)?)?;
    writeln!(output, "const THEMES: &[BundledTheme] = &[")?;
    for theme in themes {
        let id = theme["id"].as_str().ok_or("missing theme id")?;
        let name = theme["name"].as_str().ok_or("missing theme name")?;
        let dark = theme["dark"].as_bool().ok_or("missing theme appearance")?;
        let mut colors = Vec::new();
        for field in [
            "background",
            "foreground",
            "cursor",
            "cursorText",
            "selectionForeground",
            "selectionBackground",
        ] {
            colors.push(color(theme[field].as_str().ok_or(field)?)?);
        }
        let palette = theme["palette"]
            .as_str()
            .ok_or("missing palette")?
            .split_ascii_whitespace()
            .map(color)
            .collect::<Result<Vec<_>, _>>()?;
        if palette.len() != 256 {
            return Err(format!("theme {id} has {} colors", palette.len()).into());
        }
        writeln!(
            output,
            "    ({id:?}, {name:?}, {dark}, {colors:?}, {palette:?}),"
        )?;
    }
    writeln!(output, "];")?;
    Ok(())
}

fn color(value: &str) -> Result<u32, Box<dyn std::error::Error>> {
    let value = value.strip_prefix('#').unwrap_or(value);
    if value.len() != 6 {
        return Err(format!("invalid RGB color {value}").into());
    }
    Ok(u32::from_str_radix(value, 16)?)
}

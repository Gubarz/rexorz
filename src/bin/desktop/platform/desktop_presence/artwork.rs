use super::*;
use anyhow::{Context as _, Result};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    fs,
    io::{Cursor, ErrorKind, Write},
    path::PathBuf,
    sync::OnceLock,
};
use tempfile::NamedTempFile;
use x11rb::{
    connection::Connection as _,
    protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode},
    wrapper::ConnectionExt as _,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Icon {
    #[default]
    Fossil,
    Ember,
    Iris,
}

pub(super) const FOSSIL: Icon = Icon::Fossil;
pub(super) const APP_ID: &str = "io.github.gubarz.Rexorz";
const GNOME_REFRESH_CLASS: &str = "io.github.gubarz.Rexorz.Refresh";
const PNG: &[u8] = include_bytes!("../../../../../packaging/rexorz.png");
const DESKTOP_ENTRY: &str = include_str!("../../../../../packaging/rexorz.desktop");
const ICONS: [Icon; 3] = [Icon::Fossil, Icon::Ember, Icon::Iris];
static PREVIEWS: OnceLock<[Option<Arc<gpui::RenderImage>>; 3]> = OnceLock::new();

pub(super) fn prepare_previews() {
    PREVIEWS.get_or_init(|| {
        ICONS.map(|icon| {
            let mut pixels = icon
                .image()?
                .resize_exact(48, 48, image::imageops::FilterType::Triangle)
                .into_rgba8();
            for pixel in pixels.pixels_mut() {
                pixel.0.swap(0, 2);
            }
            Some(Arc::new(gpui::RenderImage::new([image::Frame::new(
                pixels,
            )])))
        })
    });
}

pub(super) fn preview(icon: Icon) -> Option<Arc<gpui::RenderImage>> {
    let index = ICONS.iter().position(|item| *item == icon)?;
    PREVIEWS.get()?[index].clone()
}

impl Icon {
    pub(super) fn from_preference(value: &str) -> Self {
        match value {
            "ember" => Self::Ember,
            "iris" => Self::Iris,
            _ => Self::Fossil,
        }
    }

    pub(super) fn name(self) -> String {
        match self {
            Self::Fossil => "io.github.gubarz.Rexorz.fossil".into(),
            Self::Ember => "io.github.gubarz.Rexorz.ember".into(),
            Self::Iris => "io.github.gubarz.Rexorz.iris".into(),
        }
    }

    fn image(self) -> Option<&'static image::DynamicImage> {
        static ORIGINAL: OnceLock<Option<image::DynamicImage>> = OnceLock::new();
        static EMBER: OnceLock<Option<image::DynamicImage>> = OnceLock::new();
        static IRIS: OnceLock<Option<image::DynamicImage>> = OnceLock::new();
        let original = ORIGINAL
            .get_or_init(|| image::load_from_memory_with_format(PNG, image::ImageFormat::Png).ok())
            .as_ref()?;
        let (cache, color) = match self {
            Self::Fossil => return Some(original),
            Self::Ember => (&EMBER, [147, 60, 42]),
            Self::Iris => (&IRIS, [83, 65, 148]),
        };
        cache
            .get_or_init(|| {
                let mut rgba = original.to_rgba8();
                for pixel in rgba.pixels_mut() {
                    let [red, green, blue, alpha] = pixel.0;
                    if green > red && blue > red && alpha != 0 {
                        let shade = u16::from(green.max(blue));
                        for (channel, target) in pixel.0[..3].iter_mut().zip(color) {
                            *channel = ((shade * target) / 86).min(255) as u8;
                        }
                    }
                }
                Some(image::DynamicImage::ImageRgba8(rgba))
            })
            .as_ref()
    }

    pub(super) fn pixmap(self, size: u32) -> Vec<u32> {
        let Some(image) = self.image() else {
            return Vec::new();
        };
        let rgba = image
            .resize_exact(size, size, image::imageops::FilterType::Triangle)
            .into_rgba8();
        rgba.pixels()
            .map(|p| u32::from_be_bytes([p[3], p[0], p[1], p[2]]))
            .collect()
    }

    pub(super) fn install(self) -> Result<()> {
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .context("no user data directory")?;
        let icons = data.join("icons/hicolor/256x256/apps");
        let apps = data.join("applications");
        fs::create_dir_all(&icons)?;
        fs::create_dir_all(&apps)?;
        let icon_name = self.name();
        let executable = std::env::current_exe()?;
        let executable = executable
            .to_str()
            .context("the Rexorz executable path is not UTF-8")?;
        let icon_path = icons.join(format!("{icon_name}.png"));
        let icon_path = icon_path
            .to_str()
            .context("the Rexorz icon path is not UTF-8")?;
        let quoted = executable
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('$', "\\$")
            .replace('\x60', "\\\x60")
            .replace('%', "%%");
        let entry = DESKTOP_ENTRY
            .replace(
                "\nExec=rexorz ",
                &format!("\nExec=\"{}\" ", desktop_value(&quoted)),
            )
            .replace(
                "\nTryExec=rexorz\n",
                &format!("\nTryExec={}\n", desktop_value(executable)),
            )
            .replace(
                "\nIcon=rexorz\n",
                &format!("\nIcon={}\n", desktop_value(icon_path)),
            );
        let entry = if gnome_wayland() {
            entry.replace(
                &format!("\nStartupWMClass={APP_ID}\n"),
                &format!("\nStartupWMClass={GNOME_REFRESH_CLASS}\n"),
            )
        } else {
            entry
        };
        let mut png = Cursor::new(Vec::new());
        let artwork = if self == Self::Fossil {
            PNG
        } else {
            self.image()
                .context("Rexorz icon could not be decoded")?
                .write_to(&mut png, image::ImageFormat::Png)?;
            png.get_ref().as_slice()
        };
        for (dir, name, bytes) in [
            (&icons, format!("{icon_name}.png"), artwork),
            (&apps, format!("{APP_ID}.desktop"), entry.as_bytes()),
        ] {
            let path = dir.join(name);
            match fs::read(&path) {
                Ok(existing) if existing == bytes => continue,
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            let mut file = NamedTempFile::new_in(dir)?;
            file.write_all(bytes)?;
            file.persist(path)?;
        }
        Ok(())
    }
}

fn desktop_value(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
        .replace('\r', "\\r")
}

pub(super) fn xid(window: &Window) -> Option<u32> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Xcb(h) => Some(h.window.get()),
        RawWindowHandle::Xlib(h) => Some(h.window as u32),
        _ => None,
    }
}

pub(super) fn refresh_gnome_window(window: &mut Window) {
    if matches!(
        HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()),
        Ok(RawWindowHandle::Wayland(_))
    ) {
        window.set_app_id(GNOME_REFRESH_CLASS);
        window.set_app_id(APP_ID);
    }
}

pub(super) fn gnome_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty())
        && std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| {
            desktop
                .split(':')
                .any(|name| name.eq_ignore_ascii_case("gnome"))
        })
}

pub(super) fn apply(id: u32, pixels: &[u32]) {
    let Ok((xcb, _)) = x11rb::connect(None) else {
        return;
    };
    let Ok(cookie) = xcb.intern_atom(false, b"_NET_WM_ICON") else {
        return;
    };
    let Ok(atom) = cookie.reply() else {
        return;
    };
    let mut data = vec![128, 128];
    data.extend_from_slice(pixels);
    if let Ok(cookie) =
        xcb.change_property32(PropMode::REPLACE, id, atom.atom, AtomEnum::CARDINAL, &data)
    {
        let _ = cookie.check();
    }
    let _ = xcb.flush();
}

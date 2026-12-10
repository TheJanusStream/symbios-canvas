//! The window's size and position, remembered between runs in `$XDG_STATE_HOME/symbios-canvas/window.json`.
//!
//! Wayland neither tells a client where its window is nor lets it choose, so under Wayland only the size is
//! remembered, and the compositor places the window.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use bevy::window::{ExitSystems, PrimaryWindow, WindowMoved, WindowResized, WindowResolution};
use serde::{Deserialize, Serialize};

/// A window's size and place.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Geometry {
    /// The inner width, in logical pixels.
    pub width: f32,
    /// The inner height, in logical pixels.
    pub height: f32,
    /// The top-left corner, in physical pixels, where the platform reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<[i32; 2]>,
}

impl Geometry {
    /// The size a first run opens at.
    pub const DEFAULT: Self = Self {
        width: 1280.0,
        height: 800.0,
        position: None,
    };

    /// The least a remembered side may be, in logical pixels.
    const MIN_SIDE: f32 = 320.0;

    /// The most a remembered side may be, in logical pixels.
    const MAX_SIDE: f32 = 16_384.0;

    /// The geometry, when a window can take it: both sides numbers within range.
    fn sane(self) -> Option<Self> {
        let side = |value: f32| (Self::MIN_SIDE..=Self::MAX_SIDE).contains(&value);
        (side(self.width) && side(self.height)).then_some(self)
    }

    /// The primary window, opened at this geometry.
    ///
    /// It never asks for the keyboard focus (docs/plan.md, "Quiet when idle"). winit honours that only on Windows and
    /// macOS: on Linux the window manager decides, and KWin at its default setting focuses a new window once, when
    /// it opens, which the owner accepted (canvas #7). Its name is the Wayland app id and the X11 class, by which the
    /// desktop groups it and a window rule can find it.
    pub fn window(self) -> Window {
        Window {
            title: "symbios-canvas".into(),
            name: Some("symbios-canvas".into()),
            // Read as logical pixels while the window is made, before its scale factor is known.
            resolution: WindowResolution::new(
                self.width.round() as u32,
                self.height.round() as u32,
            ),
            position: self.position.map_or(WindowPosition::Automatic, |[x, y]| {
                WindowPosition::At(IVec2::new(x, y))
            }),
            focused: false,
            ..default()
        }
    }
}

/// Where the geometry is kept: `$XDG_STATE_HOME/symbios-canvas/window.json`, or `~/.local/state/...` when that is
/// not set to an absolute path. `None` without a home to put it in.
pub fn path_from(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let absolute = |name: &str| env(name).map(PathBuf::from).filter(|dir| dir.is_absolute());
    let base =
        absolute("XDG_STATE_HOME").or_else(|| Some(absolute("HOME")?.join(".local/state")))?;
    Some(base.join("symbios-canvas").join("window.json"))
}

/// The geometry kept at `path`: `None` when there is none, or when it does not read as one a window can take.
pub fn load(path: &Path) -> Option<Geometry> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => {
            warn!(
                "could not read {}: {error}; the window opens at its default size",
                path.display()
            );
            return None;
        }
    };
    let geometry = serde_json::from_str::<Geometry>(&text)
        .ok()
        .and_then(Geometry::sane);
    if geometry.is_none() {
        warn!(
            "{} holds no window size this canvas can use; the window opens at its default size",
            path.display()
        );
    }
    geometry
}

/// Keeps `geometry` at `path`, in a directory only its owner can open, by writing a file beside it and renaming it
/// over the old one.
pub fn save(path: &Path, geometry: Geometry) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let partial = path.with_extension("json.partial");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&partial)?;
    file.write_all(serde_json::to_string_pretty(&geometry)?.as_bytes())?;
    file.write_all(b"\n")?;
    drop(file);
    fs::rename(&partial, path)
}

/// The window's geometry as the person last left it, and where to keep it when the app ends.
#[derive(Resource, Debug)]
pub struct Remembered {
    /// Where the geometry is kept; `None` without a home.
    pub path: Option<PathBuf>,
    /// The geometry now.
    pub geometry: Geometry,
}

/// Follows the window's geometry, and keeps it when the app ends. The app inserts [`Remembered`] first.
pub fn plugin(app: &mut App) {
    app.add_systems(Update, follow)
        // Bevy ends the app when its window closes from its exit systems in `Last`, so the geometry is kept after
        // them, in the same frame, which is the app's last.
        .add_systems(Last, save_on_exit.after(ExitSystems));
}

/// Follows the window's size and position as the person changes them.
fn follow(
    mut resized: MessageReader<WindowResized>,
    mut moved: MessageReader<WindowMoved>,
    primary: Query<Entity, With<PrimaryWindow>>,
    mut remembered: ResMut<Remembered>,
) {
    let Ok(primary) = primary.single() else {
        return;
    };
    for event in resized.read().filter(|event| event.window == primary) {
        remembered.geometry.width = event.width;
        remembered.geometry.height = event.height;
    }
    for event in moved.read().filter(|event| event.window == primary) {
        remembered.geometry.position = Some([event.position.x, event.position.y]);
    }
}

/// Keeps the geometry when the app ends, however it ends: the window closed, `canvas stop`, or Ctrl+C.
fn save_on_exit(mut exits: MessageReader<AppExit>, remembered: Res<Remembered>) {
    if exits.read().next().is_none() {
        return;
    }
    let Some(path) = &remembered.path else {
        return;
    };
    match remembered.geometry.sane() {
        Some(geometry) => match save(path, geometry) {
            Ok(()) => debug!("kept the window's size in {}", path.display()),
            Err(error) => warn!(
                "could not keep the window's size in {}: {error}",
                path.display()
            ),
        },
        None => debug!(
            "left {} as it was: the window ended at a size not worth keeping",
            path.display()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[test]
    fn the_file_lives_in_the_state_home_or_under_the_home() {
        assert_eq!(
            path_from(env(&[("XDG_STATE_HOME", "/s"), ("HOME", "/h")])),
            Some(PathBuf::from("/s/symbios-canvas/window.json"))
        );
        for state in [
            vec![("HOME", "/h")],
            vec![("XDG_STATE_HOME", "rel"), ("HOME", "/h")],
        ] {
            assert_eq!(
                path_from(env(&state)),
                Some(PathBuf::from("/h/.local/state/symbios-canvas/window.json")),
                "{state:?}"
            );
        }
        assert_eq!(path_from(env(&[])), None);
        assert_eq!(path_from(env(&[("HOME", "")])), None);
    }

    #[test]
    fn a_geometry_out_of_range_or_not_a_number_is_not_used() {
        assert_eq!(Geometry::DEFAULT.sane(), Some(Geometry::DEFAULT));
        for (width, height) in [
            (100.0, 800.0),
            (1280.0, 20_000.0),
            (f32::NAN, 800.0),
            (1280.0, f32::INFINITY),
        ] {
            let geometry = Geometry {
                width,
                height,
                position: None,
            };
            assert_eq!(geometry.sane(), None, "{geometry:?}");
        }
    }

    #[test]
    fn a_kept_geometry_reads_back_and_a_damaged_one_is_passed_over() {
        let dir = std::env::temp_dir().join(format!(
            "symbios-canvas-window-state-{}",
            std::process::id()
        ));
        let path = dir.join("symbios-canvas").join("window.json");
        let geometry = Geometry {
            width: 1500.0,
            height: 900.0,
            position: Some([40, -12]),
        };
        save(&path, geometry).unwrap();
        assert_eq!(load(&path), Some(geometry));
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"position\""), "{text}");

        // A later build's extra key is passed over, and a size without a place reads without one.
        fs::write(&path, r#"{"width": 800, "height": 600, "maximized": true}"#).unwrap();
        assert_eq!(
            load(&path),
            Some(Geometry {
                width: 800.0,
                height: 600.0,
                position: None
            })
        );

        for damaged in [
            "",
            "{",
            r#"{"width": 800}"#,
            r#"{"width": 10, "height": 10}"#,
        ] {
            fs::write(&path, damaged).unwrap();
            assert_eq!(load(&path), None, "{damaged}");
        }
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(load(&path), None);
    }

    /// The first run on the desktop lost the geometry: the save ran in `Last` before Bevy's exit systems, which
    /// wrote the app's exit after it, in the app's last frame.
    #[test]
    fn the_geometry_is_kept_when_the_app_ends_in_bevys_exit_systems() {
        let dir =
            std::env::temp_dir().join(format!("symbios-canvas-window-exit-{}", std::process::id()));
        let path = dir.join("window.json");
        let geometry = Geometry {
            width: 1000.0,
            height: 700.0,
            position: None,
        };
        let mut app = App::new();
        app.add_message::<WindowResized>()
            .add_message::<WindowMoved>()
            .insert_resource(Remembered {
                path: Some(path.clone()),
                geometry,
            })
            .add_plugins(plugin)
            // The window closing, as Bevy ends the app for it.
            .add_systems(
                Last,
                (|mut exit: MessageWriter<AppExit>| {
                    exit.write(AppExit::Success);
                })
                .in_set(ExitSystems),
            );
        app.update();
        assert_eq!(load(&path), Some(geometry));
        fs::remove_dir_all(&dir).unwrap();
    }
}

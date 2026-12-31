//! Debug builds only: drive the interface through a scene and save a
//! screenshot, for checking the look without clicking by hand.
//!
//! ```sh
//! VIOLET_SNAPSHOT=/tmp/shot.png VIOLET_SCENE=data cargo run
//! ```
//!
//! Scenes: `welcome` (default), `restore` (the editors saved last time),
//! `form` (the connection dialog), `providers`, `browse` (connect the first
//! profile and run `VIOLET_SCENE_SQL`), `error` (the same with a broken
//! statement), `timing` and `history` (the same, then the run's card or the
//! history), `data` (the rows of `VIOLET_SCENE_TABLE`, in
//! `VIOLET_SCENE_SCHEMA`), `header` (the same, with a column's menu open),
//! `diagram` (of the schema, or around `VIOLET_SCENE_TABLE`) and `task` (the
//! backup dialog). A profile without a saved password
//! connects with `VIOLET_SCENE_PASSWORD`. Add `VIOLET_THEME=light` for the
//! light theme.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use higanbana_gpui::components::GridTarget;
use higanbana_gpui::prelude::*;
use violet_core::{ConnectionId, Secret, TaskKind};

use super::{Link, Shell};
use crate::ui::action::RunScope;

/// How often the scene looks for what it waits for.
const TICK: Duration = Duration::from_millis(100);
/// How long animations take to settle before the picture.
const SETTLE: Duration = Duration::from_millis(1_200);
/// The picture is taken as things are when a scene gets stuck.
const PATIENCE: Duration = Duration::from_secs(20);

pub struct Snapshot {
    path: PathBuf,
    scene: String,
    started: Instant,
    step: usize,
    driven: bool,
}

impl Snapshot {
    pub fn from_env() -> Option<Self> {
        Some(Self {
            path: std::env::var_os("VIOLET_SNAPSHOT")?.into(),
            scene: scene(),
            started: Instant::now(),
            step: 0,
            driven: false,
        })
    }
}

fn scene() -> String {
    env("VIOLET_SCENE").unwrap_or_else(|| "welcome".to_owned())
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Whether the editors saved last time open: every scene but `restore`
/// starts from none.
pub fn restores() -> bool {
    std::env::var_os("VIOLET_SNAPSHOT").is_none() || scene() == "restore"
}

impl Shell {
    /// Sets the scene going with the first frame.
    pub(super) fn start_snapshot(&mut self, cx: &mut RenderCx<'_, Self>) {
        if let Some(snapshot) = self.snapshot.as_mut().filter(|snapshot| !snapshot.driven) {
            snapshot.driven = true;
            snapshot.started = Instant::now();
            cx.defer(Self::drive_snapshot);
        }
    }

    fn drive_snapshot(&mut self, cx: &mut EventCx) {
        let Some(mut snapshot) = self.snapshot.take() else {
            return;
        };
        let late = snapshot.started.elapsed() > PATIENCE;
        if late {
            log::warn!("snapshot: the scene is stuck at step {}", snapshot.step);
        }
        let ready = late || self.advance_scene(&mut snapshot);
        let path = snapshot.path.clone();
        self.snapshot = Some(snapshot);
        cx.notify();
        if !ready {
            cx.spawn_timer(TICK, |shell: &mut Self, cx| shell.drive_snapshot(cx));
            return;
        }
        cx.spawn_timer(SETTLE, move |_: &mut Self, cx| {
            cx.capture_frame(move |_: &mut Self, image, cx| {
                match image.and_then(|image| image.save_png(&path)) {
                    Ok(()) => log::info!("snapshot saved: {}", path.display()),
                    Err(error) => log::error!("snapshot: {error}"),
                }
                cx.quit();
            });
            cx.notify();
        });
    }

    /// Takes the scene one step further. Returns `true` when it is ready to
    /// be captured.
    fn advance_scene(&mut self, snapshot: &mut Snapshot) -> bool {
        let scene = snapshot.scene.as_str();
        match scene {
            "form" => {
                self.new_connection();
                return true;
            }
            "providers" => {
                self.open_providers();
                return true;
            }
            "browse" | "error" | "timing" | "history" | "data" | "header" | "diagram" | "task" => {}
            _ => return true,
        }
        let Some(id) = self
            .services
            .profiles
            .all()
            .first()
            .map(|profile| profile.id)
        else {
            return true;
        };
        match snapshot.step {
            0 => {
                self.connect_with(id, env("VIOLET_SCENE_PASSWORD").map(Secret::new));
                snapshot.step = 1;
            }
            1 => match self.link(id) {
                Link::Failed(_) => return true,
                Link::Online(_) => {
                    self.set_scene(scene, id);
                    snapshot.step = 2;
                }
                Link::Offline | Link::Connecting => {}
            },
            _ => {
                let busy = (self.tabs.get(self.active))
                    .is_some_and(|tab| tab.running.is_some() || tab.outcome.is_none());
                if scene == "diagram" {
                    return self.diagram_ready();
                }
                if busy && scene != "task" {
                    return false;
                }
                match scene {
                    "timing" => self.timing.open = true,
                    "history" => self.open_history(),
                    "header" => {
                        if let Some(tab) = self.tabs.get(self.active) {
                            let picked = Default::default();
                            let at = higanbana_gpui::point(640.0, 240.0);
                            self.open_grid_menu(tab.id, GridTarget::Header(1), &picked, at);
                        }
                    }
                    _ => {}
                }
                return true;
            }
        }
        false
    }

    /// What a scene does once connected.
    fn set_scene(&mut self, scene: &str, id: ConnectionId) {
        match scene {
            "data" | "header" => {
                let schema = env("VIOLET_SCENE_SCHEMA").unwrap_or_else(|| "public".to_owned());
                let table = env("VIOLET_SCENE_TABLE").unwrap_or_else(|| "customers".to_owned());
                self.open_data(id, &schema, &table, None);
            }
            "diagram" => {
                let schema = env("VIOLET_SCENE_SCHEMA").unwrap_or_else(|| "public".to_owned());
                self.open_diagram(id, vec![schema], env("VIOLET_SCENE_TABLE"));
            }
            "task" => self.open_task(id, TaskKind::Backup, Vec::new()),
            _ => {
                let broken = "SELECT id, name, emial\nFROM customers\nWHERE country = 'BR';";
                let sql = env("VIOLET_SCENE_SQL").unwrap_or_else(|| match scene {
                    "error" => broken.to_owned(),
                    _ => "SELECT *\nFROM customers\nLIMIT 50;".to_owned(),
                });
                self.open_tab(Some(id), &sql);
                self.run_active(RunScope::Script);
            }
        }
    }
}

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
//! `diagram` (of the schema, or around `VIOLET_SCENE_TABLE`), `task` (the
//! backup dialog), `keys` (the shortcuts), `blank` (an editor not run yet),
//! `running` (a query that takes long), `plan`, `ai`, `agent` and `health`. A profile without a saved password
//! connects with `VIOLET_SCENE_PASSWORD`. Add `VIOLET_THEME=light` for the
//! light theme, `VIOLET_STILL=1` for a system that asks for less motion, and
//! `VIOLET_SCENE_PANEL=1` with the agent beside, `VIOLET_SETTLE=150` to take the picture that many milliseconds in, while
//! things still move.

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

/// The scenes that connect the first profile.
const NEEDS_CONNECTION: [&str; 14] = [
    "agent", "ai", "blank", "browse", "data", "diagram", "error", "header", "health", "history",
    "plan", "running", "task", "timing",
];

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

/// Whether to draw as for a system that asks for less motion.
pub fn still() -> bool {
    env("VIOLET_STILL").is_some()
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
        let settle = env("VIOLET_SETTLE")
            .and_then(|ms| ms.parse().ok())
            .map_or(SETTLE, Duration::from_millis);
        cx.spawn_timer(settle, move |_: &mut Self, cx| {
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
            "keys" => {
                self.open_keys();
                return true;
            }
            _ => {}
        }
        if !NEEDS_CONNECTION.contains(&scene) {
            return true;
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
                    self.agent.panel.open |= env("VIOLET_SCENE_PANEL").is_some();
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
                if scene == "running" {
                    return true;
                }
                if busy && !matches!(scene, "task" | "blank" | "agent" | "ai" | "health") {
                    return false;
                }
                match scene {
                    "timing" => self.timing.open = true,
                    "history" => self.open_history(),
                    "ai" => {
                        let mut cx = EventCx::default();
                        self.open_ai(crate::ui::ai_flow::Mode::Write, &mut cx);
                    }
                    "agent" => self.agent.panel.open = true,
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
                match env("VIOLET_SCENE_TABLE") {
                    Some(table) => self.open_table_diagram(id, &schema, &table),
                    None => self.open_diagram(id, vec![schema]),
                }
            }
            "health" => self.open_health(id),
            "task" => self.open_task(id, TaskKind::Backup, Vec::new()),
            "blank" | "agent" | "ai" => {
                self.open_tab(Some(id), "SELECT * FROM customers;");
            }
            _ => {
                let broken = "SELECT id, name, emial\nFROM customers\nWHERE country = 'BR';";
                let sql = env("VIOLET_SCENE_SQL").unwrap_or_else(|| match scene {
                    "error" => broken.to_owned(),
                    "running" => "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n \
                                  WHERE i < 60000000)\nSELECT count(*) FROM n;"
                        .to_owned(),
                    _ => "SELECT *\nFROM customers\nLIMIT 50;".to_owned(),
                });
                self.open_tab(Some(id), &sql);
                self.run_active(if scene == "plan" {
                    RunScope::Explain
                } else {
                    RunScope::Script
                });
            }
        }
    }
}

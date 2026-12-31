//! The entity-relationship diagram of a schema, of a database or around a
//! table, in a tab of its own. What it shows and where is in
//! `crate::diagram`; here it is read from the catalog, moved, zoomed and
//! drawn: tables are plain elements, links and the dots behind are shaders.

#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use higanbana_gpui::components::{
    Button, Checkbox, Component, ComponentSize, ContextMenu, DropdownMenu, Input, MenuItem,
    SegmentedControl, Spinner, Variant, VirtualList,
};
use higanbana_gpui::gfx::{FrameImage, MouseButton};
use higanbana_gpui::prelude::*;
use higanbana_gpui::{Corners, Point, Rect, point};
use violet_core::{ConnectionId, ObjectKind, QueryOutput};

use super::motion::Moves;
use super::run::REREAD;
use super::{Loadable, Shell, Tab, answer_picker, error_toast, message, theme};
use crate::completion::Need;
use crate::diagram::{
    self, CORNER, Detail, Frame, HEAD, Model, ROW, Relation, Route, Source, Table,
};
use crate::ui::catalog_flow::is_system_name;
use crate::ui::diagram_flow::{columns_read, columns_sql};
use crate::ui::export_flow::file_stem;
use crate::ui::state::Link;
use crate::ui::workspace::{TableView, thousands};

/// Zoom goes by steps of this much, so a glyph is drawn at few sizes.
const STEP: f32 = 1.06;
const LEAST: i32 = -80;
const MOST: i32 = 16;
/// Steps a notch of the wheel zooms by, and a button.
const NOTCH: f32 = 2.0;
const PRESS: f32 = 4.0;
/// Below this zoom only the names are drawn, as large as fits.
const FAR: f32 = 0.45;
/// Below this one links are plain lines, and all is drawn at once: their
/// corners and marks are smaller than a pixel or two.
const MAP: f32 = 0.2;
/// The smallest name worth drawing, in pixels.
const LEGIBLE: f32 = 4.0;
/// Room left around the diagram when it is fitted, in pixels.
const MARGIN: f32 = 36.0;
/// What a wheel notch or an arrow moves by, in pixels.
const SCROLL: f32 = 60.0;
/// Room around a link for the marks at its ends, in the diagram's units.
const MARKS: f32 = 12.0;
/// Under these widths the bar leaves out how many tables and keys there are:
/// for whole schemas, and around a table, which has more to choose from.
const COUNTED: (f32, f32) = (800.0, 1_250.0);
/// Under this one, also what the wheel and the menu of the canvas do.
const NARROW: f32 = 900.0;
/// How long light runs along the keys of a table just picked.
const FLOW: Duration = Duration::from_millis(2_600);
/// The menu's key for the canvas itself, not a table.
const CANVAS: u64 = u64::MAX;
/// The height of a table's row in the list.
const LISTED: f32 = 26.0;

thread_local! {
    // Translated once: the library keeps what it compiles by handle.
    static LINK: Option<Shader> = shader(include_str!("shaders/diagram_link.wgsl"));
    static GRID: Option<Shader> = shader(include_str!("shaders/diagram_grid.wgsl"));
}

fn shader(source: &str) -> Option<Shader> {
    Shader::wgsl(source)
        .map_err(|error| log::error!("diagram shader: {error}"))
        .ok()
}

/// Whether a diagram shows objects of `kind`.
pub const fn drawn(kind: ObjectKind) -> bool {
    matches!(kind, ObjectKind::Table | ObjectKind::ForeignTable)
}

/// The columns of a schema being read, for the diagram that asked.
pub struct Asked {
    tab: u64,
    connection: ConnectionId,
    schema: String,
}

/// What the mouse is moving.
#[derive(Clone, Copy)]
enum Drag {
    /// The canvas: the pan it had, for a pointer at the origin.
    Pan { from: Point, moved: bool },
    /// A table: where the pointer holds it, and whether it went anywhere.
    Table {
        index: usize,
        hold: Point,
        moved: bool,
    },
}

/// Picks a table by name: positions change when the catalog is read again.
type Name = (String, String);

/// A diagram, and how it is looked at.
pub struct Diagram {
    schemas: Vec<String>,
    /// The table it was opened on.
    origin: Option<String>,
    /// Reading the catalog, for the first time or again.
    reading: bool,
    error: Option<String>,
    /// Schemas whose columns were asked for at once, and those being read.
    asked: HashSet<String>,
    pending: HashSet<String>,
    model: Rc<Model>,
    /// Counts the models, for what is kept between frames.
    revision: u64,
    detail: Detail,
    frames: Vec<Frame>,
    /// The way each key's link takes between them.
    routes: Vec<Route>,
    /// Counts the changes to either.
    placed: u64,
    /// The tables put somewhere by hand.
    moved: HashSet<usize>,
    /// Where everything was before only related tables showed.
    before: Option<(Vec<Frame>, HashSet<usize>)>,
    hidden: Vec<bool>,
    /// Shows this table and those within so many keys of it.
    focus: Option<(usize, usize)>,
    shown: Vec<bool>,
    selected: Option<usize>,
    /// Zoom, in steps, and where the diagram's origin is on the canvas.
    level: f32,
    pan: Point,
    /// Fit it to the canvas once its size is known.
    fit: bool,
    drag: Option<Drag>,
    /// The table last seen picked, and since when.
    lit: Cell<Option<(usize, Instant)>>,
    /// The canvas's box and display scale as last drawn.
    area: Option<Rect>,
    scale: f32,
    /// The list of tables shows, and what it is filtered by.
    list: bool,
    filter: TextInputState,
}

impl Diagram {
    fn new(schemas: Vec<String>, origin: Option<String>) -> Self {
        Self {
            schemas,
            origin,
            reading: true,
            error: None,
            asked: HashSet::new(),
            pending: HashSet::new(),
            model: Rc::default(),
            revision: 0,
            detail: Detail::All,
            frames: Vec::new(),
            routes: Vec::new(),
            placed: 0,
            moved: HashSet::new(),
            before: None,
            hidden: Vec::new(),
            focus: None,
            shown: Vec::new(),
            selected: None,
            lit: Cell::new(None),
            level: 0.0,
            pan: Point::default(),
            fit: true,
            drag: None,
            area: None,
            scale: 1.0,
            list: false,
            filter: TextInputState::default(),
        }
    }

    fn zoom(&self) -> f32 {
        STEP.powf(self.level.round())
    }

    fn name(&self, index: usize) -> Option<Name> {
        let table = self.model.tables.get(index)?;
        Some((table.schema.clone(), table.name.clone()))
    }

    /// Shows a model read just now. What was hidden, picked and moved stays
    /// so, by name.
    fn show(&mut self, model: Model) {
        let first = self.revision == 0;
        let old = std::mem::replace(&mut self.model, Rc::new(model));
        let model = Rc::clone(&self.model);
        let places: HashMap<(&str, &str), usize> = (model.tables.iter().enumerate())
            .map(|(at, table)| ((table.schema.as_str(), table.name.as_str()), at))
            .collect();
        let find = |at: usize| {
            let table = old.tables.get(at)?;
            places
                .get(&(table.schema.as_str(), table.name.as_str()))
                .copied()
        };
        self.revision += 1;
        self.drag = None;
        self.selected = self.selected.and_then(find);
        self.focus = self
            .focus
            .and_then(|(table, depth)| Some((find(table)?, depth)));
        let mut hidden = vec![false; model.tables.len()];
        for at in (0..self.hidden.len()).filter(|at| self.hidden[*at]) {
            if let Some(at) = find(at) {
                hidden[at] = true;
            }
        }
        self.hidden = hidden;
        // Moved tables, of the whole diagram or of the part on show.
        let carry = |frames: &[Frame], moved: &HashSet<usize>| -> Vec<(usize, Frame)> {
            (moved.iter())
                .filter_map(|at| Some((find(*at)?, *frames.get(*at)?)))
                .collect()
        };
        let own = carry(&self.frames, &self.moved);
        let whole = self
            .before
            .take()
            .map(|(frames, moved)| carry(&frames, &moved));
        if first && let Some(origin) = &self.origin {
            self.focus = (self.schemas.first())
                .and_then(|schema| self.model.find(schema, origin))
                .map(|table| (table, 1));
            self.selected = self.focus.map(|(table, _)| table);
        }
        // Opened on a table, the rest is laid out when it is asked for.
        if self.focus.is_some()
            && let Some(whole) = whole
        {
            let all = self.unhidden();
            let mut frames = self.model.arrange(&all, self.detail);
            let moved = put_back(&mut frames, whole);
            self.before = Some((frames, moved));
        }
        self.filter_tables();
        self.arrange();
        self.moved = put_back(&mut self.frames, own);
        self.reroute();
        self.fit = first;
    }

    fn unhidden(&self) -> Vec<bool> {
        self.hidden.iter().map(|hidden| !hidden).collect()
    }

    /// Works out which tables show.
    fn filter_tables(&mut self) {
        self.shown = self.unhidden();
        if let Some((table, depth)) = self.focus {
            let near = self.model.related(table, depth);
            for (shown, near) in self.shown.iter_mut().zip(near) {
                *shown &= near;
            }
        }
        if self.selected.is_some_and(|at| !self.shown[at]) {
            self.selected = None;
        }
    }

    fn reroute(&mut self) {
        self.routes = self.model.routes(&self.frames, &self.shown, self.detail);
        self.placed += 1;
    }

    /// Lays out the tables on show, wherever they were.
    fn arrange(&mut self) {
        self.frames = self.model.arrange(&self.shown, self.detail);
        self.moved.clear();
        self.reroute();
    }

    fn set_detail(&mut self, detail: Detail) {
        if detail == self.detail {
            return;
        }
        self.detail = detail;
        let kept: Vec<(usize, Frame)> = (self.moved.iter())
            .map(|at| (*at, self.frames[*at]))
            .collect();
        self.arrange();
        self.moved = put_back(&mut self.frames, kept);
        self.reroute();
        // The rest of the diagram is laid out again when it comes back.
        if let Some((frames, moved)) = &mut self.before {
            let kept: Vec<(usize, Frame)> = moved.iter().map(|at| (*at, frames[*at])).collect();
            let all: Vec<bool> = self.hidden.iter().map(|hidden| !hidden).collect();
            *frames = self.model.arrange(&all, detail);
            *moved = put_back(frames, kept);
        }
        self.fit = true;
    }

    /// Shows only `table` and those within `depth` keys of it, or all again.
    fn set_focus(&mut self, focus: Option<(usize, usize)>) {
        match focus {
            Some((table, _)) => {
                if self.before.is_none() && self.focus.is_none() {
                    self.before = Some((self.frames.clone(), self.moved.clone()));
                }
                // Asked about a table, it is shown.
                self.hidden[table] = false;
                self.focus = focus;
                self.filter_tables();
                self.selected = Some(table);
                self.arrange();
            }
            None => {
                self.focus = None;
                self.filter_tables();
                match self.before.take() {
                    Some((frames, moved)) => {
                        (self.frames, self.moved) = (frames, moved);
                        self.reroute();
                    }
                    None => self.arrange(),
                }
            }
        }
        self.fit = true;
    }

    /// Hides or shows tables, which leaves the others where they are.
    fn hide(&mut self, tables: impl IntoIterator<Item = usize>, hidden: bool) {
        for table in tables {
            self.hidden[table] = hidden;
        }
        self.filter_tables();
        self.reroute();
    }

    /// The tables the list shows, as filtered.
    fn listed(&self) -> Vec<usize> {
        let filter = self.filter.text().trim().to_lowercase();
        let mut listed: Vec<usize> = (0..self.model.tables.len())
            .filter(|at| {
                filter.is_empty()
                    || self.model.tables[*at]
                        .title
                        .to_lowercase()
                        .contains(&filter)
            })
            .collect();
        listed.sort_by(|a, b| {
            self.model.tables[*a]
                .title
                .cmp(&self.model.tables[*b].title)
        });
        listed
    }

    // ---- moving about -------------------------------------------------

    /// Zooms by `steps`, keeping what is under `at` where it is.
    fn zoom_by(&mut self, steps: f32, at: Point) {
        let before = self.zoom();
        self.level = (self.level + steps).clamp(LEAST as f32, MOST as f32);
        let by = self.zoom() / before;
        self.pan = point(
            at.x - (at.x - self.pan.x) * by,
            at.y - (at.y - self.pan.y) * by,
        );
    }

    fn middle(&self) -> Point {
        self.area.map_or_else(Point::default, |area| {
            point(area.size.width / 2.0, area.size.height / 2.0)
        })
    }

    fn zoom_middle(&mut self, steps: f32) {
        self.zoom_by(steps, self.middle());
    }

    /// Puts all that shows in the canvas, no larger than its real size.
    fn fit_to(&mut self, area: Rect) {
        let shown = (self.frames.iter().zip(&self.shown)).filter_map(|(f, on)| on.then_some(*f));
        let Some(all) = Frame::bounds(shown) else {
            (self.level, self.pan) = (0.0, Point::default());
            return;
        };
        let (width, height) = (area.size.width, area.size.height);
        let room = |all: f32, side: f32| (side - 2.0 * MARGIN).max(1.0) / all.max(1.0);
        let zoom = room(all.w, width).min(room(all.h, height)).min(1.0);
        self.level = (zoom.ln() / STEP.ln())
            .floor()
            .clamp(LEAST as f32, MOST as f32);
        let zoom = self.zoom();
        self.pan = point(
            width / 2.0 - (all.x + all.w / 2.0) * zoom,
            height / 2.0 - (all.y + all.h / 2.0) * zoom,
        );
    }

    /// Picks `table` and brings it to the middle, large enough to read.
    fn reveal(&mut self, table: usize) {
        if !self.shown[table] {
            return;
        }
        self.selected = Some(table);
        if self.zoom() < FAR {
            self.level = 0.0;
        }
        let (middle, zoom, frame) = (self.middle(), self.zoom(), self.frames[table]);
        self.pan = point(
            middle.x - (frame.x + frame.w / 2.0) * zoom,
            middle.y - (frame.y + frame.h / 2.0) * zoom,
        );
    }

    /// The part of the diagram the canvas shows.
    fn view(&self, area: Rect) -> Frame {
        let zoom = self.zoom();
        Frame {
            x: -self.pan.x / zoom,
            y: -self.pan.y / zoom,
            w: area.size.width / zoom,
            h: area.size.height / zoom,
        }
    }

    fn hold(&mut self, index: usize, at: Point) {
        let (frame, zoom) = (self.frames[index], self.zoom());
        self.selected = Some(index);
        self.drag = Some(Drag::Table {
            index,
            hold: point(at.x / zoom - frame.x, at.y / zoom - frame.y),
            moved: false,
        });
    }

    /// The pointer moved with the button down; returns whether anything did.
    fn drag_to(&mut self, at: Point) -> bool {
        let zoom = self.zoom();
        match &mut self.drag {
            None => false,
            Some(Drag::Pan { from, moved }) => {
                let pan = point(at.x + from.x, at.y + from.y);
                let far = (pan.x - self.pan.x).abs() + (pan.y - self.pan.y).abs();
                // A click is not steady.
                if !*moved && far < higanbana_gpui::DRAG_THRESHOLD {
                    return false;
                }
                *moved = true;
                self.pan = pan;
                true
            }
            Some(Drag::Table { index, hold, moved }) => {
                let (x, y) = (at.x / zoom - hold.x, at.y / zoom - hold.y);
                let frame = &mut self.frames[*index];
                let far = (x - frame.x).abs() + (y - frame.y).abs();
                if !*moved && far * zoom < higanbana_gpui::DRAG_THRESHOLD {
                    return false;
                }
                *moved = true;
                (frame.x, frame.y) = (x.round(), y.round());
                let index = *index;
                self.moved.insert(index);
                self.placed += 1;
                // The other links make way once it is let go.
                for (at, relation) in self.model.relations.iter().enumerate() {
                    let linked = relation.from == index || relation.to == index;
                    if linked && self.shown[relation.from] && self.shown[relation.to] {
                        self.routes[at] =
                            (self.model).route(relation, &self.frames, &self.shown, self.detail);
                    }
                }
                true
            }
        }
    }

    fn wheel(&mut self, event: &WheelEvent) {
        let (delta, mods) = (event.delta, event.mods);
        if mods.shift || delta.x != 0.0 {
            let across = if mods.shift {
                delta.x + delta.y
            } else {
                delta.x
            };
            self.pan.x += across * SCROLL;
        }
        if !mods.shift && delta.y != 0.0 {
            self.zoom_by(delta.y * NOTCH, event.local);
        }
    }

    /// Returns whether the key does something here.
    fn key(&mut self, event: &KeyEvent) -> bool {
        if event.mods.ctrl || event.mods.alt || event.mods.meta {
            return false;
        }
        match event.key {
            Key::Char('+' | '=') => self.zoom_middle(PRESS),
            Key::Char('-') => self.zoom_middle(-PRESS),
            Key::Char('0') => self.fit = true,
            Key::Left => self.pan.x += SCROLL,
            Key::Right => self.pan.x -= SCROLL,
            Key::Up => self.pan.y += SCROLL,
            Key::Down => self.pan.y -= SCROLL,
            Key::Escape if self.selected.is_some() => self.selected = None,
            _ => return false,
        }
        true
    }
}

/// Moves tables back where the user put them, at their new size.
fn put_back(frames: &mut [Frame], kept: Vec<(usize, Frame)>) -> HashSet<usize> {
    kept.into_iter()
        .filter_map(|(at, frame)| {
            let own = frames.get_mut(at)?;
            (own.x, own.y) = (frame.x, frame.y);
            Some(at)
        })
        .collect()
}

// ---- reading ----------------------------------------------------------

impl Shell {
    fn diagram(&self, tab: u64) -> Option<&Diagram> {
        self.tab(tab)?.diagram.as_deref()
    }

    fn diagram_mut(&mut self, tab: u64) -> Option<&mut Diagram> {
        self.tab_mut(tab)?.diagram.as_deref_mut()
    }

    /// Opens the diagram of `schemas`, or brings the one open forward.
    pub(super) fn open_diagram(&mut self, id: ConnectionId, schemas: Vec<String>) {
        if !self.link(id).is_online() {
            self.when_connected(id, move |shell| shell.open_diagram(id, schemas));
            return;
        }
        let open = self.tabs.iter().find(|tab| {
            let same = |diagram: &Diagram| diagram.origin.is_none() && diagram.schemas == schemas;
            tab.connection == Some(id) && tab.diagram.as_deref().is_some_and(same)
        });
        if let Some(tab) = open.map(|tab| tab.id) {
            self.doc_tabs.select(tab);
            self.resync_tabs();
            return;
        }
        let title = match &schemas[..] {
            [schema] => format!("{schema} · diagram"),
            _ => format!("{} · diagram", self.name(id)),
        };
        let tab = self.open_tab(Some(id), "");
        self.focus_editor = false;
        if let Some(tab) = self.tab_mut(tab) {
            tab.title = title;
            tab.diagram = Some(Box::new(Diagram::new(schemas, None)));
        }
        self.follow_diagrams();
    }

    /// Opens a table's tab on its diagram: the table and the ones next to it.
    pub(super) fn open_table_diagram(&mut self, id: ConnectionId, schema: &str, table: &str) {
        let tab = self.table_tab(id, schema, table, None);
        self.show_table(tab, TableView::Diagram);
    }

    /// Makes the diagram of a table's tab, the first time it shows.
    pub(super) fn draw_table(&mut self, tab_id: u64) {
        let Some(tab) = self.tab_mut(tab_id).filter(|tab| tab.diagram.is_none()) else {
            return;
        };
        let (Some(id), Some(view)) = (tab.connection, &tab.reading.view) else {
            return;
        };
        let origin = Some(view.relation.clone());
        tab.diagram = Some(Box::new(Diagram::new(vec![view.schema.clone()], origin)));
        if self.link(id).is_online() {
            self.follow_diagrams();
        } else {
            self.connect(id);
        }
    }

    /// The diagram of a database: every schema the tree shows, but the ones
    /// the server keeps for itself.
    pub(super) fn open_database_diagram(&mut self, id: ConnectionId) {
        let Some(Loadable::Ready(all)) = self.explorer.schemas.get(&id) else {
            self.info("The schemas are still loading.");
            return;
        };
        let picked = self
            .explorer
            .schema_scope(id)
            .and_then(|scope| self.explorer.schema_filters.get(&scope));
        let schemas: Vec<String> = all
            .iter()
            .filter(|name| match picked {
                Some(picked) => picked.contains(*name),
                None => !is_system_name(name),
            })
            .cloned()
            .collect();
        if schemas.is_empty() {
            self.info("This database has no schemas to draw");
            return;
        }
        self.open_diagram(id, schemas);
    }

    /// Reads the catalog again, and draws the diagram anew.
    pub(super) fn reload_diagram(&mut self, tab: u64) {
        let Some(id) = self.tab(tab).and_then(|tab| tab.connection) else {
            return;
        };
        let Some(diagram) = self.diagram_mut(tab) else {
            return;
        };
        if diagram.reading {
            return;
        }
        diagram.reading = true;
        diagram.error = None;
        diagram.asked.clear();
        let schemas = diagram.schemas.clone();
        if !self.link(id).is_online() {
            self.connect(id);
            return;
        }
        for schema in schemas {
            self.explorer
                .columns
                .retain(|(owner, of, _), _| *owner != id || *of != schema);
            self.explorer.foreign_keys.remove(&(id, schema.clone()));
            self.load_objects(id, schema);
        }
        self.follow_diagrams();
    }

    /// Goes on with the diagrams being read: asks for what is missing, and
    /// draws those that have it all.
    pub(super) fn follow_diagrams(&mut self) {
        let reading: Vec<(u64, ConnectionId)> = self
            .tabs
            .iter()
            .filter(|tab| tab.diagram.as_ref().is_some_and(|diagram| diagram.reading))
            .filter_map(|tab| Some((tab.id, tab.connection?)))
            .collect();
        for (tab, id) in reading {
            self.follow_diagram(tab, id);
        }
    }

    fn follow_diagram(&mut self, tab: u64, id: ConnectionId) {
        let failed = match self.link(id) {
            Link::Online(_) => None,
            Link::Connecting => return,
            Link::Failed(error) => Some(error.clone()),
            Link::Offline => Some("Not connected".to_owned()),
        };
        let family = self.family(id);
        let Some(diagram) = self.diagram(tab) else {
            return;
        };
        if let Some(error) = failed {
            self.diagram_failed(tab, error);
            return;
        }
        let (mut needs, mut ask, mut ready) = (Vec::new(), Vec::new(), true);
        for schema in &diagram.schemas {
            let key = (id, schema.clone());
            let objects = match self.explorer.objects.get(&key) {
                Some(Loadable::Ready(objects)) => objects,
                Some(Loadable::Failed(error)) => {
                    let error = error.clone();
                    self.diagram_failed(tab, error);
                    return;
                }
                found => {
                    ready = false;
                    if found.is_none() {
                        needs.push(Need::Objects(schema.clone()));
                    }
                    continue;
                }
            };
            match self.explorer.foreign_keys.get(&key) {
                Some(Loadable::Ready(_) | Loadable::Failed(_)) => {}
                found => {
                    ready = false;
                    if found.is_none() {
                        needs.push(Need::ForeignKeys(schema.clone()));
                    }
                }
            }
            if diagram.pending.contains(schema) {
                ready = false;
                continue;
            }
            let missing: Vec<&str> = objects
                .iter()
                .filter(|object| drawn(object.kind))
                .map(|object| object.name.as_str())
                .filter(|name| {
                    let key = (id, schema.clone(), (*name).to_owned());
                    !matches!(
                        self.explorer.columns.get(&key),
                        Some(Loadable::Ready(_) | Loadable::Failed(_))
                    )
                })
                .collect();
            if missing.is_empty() {
                continue;
            }
            ready = false;
            match columns_sql(family, schema, None) {
                Some(sql) if !diagram.asked.contains(schema) => ask.push((schema.clone(), sql)),
                // One by one, when they cannot be read at once.
                _ => needs.extend(
                    (missing.into_iter())
                        .map(|name| Need::Columns(schema.clone(), name.to_owned())),
                ),
            }
        }
        self.load_needs(id, needs);
        for (schema, sql) in ask {
            if let Some(diagram) = self.diagram_mut(tab) {
                diagram.asked.insert(schema.clone());
            }
            self.ask_columns(tab, id, schema, sql);
        }
        if ready {
            self.draw_diagram(tab, id);
        }
    }

    fn ask_columns(&mut self, tab: u64, connection: ConnectionId, schema: String, sql: String) {
        if let Some(diagram) = self.diagram_mut(tab) {
            diagram.pending.insert(schema.clone());
        }
        let request = self.services.backend.execute(connection, sql, REREAD);
        self.diagram_requests.insert(
            request,
            Asked {
                tab,
                connection,
                schema,
            },
        );
    }

    /// The columns of a schema, or as many as the server's limit let
    /// through. When they could not be read, `follow_diagram` asks for each
    /// table's.
    pub(super) fn diagram_columns_read(
        &mut self,
        asked: Asked,
        result: violet_core::Result<QueryOutput>,
    ) {
        let Asked {
            tab,
            connection,
            schema,
        } = asked;
        if let Some(diagram) = self.diagram_mut(tab) {
            diagram.pending.remove(&schema);
        }
        // Disconnected meanwhile: what is loaded was forgotten.
        if !self.link(connection).is_online() {
            return;
        }
        let output = match result {
            Ok(output) => output,
            Err(error) => {
                log::warn!("diagram: the columns of a schema could not be read at once: {error}");
                return;
            }
        };
        let Some(set) = output.sets.iter().find(|set| set.has_rows()) else {
            return;
        };
        let (tables, next) = columns_read(set);
        for (table, columns) in tables {
            self.explorer.columns.insert(
                (connection, schema.clone(), table),
                Loadable::Ready(Arc::from(columns)),
            );
        }
        let family = self.family(connection);
        if let Some(sql) = next.and_then(|next| columns_sql(family, &schema, Some(&next)))
            && self.diagram(tab).is_some()
        {
            self.ask_columns(tab, connection, schema, sql);
        }
    }

    /// Whether the diagram in front was read, for a screenshot.
    #[cfg(debug_assertions)]
    pub(super) fn diagram_ready(&self) -> bool {
        let tab = self.tabs.get(self.active);
        tab.and_then(|tab| tab.diagram.as_ref())
            .is_some_and(|diagram| !diagram.reading)
    }

    fn diagram_failed(&mut self, tab: u64, error: String) {
        if let Some(diagram) = self.diagram_mut(tab) {
            diagram.reading = false;
            diagram.error = Some(error);
        }
    }

    /// Everything is loaded: makes the diagram.
    fn draw_diagram(&mut self, tab: u64, id: ConnectionId) {
        let Some(diagram) = self.diagram(tab) else {
            return;
        };
        let (mut sources, mut keys) = (Vec::new(), Vec::new());
        let mut unlinked = None;
        for schema in &diagram.schemas {
            if let Some(Loadable::Ready(objects)) = self.explorer.objects.get(&(id, schema.clone()))
            {
                for object in objects.iter().filter(|object| drawn(object.kind)) {
                    let key = (id, schema.clone(), object.name.clone());
                    let columns = match self.explorer.columns.get(&key) {
                        Some(Loadable::Ready(columns)) => &columns[..],
                        _ => &[],
                    };
                    sources.push(Source {
                        schema,
                        name: &object.name,
                        columns,
                    });
                }
            }
            match self.explorer.foreign_keys.get(&(id, schema.clone())) {
                Some(Loadable::Ready(found)) => keys.extend(found.iter()),
                Some(Loadable::Failed(error)) => unlinked = Some(error.clone()),
                _ => {}
            }
        }
        let model = Model::build(sources, keys);
        if let Some(diagram) = self.diagram_mut(tab) {
            diagram.reading = false;
            diagram.show(model);
        }
        if let Some(error) = unlinked {
            self.toasts
                .push(error_toast("The foreign keys could not be read", error));
        }
    }

    // ---- saving -------------------------------------------------------

    /// Asks where to save the picture, and saves it: the whole diagram as
    /// SVG, or what the canvas shows as PNG.
    fn save_diagram(&mut self, tab: u64, whole: bool, cx: &mut EventCx) {
        let Some(title) = self.tab(tab).map(|tab| tab.title.clone()) else {
            return;
        };
        let (label, extension) = if whole {
            ("SVG", "svg")
        } else {
            ("PNG", "png")
        };
        let mut picker = rfd::AsyncFileDialog::new()
            .set_title(format!("Save the diagram as {label}"))
            .add_filter(label, &[extension])
            .set_file_name(format!("{}.{extension}", file_stem(&title)));
        let last = PathBuf::from(&self.settings.export_folder);
        if !self.settings.export_folder.is_empty() && last.is_dir() {
            picker = picker.set_directory(last);
        }
        let reply = cx.responder(move |shell: &mut Self, picked: Option<PathBuf>, cx| {
            let Some(mut path) = picked else { return };
            if path.extension().is_none() {
                path.set_extension(extension);
            }
            if let Some(folder) = path.parent().and_then(Path::to_str) {
                folder.clone_into(&mut shell.settings.export_folder);
                shell.save_settings();
            }
            if whole {
                shell.write_svg(tab, path, cx);
            } else {
                shell.write_png(tab, path, cx);
            }
            cx.notify();
        });
        answer_picker(picker.save_file(), reply);
    }

    pub(super) fn diagram_svg(&self, tab: u64, theme: &Theme) -> Option<String> {
        let diagram = self.diagram(tab)?;
        let hex = |color: Color| {
            let [r, g, b] = color.to_rgb8();
            format!("#{r:02x}{g:02x}{b:02x}")
        };
        let palette = diagram::Palette {
            background: hex(theme.background),
            card: hex(theme.card),
            head: hex(theme.secondary),
            border: hex(theme.border),
            text: hex(theme.foreground),
            muted: hex(theme.muted_foreground),
            link: hex(theme::dim(theme)),
            key: hex(theme.warning),
        };
        Some(diagram::svg(
            &diagram.model,
            &diagram.frames,
            &diagram.shown,
            diagram.detail,
            &palette,
        ))
    }

    fn write_svg(&mut self, tab: u64, path: PathBuf, cx: &mut EventCx) {
        let theme = self.theme_now(cx);
        let Some(picture) = self.diagram_svg(tab, &theme) else {
            return;
        };
        cx.spawn(
            move || std::fs::write(path, picture).map_err(|error| error.to_string()),
            |shell: &mut Self, saved, cx| shell.diagram_saved(saved, cx),
        );
    }

    fn write_png(&mut self, tab: u64, path: PathBuf, cx: &mut EventCx) {
        cx.capture_frame(move |shell: &mut Self, image, cx| {
            let Some(diagram) = shell.diagram(tab) else {
                return;
            };
            let area = diagram.area.map(|area| area.scale(diagram.scale));
            let image = image.map_err(|error| error.to_string());
            cx.spawn(
                move || {
                    let area = area.ok_or("the diagram is not on show")?;
                    save_part(&image?, area, &path)
                },
                |shell: &mut Self, saved, cx| shell.diagram_saved(saved, cx),
            );
        });
    }

    fn diagram_saved(&mut self, saved: Result<(), String>, cx: &mut EventCx) {
        match saved {
            Ok(()) => {
                self.toasts.push_success("Diagram saved");
            }
            Err(error) => {
                self.toasts
                    .push(error_toast("The diagram could not be saved", error));
            }
        }
        cx.notify();
    }

    fn theme_now(&self, cx: &EventCx) -> Theme {
        use crate::settings::ThemeChoice;
        match self.settings.theme {
            ThemeChoice::System if !cx.system_dark() => theme::light(),
            choice => theme::for_choice(choice),
        }
    }
}

/// Writes the part `area` of `image`, in pixels, as PNG.
fn save_part(image: &FrameImage, area: Rect, path: &Path) -> Result<(), String> {
    let whole = image::RgbaImage::from_raw(image.width(), image.height(), image.rgba().to_vec())
        .ok_or("the picture is incomplete")?;
    cut(whole, area)
        .save_with_format(path, image::ImageFormat::Png)
        .map_err(|error| error.to_string())
}

fn cut(whole: image::RgbaImage, area: Rect) -> image::RgbaImage {
    let (x, y) = (area.origin.x.max(0.0) as u32, area.origin.y.max(0.0) as u32);
    let (width, height) = (area.size.width as u32, area.size.height as u32);
    // What goes past its edges is left out.
    image::imageops::crop_imm(&whole, x, y, width, height).to_image()
}

// ---- view -------------------------------------------------------------

/// How a table stands to the one picked.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Look {
    Plain,
    Picked,
    Near,
    Faded,
}

impl Shell {
    pub(super) fn diagram_area(&self, cx: &mut RenderCx<'_, Self>, tab: &Tab) -> Element<Self> {
        let Some(diagram) = tab.diagram.as_deref() else {
            return div().flex_1();
        };
        let mut body = div().flex_1().min_h(0.0).min_w(0.0);
        if diagram.list && !diagram.model.tables.is_empty() {
            body = body.child(self.diagram_list(cx, tab.id, diagram));
        }
        div()
            .flex_1()
            .flex_col()
            .min_w(0.0)
            .min_h(0.0)
            .child(self.diagram_bar(cx, tab.id, diagram))
            .child(body.child(self.diagram_canvas(cx, tab, diagram)))
    }

    /// A button of the bar that changes the diagram.
    fn diagram_act(
        &self,
        cx: &mut RenderCx<'_, Self>,
        tab: u64,
        named: (&'static str, &'static str, &'static str),
        act: impl Fn(&mut Diagram) + 'static,
    ) -> Element<Self> {
        self.act(cx, named, false, move |shell, _| {
            if let Some(diagram) = shell.diagram_mut(tab) {
                act(diagram);
            }
        })
    }

    fn diagram_bar(
        &self,
        cx: &mut RenderCx<'_, Self>,
        tab: u64,
        diagram: &Diagram,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        let muted = |label: String| {
            text(label)
                .text_size(12.0)
                .text_color(theme.muted_foreground)
                .whitespace_nowrap()
        };
        // What the tables amount to gives way first when there is little room.
        let width = cx
            .bounds("er-bar")
            .map_or(f32::INFINITY, |bounds| bounds.size.width);
        let (whole, around) = COUNTED;
        let counted = width
            >= if diagram.focus.is_some() {
                around
            } else {
                whole
            };
        let narrow = diagram.focus.is_some() && width < NARROW;
        let mut bar = div()
            .id("er-bar")
            .track_bounds()
            .h(46.0)
            .px(12.0)
            .gap(6.0)
            .items_center()
            .flex_shrink_0()
            .overflow_hidden()
            .children(
                self.tab(tab)
                    .and_then(|tab| self.table_switch(cx, tab, narrow)),
            )
            .child(self.diagram_act(
                cx,
                tab,
                ("er-list", "list", "Choose the tables"),
                |diagram| {
                    diagram.list = !diagram.list;
                },
            ));
        let on = diagram.shown.iter().filter(|shown| **shown).count();
        let all = diagram.shown.len();
        let links = (diagram.model.relations.iter())
            .filter(|key| diagram.shown[key.from] && diagram.shown[key.to])
            .count();
        let tables = if on == all {
            thousands(all)
        } else {
            format!("{} of {}", thousands(on), thousands(all))
        };
        if counted {
            bar = bar.child(muted(format!(
                "{tables} tables · {} keys",
                thousands(links)
            )));
        }
        if diagram.reading {
            bar = bar.child(Spinner::new("er-reading").render(cx));
        }
        if let Some((table, depth)) = diagram.focus {
            let name = &diagram.model.tables[table].title;
            if counted {
                bar = bar.child(muted(format!("· Around {name}")));
            }
            bar = bar
                .child(
                    SegmentedControl::new("er-depth", depth.clamp(1, 3) - 1)
                        .items(["1", "2", "3"])
                        .on_change(move |shell: &mut Self, index, cx| {
                            if let Some(diagram) = shell.diagram_mut(tab) {
                                diagram.set_focus(Some((table, index + 1)));
                            }
                            cx.notify();
                        })
                        .render(cx),
                )
                .child(
                    Button::new("er-all", if narrow { "All" } else { "Show all" })
                        .variant(Variant::Ghost)
                        .size(ComponentSize::Sm)
                        .on_click(move |shell: &mut Self, _, cx| {
                            if let Some(diagram) = shell.diagram_mut(tab) {
                                diagram.set_focus(None);
                            }
                            cx.notify();
                        })
                        .render(cx),
                );
        }
        let detail = Detail::ALL
            .iter()
            .position(|(_, detail)| *detail == diagram.detail)
            .unwrap_or(0);
        let detail = SegmentedControl::new("er-detail", detail)
            .items(Detail::ALL.map(|(label, _)| label))
            .on_change(move |shell: &mut Self, index, cx| {
                if let Some(diagram) = shell.diagram_mut(tab) {
                    diagram.set_detail(Detail::ALL[index].1);
                }
                cx.notify();
            })
            .render(cx);
        let export = DropdownMenu::new(
            "er-export",
            &self.diagram_export,
            |shell: &mut Self| &mut shell.diagram_export,
            div()
                .size(28.0)
                .items_center()
                .justify_center()
                .child(icon("download").size(15.0)),
        )
        .items(save_items(tab))
        .render(cx);
        let export = self.tip(cx, "er-export-tip", "Save as an image…", export);
        let mut bar = bar.child(div().flex_1()).child(detail);
        if !narrow {
            bar = bar
                .child(
                    self.diagram_act(cx, tab, ("er-out", "zoom-out", "Zoom out (-)"), |d| {
                        d.zoom_middle(-PRESS);
                    }),
                )
                .child(
                    div()
                        .w(38.0)
                        .justify_center()
                        .child(muted(format!("{:.0}%", diagram.zoom() * 100.0))),
                )
                .child(
                    self.diagram_act(cx, tab, ("er-in", "zoom-in", "Zoom in (+)"), |d| {
                        d.zoom_middle(PRESS);
                    }),
                )
                .child(self.diagram_act(
                    cx,
                    tab,
                    ("er-arrange", "layout-grid", "Arrange the tables again"),
                    |d| {
                        d.arrange();
                        d.fit = true;
                    },
                ));
        }
        bar.child(
            self.diagram_act(cx, tab, ("er-fit", "maximize", "Fit it all (0)"), |d| {
                d.fit = true;
            }),
        )
        .child(self.act(
            cx,
            ("er-reload", "refresh-cw", "Read the catalog again"),
            diagram.reading,
            move |shell, _| shell.reload_diagram(tab),
        ))
        .child(export)
    }

    /// The tables, each to show or hide.
    fn diagram_list(
        &self,
        cx: &mut RenderCx<'_, Self>,
        tab: u64,
        diagram: &Diagram,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        let filter = Input::new(("er-filter", tab as usize), &diagram.filter, {
            move |shell: &mut Self| match shell.tabs.iter_mut().find(|t| t.id == tab) {
                Some(Tab {
                    diagram: Some(diagram),
                    ..
                }) => &mut diagram.filter,
                _ => &mut shell.spare_text,
            }
        })
        .placeholder("Filter tables")
        .on_change(|_: &mut Self, _, cx| cx.notify())
        .render(cx);
        let quick = |id, label: &'static str, act: fn(&mut Diagram)| {
            Button::new(id, label)
                .variant(Variant::Ghost)
                .size(ComponentSize::Sm)
                .on_click(move |shell: &mut Self, _, cx| {
                    if let Some(diagram) = shell.diagram_mut(tab) {
                        act(diagram);
                    }
                    cx.notify();
                })
        };
        let buttons = div()
            .gap(4.0)
            .child(quick("er-show", "Show", |d| d.hide(d.listed(), false)).render(cx))
            .child(quick("er-hide", "Hide", |d| d.hide(d.listed(), true)).render(cx))
            .child(
                quick("er-only", "Only these", |d| {
                    d.hide(0..d.hidden.len(), true);
                    d.hide(d.listed(), false);
                    d.arrange();
                    d.fit = true;
                })
                .render(cx),
            );
        let listed = diagram.listed();
        let hover = theme.list_hover;
        let rows = VirtualList::uniform(("er-tables", tab as usize), listed.len(), LISTED).render(
            cx,
            |row, cx| {
                let table = listed[row];
                let check = Checkbox::new(("er-table", table), !diagram.hidden[table])
                    .on_change(move |shell: &mut Self, on, cx| {
                        if let Some(diagram) = shell.diagram_mut(tab) {
                            diagram.hide([table], !on);
                        }
                        cx.notify();
                    })
                    .render(cx);
                let color = if diagram.shown[table] {
                    theme.foreground
                } else {
                    theme.muted_foreground
                };
                div()
                    .h(LISTED)
                    .px(6.0)
                    .gap(8.0)
                    .items_center()
                    .rounded(5.0)
                    .hover(move |s| s.bg(hover))
                    .child(check)
                    .child(
                        div()
                            .id(("er-go", table))
                            .flex_1()
                            .min_w(0.0)
                            .cursor_pointer()
                            .on_click(move |shell: &mut Self, _, cx| {
                                if let Some(diagram) = shell.diagram_mut(tab) {
                                    diagram.reveal(table);
                                }
                                cx.notify();
                            })
                            .child(
                                text(diagram.model.tables[table].title.clone())
                                    .text_size(12.5)
                                    .text_color(color)
                                    .line_clamp(1),
                            ),
                    )
            },
        );
        div()
            .w(240.0)
            .flex_shrink_0()
            .flex_col()
            .gap(8.0)
            .p(8.0)
            .bg(theme.sidebar)
            .child(filter)
            .child(buttons)
            .child(div().flex_1().min_h(0.0).child(rows))
    }

    fn diagram_canvas(
        &self,
        cx: &mut RenderCx<'_, Self>,
        tab: &Tab,
        diagram: &Diagram,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        if let Some(error) = &diagram.error {
            return message(
                &format!("The diagram could not be read: {error}"),
                theme.destructive,
            );
        }
        if diagram.revision == 0 {
            return div()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(10.0)
                .child(Spinner::new("er-first").size(16.0).render(cx))
                .child(text("Reading the catalog…").text_color(theme.muted_foreground))
                .appear("er-reading-in");
        }
        if diagram.model.tables.is_empty() {
            return message("There are no tables to draw here.", theme.muted_foreground);
        }
        let id = tab.id;
        let key = ("er-canvas", id as usize);
        let zoom = diagram.zoom();
        let known = cx.bounds(key);
        // The canvas learns its size from the frame before, and says so to
        // the diagram once this one is drawn.
        let scale = cx.scale();
        if known.is_none() || known != diagram.area || diagram.fit || scale != diagram.scale {
            cx.defer(move |shell: &mut Self, cx| {
                if let Some(diagram) = shell.diagram_mut(id) {
                    (diagram.area, diagram.scale) = (known, scale);
                    if let Some(area) = known.filter(|_| std::mem::take(&mut diagram.fit)) {
                        diagram.fit_to(area);
                    }
                }
                cx.notify();
            });
        }

        let mut canvas = div()
            .id(key)
            .relative()
            .flex_1()
            .h_full()
            .min_w(0.0)
            .overflow_hidden()
            .track_bounds()
            .focusable()
            .on_mouse_down(move |shell: &mut Self, event, cx| {
                shell.canvas_pressed(id, None, event, cx);
            })
            .on_mouse_move(move |shell: &mut Self, event, cx| shell.canvas_dragged(id, event, cx))
            .on_mouse_up(move |shell: &mut Self, _, cx| shell.canvas_released(id, cx))
            .on_wheel_event(move |shell: &mut Self, event, cx| {
                if let Some(diagram) = shell.diagram_mut(id) {
                    diagram.wheel(event);
                }
                cx.stop_propagation();
                cx.notify();
            })
            .on_key_down(move |shell: &mut Self, event, cx| {
                if shell
                    .diagram_mut(id)
                    .is_some_and(|diagram| diagram.key(event))
                {
                    cx.stop_propagation();
                    cx.notify();
                }
            });
        if matches!(diagram.drag, Some(Drag::Pan { moved: true, .. })) {
            canvas = canvas.cursor(CursorStyle::Move);
        }
        if let Some(grid) = GRID.with(Clone::clone) {
            // Every fourth dot once they would crowd.
            let mut apart = 24.0 * zoom;
            while apart < 14.0 {
                apart *= 4.0;
            }
            let color = theme.muted_foreground.alpha(0.22);
            canvas = canvas.shader(
                &grid,
                params![color, [diagram.pan.x, diagram.pan.y, apart, 0.9]],
            );
        }
        if let Some(area) = known.filter(|_| !diagram.fit) {
            canvas = canvas.child(self.diagram_world(cx, tab, diagram, area));
        }
        let menu = ContextMenu::new("er-menu", &self.diagram_menu, |shell: &mut Self| {
            &mut shell.diagram_menu
        })
        .items_for(|target| self.diagram_items(id, target.key.unwrap_or(CANVAS)))
        .render(cx);
        canvas.child(menu)
    }

    /// The tables and links the canvas shows, in the diagram's own units:
    /// panning and zooming only change the element around them.
    fn diagram_world(
        &self,
        cx: &mut RenderCx<'_, Self>,
        tab: &Tab,
        diagram: &Diagram,
        area: Rect,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        let (zoom, view) = (diagram.zoom(), diagram.view(area));
        let near = diagram
            .selected
            .map(|table| diagram.model.related(table, 1));
        let look = |index: usize| match &near {
            None => Look::Plain,
            Some(_) if diagram.selected == Some(index) => Look::Picked,
            Some(near) if near[index] => Look::Near,
            Some(_) => Look::Faded,
        };
        // An element with no size: its children scale about their origin.
        let mut world = div()
            .absolute()
            .left(0.0)
            .top(0.0)
            .w(0.0)
            .h(0.0)
            .translate(diagram.pan.x.round(), diagram.pan.y.round())
            .scale(zoom);
        // From afar the links would run into each other.
        let plain = theme::dim(&theme).alpha((zoom / 0.4).clamp(0.2, 1.0));
        let paint = |relation: &Relation| {
            let own = (diagram.selected)
                .is_some_and(|table| relation.from == table || relation.to == table);
            match (own, diagram.selected) {
                (true, _) => (theme.primary, 2.0),
                (false, Some(_)) => (plain.fade(0.3), 1.4),
                (false, None) => (plain, 1.4),
            }
        };
        if zoom < MAP {
            let deps = (
                (tab.id, diagram.revision, diagram.placed),
                diagram.selected,
                zoom.to_bits(),
            );
            let id = tab.id;
            return world.child(cx.memo("er-map", deps, |_| {
                map(id, diagram, zoom, look, paint, &theme)
            }));
        }
        if let Some(shader) = LINK.with(Clone::clone) {
            let mut over = Vec::new();
            // Light runs from each key to what it points at, for a moment.
            let now = cx.now();
            let since = diagram.selected.map(|table| match diagram.lit.get() {
                Some((lit, since)) if lit == table => (table, since),
                _ => (table, now),
            });
            diagram.lit.set(since);
            let left = since.map_or(Duration::ZERO, |(_, since)| {
                FLOW.saturating_sub(now.saturating_duration_since(since))
            });
            let flows = !left.is_zero() && !cx.reduce_motion();
            if flows {
                cx.request_redraw_in(left);
            }
            let flowing = shader.clone().animated(flows);
            for (relation, route) in diagram.model.relations.iter().zip(&diagram.routes) {
                if !(diagram.shown[relation.from] && diagram.shown[relation.to]) {
                    continue;
                }
                let (color, thickness) = paint(relation);
                let own = color == theme.primary;
                let (shader, flow) = if own && flows {
                    (&flowing, 1.0)
                } else {
                    (&shader, 0.0)
                };
                let look = (color, thickness, flow);
                let Some(link) = link(relation, route, &view, shader, look) else {
                    continue;
                };
                // The links of the table picked go over the others.
                if own {
                    over.push(link);
                } else {
                    world = world.child(link);
                }
            }
            world = world.children(over);
        }
        // The far names' size follows the zoom, up to what fits.
        let far = (zoom < FAR).then_some(11.0 / zoom);
        let mut picked = None;
        for (index, frame) in diagram.frames.iter().enumerate() {
            if !diagram.shown[index] || !frame.touches(&view) {
                continue;
            }
            let look = look(index);
            let deps = (
                (tab.id, diagram.revision, index),
                diagram.detail,
                look,
                far.map(f32::to_bits),
            );
            let table = &diagram.model.tables[index];
            // Kept as laid out: only what surrounds them moves.
            let card = cx.memo(("er-card", index), deps, |_| {
                card(table, frame, diagram.detail, look, far, &theme)
            });
            let placed = placed(tab.id, index, frame).child(card);
            if look == Look::Picked {
                picked = Some(placed);
            } else {
                world = world.child(placed);
            }
        }
        world.children(picked)
    }

    // ---- what the mouse does ------------------------------------------

    fn canvas_pressed(
        &mut self,
        tab: u64,
        table: Option<usize>,
        event: &PointerEvent,
        cx: &mut EventCx,
    ) {
        let Some(diagram) = self.diagram_mut(tab) else {
            return;
        };
        let origin = diagram.area.map(|area| area.origin).unwrap_or_default();
        let at = point(event.position.x - origin.x, event.position.y - origin.y);
        if table.is_some_and(|table| table >= diagram.frames.len()) {
            return;
        }
        match (event.button, table) {
            (MouseButton::Left, Some(table)) => diagram.hold(table, at),
            (MouseButton::Left | MouseButton::Middle, _) => {
                diagram.drag = Some(Drag::Pan {
                    from: point(diagram.pan.x - at.x, diagram.pan.y - at.y),
                    moved: false,
                });
            }
            (MouseButton::Right, _) => {
                if table.is_some() {
                    diagram.selected = table;
                }
                let key = table.map_or(CANVAS, |table| table as u64);
                self.diagram_menu.open_for(event.position, key);
            }
            _ => return,
        }
        cx.notify();
    }

    fn canvas_dragged(&mut self, tab: u64, event: &PointerEvent, cx: &mut EventCx) {
        let Some(diagram) = self.diagram_mut(tab) else {
            return;
        };
        if !event.pressed || diagram.drag.is_none() {
            return;
        }
        let origin = diagram.area.map(|area| area.origin).unwrap_or_default();
        let at = point(event.position.x - origin.x, event.position.y - origin.y);
        if diagram.drag_to(at) {
            cx.notify();
        }
    }

    fn canvas_released(&mut self, tab: u64, cx: &mut EventCx) {
        let Some(diagram) = self.diagram_mut(tab) else {
            return;
        };
        match diagram.drag.take() {
            // A click on nothing picks nothing.
            Some(Drag::Pan { moved: false, .. }) => diagram.selected = None,
            Some(Drag::Table { moved: true, .. }) => diagram.reroute(),
            _ => {}
        }
        cx.notify();
    }

    /// Opens the rows of a table of the diagram.
    fn browse_drawn(&mut self, tab: u64, table: usize) {
        let connection = self.tab(tab).and_then(|tab| tab.connection);
        let name = self.diagram(tab).and_then(|diagram| diagram.name(table));
        if let (Some(connection), Some((schema, name))) = (connection, name) {
            self.open_data(connection, &schema, &name, None);
        }
    }

    fn diagram_items(&self, tab: u64, key: u64) -> Vec<MenuItem<Self>> {
        let act = |label: &'static str, icon, act: fn(&mut Diagram, usize), table| {
            MenuItem::action(label, move |shell: &mut Self, cx| {
                if let Some(diagram) = shell.diagram_mut(tab) {
                    act(diagram, table);
                }
                cx.notify();
            })
            .icon(icon)
        };
        let table = usize::try_from(key).unwrap_or(usize::MAX);
        let Some(name) = self.diagram(tab).and_then(|diagram| diagram.name(table)) else {
            let mut items = vec![
                act("Fit it all", "maximize", |d, _| d.fit = true, 0),
                act(
                    "Arrange again",
                    "layout-grid",
                    |d, _| {
                        d.arrange();
                        d.fit = true;
                    },
                    0,
                ),
                act(
                    "Show every table",
                    "eye",
                    |d, _| {
                        d.hide(0..d.hidden.len(), false);
                        d.set_focus(None);
                    },
                    0,
                ),
                MenuItem::separator(),
            ];
            items.extend(save_items(tab));
            return items;
        };
        vec![
            act(
                "Show only related tables",
                "workflow",
                |d, table| d.set_focus(Some((table, 1))),
                table,
            ),
            act("Hide", "eye-off", |d, table| d.hide([table], true), table),
            MenuItem::separator(),
            MenuItem::action("View data", move |shell: &mut Self, cx| {
                shell.browse_drawn(tab, table);
                cx.notify();
            })
            .icon("rows"),
            MenuItem::action("Copy name", move |shell: &mut Self, cx| {
                shell.copy_text(&name.1, cx);
            })
            .icon("copy"),
        ]
    }
}

fn save_items(tab: u64) -> Vec<MenuItem<Shell>> {
    let save = |label: &'static str, whole| {
        MenuItem::action(label, move |shell: &mut Shell, cx| {
            shell.save_diagram(tab, whole, cx);
        })
        .icon("download")
    };
    vec![
        save("Whole diagram as SVG…", true),
        save("What is on screen as PNG…", false),
    ]
}

/// Where table `index` goes, and what the mouse does with it.
fn placed(tab: u64, index: usize, frame: &Frame) -> Element<Shell> {
    held("er-place", tab, index, frame)
}

fn held(part: &'static str, tab: u64, index: usize, frame: &Frame) -> Element<Shell> {
    div()
        .id((part, index))
        .absolute()
        .left(frame.x)
        .top(frame.y)
        .w(frame.w)
        .h(frame.h)
        .cursor_pointer()
        .on_mouse_down(move |shell: &mut Shell, event, cx| {
            shell.canvas_pressed(tab, Some(index), event, cx);
        })
        .on_mouse_move(move |shell: &mut Shell, event, cx| shell.canvas_dragged(tab, event, cx))
        .on_mouse_up(move |shell: &mut Shell, _, cx| shell.canvas_released(tab, cx))
        .on_double_click(move |shell: &mut Shell, _, cx| {
            shell.browse_drawn(tab, index);
            cx.notify();
        })
}

/// The whole diagram from afar: links as plain lines, then the tables, then
/// the names that can be read. In that order each kind is one drawing for
/// the graphics card, whatever their number.
fn map(
    tab: u64,
    diagram: &Diagram,
    zoom: f32,
    look: impl Fn(usize) -> Look,
    paint: impl Fn(&Relation) -> (Color, f32),
    theme: &Theme,
) -> Element<Shell> {
    let thin = 1.0 / zoom;
    let (mut lines, mut names) = (Vec::new(), Vec::new());
    for (relation, route) in diagram.model.relations.iter().zip(&diagram.routes) {
        let (color, _) = paint(relation);
        for ends in route.points().windows(2) {
            let ((x0, y0), (x1, y1)) = (ends[0], ends[1]);
            let (w, h) = ((x1 - x0).abs(), (y1 - y0).abs());
            if w.max(h) < thin {
                continue;
            }
            let line = div()
                .absolute()
                .left(x0.min(x1) - thin / 2.0)
                .top(y0.min(y1) - thin / 2.0)
                .w(w + thin)
                .h(h + thin)
                .bg(color);
            lines.push((color == theme.primary, line));
        }
    }
    // The links of the table picked go over the others.
    lines.sort_by_key(|(own, _)| *own);
    let mut boxes = Vec::new();
    for (index, frame) in diagram.frames.iter().enumerate() {
        if !diagram.shown[index] {
            continue;
        }
        let table = &diagram.model.tables[index];
        let (look, size) = (look(index), far_size(table, frame, 11.0 / zoom));
        let color = match look {
            Look::Picked => theme.primary,
            Look::Near => theme.secondary.lerp(theme.primary, 0.45),
            Look::Plain => theme.secondary.lerp(theme.primary, 0.12),
            Look::Faded => theme.secondary,
        };
        boxes.push(placed(tab, index, frame).rounded(8.0).bg(color));
        if size * zoom >= LEGIBLE {
            names.push(
                held("er-name", tab, index, frame)
                    .items_center()
                    .justify_center()
                    .child(
                        text(table.title.clone())
                            .text_size(size)
                            .font_weight(600)
                            .whitespace_nowrap(),
                    ),
            );
        }
    }
    div()
        .absolute()
        .left(0.0)
        .top(0.0)
        .w(0.0)
        .h(0.0)
        .children(lines.into_iter().map(|(_, line)| line))
        .children(boxes)
        .children(names)
}

/// The size of a table's name from afar: `wanted`, or what fits it.
fn far_size(table: &Table, frame: &Frame, wanted: f32) -> f32 {
    // About 0.62 of its size a character, and a line in the height.
    let widest = (frame.w - 12.0) / (table.title.chars().count().max(1) as f32 * 0.62);
    wanted.min(widest).min(frame.h * 0.7).max(1.0)
}

/// The link of `relation` along `route`, when `view` reaches it.
fn link(
    relation: &Relation,
    route: &Route,
    view: &Frame,
    shader: &Shader,
    (color, thickness, flow): (Color, f32, f32),
) -> Option<Element<Shell>> {
    let mut frame = route.frame();
    frame.x -= MARKS;
    frame.y -= MARKS;
    frame.w += 2.0 * MARKS;
    frame.h += 2.0 * MARKS;
    if !frame.touches(view) {
        return None;
    }
    let flag = |on: bool| if on { 1.0 } else { 0.0 };
    let points = route.points();
    let mut params = params![
        color,
        [points.len() as f32, CORNER, thickness, frame.w],
        [flag(relation.many), flag(relation.optional), 1.0, flow]
    ];
    for (at, (x, y)) in points.iter().enumerate() {
        let pair = &mut params[3 + at / 2];
        pair[at % 2 * 2] = x - frame.x;
        pair[at % 2 * 2 + 1] = y - frame.y;
    }
    Some(
        div()
            .absolute()
            .left(frame.x)
            .top(frame.y)
            .w(frame.w)
            .h(frame.h)
            .shader(shader, params),
    )
}

/// A table: its name over its columns, or the name alone from afar.
fn card(
    table: &Table,
    frame: &Frame,
    detail: Detail,
    look: Look,
    far: Option<f32>,
    theme: &Theme,
) -> Element<Shell> {
    let border = match look {
        Look::Picked => theme.primary,
        Look::Near => theme.primary.alpha(0.55),
        Look::Plain | Look::Faded => theme.border,
    };
    let body = div()
        .size_full()
        .flex_col()
        .rounded(8.0)
        .bg(theme.card)
        .border(if look == Look::Picked { 1.5 } else { 1.0 }, border)
        .opacity(if look == Look::Faded { 0.45 } else { 1.0 });
    let title = text(table.title.clone())
        .text_color(if table.outside {
            theme.muted_foreground
        } else {
            theme.foreground
        })
        .font_weight(600);
    if let Some(size) = far {
        let size = far_size(table, frame, size);
        return body
            .bg(theme.secondary)
            .items_center()
            .justify_center()
            .child(title.text_size(size).whitespace_nowrap());
    }
    // Round where the table is: clipping each one would cost a drawing.
    let below = if table.shown(detail).next().is_some() {
        0.0
    } else {
        7.0
    };
    let top = Corners {
        top_left: 7.0,
        top_right: 7.0,
        bottom_right: below,
        bottom_left: below,
    };
    let head = div()
        .h(HEAD - 1.0)
        .px(9.0)
        .gap(7.0)
        .items_center()
        .flex_shrink_0()
        .rounded_corners(top)
        .bg(theme.secondary)
        .child(
            icon(if table.outside {
                "arrow-up-right"
            } else {
                "table"
            })
            .size(13.0)
            .text_color(theme.link),
        )
        .child(
            div()
                .flex_1()
                .min_w(0.0)
                .child(title.text_size(12.5).line_clamp(1)),
        );
    let mut body = body.child(head);
    for (_, column) in table.shown(detail) {
        let mark = match (column.primary, column.foreign) {
            (true, _) => icon("key").size(11.0).text_color(theme.warning),
            (false, true) => icon("link").size(11.0).text_color(theme.link),
            _ => div().size(11.0),
        };
        body = body.child(
            div()
                .h(ROW)
                .px(9.0)
                .gap(7.0)
                .items_center()
                .flex_shrink_0()
                .child(mark.flex_shrink_0())
                .child(
                    div().flex_1().min_w(0.0).child(
                        text(column.name.clone())
                            .text_size(12.0)
                            .text_color(if column.nullable {
                                theme.muted_foreground
                            } else {
                                theme.foreground
                            })
                            .line_clamp(1),
                    ),
                )
                .child(
                    text(column.data_type.clone())
                        .text_size(11.0)
                        .text_color(theme::dim(theme))
                        .whitespace_nowrap(),
                ),
        );
    }
    body
}

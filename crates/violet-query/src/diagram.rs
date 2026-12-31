//! Entity-relationship diagrams, without drawing them: the tables and
//! foreign keys of some schemas, where each table goes, the way each link
//! takes between two of them, and the picture as SVG.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt::Write as _;

use violet_core::{ColumnInfo, ForeignKey};

/// Heights of a table's header and of a column, and the room under the last.
pub const HEAD: f32 = 30.0;
pub const ROW: f32 = 22.0;
pub const FOOT: f32 = 6.0;
/// The least a link leaves a table by before it turns.
const STUB: f32 = 28.0;
/// Room between columns of tables, for links, and between tables in one.
const GAP_X: f32 = 110.0;
const GAP_Y: f32 = 36.0;
/// Links to different tables turn on different lanes, this far apart.
const LANES: usize = 5;
const LANE: f32 = 8.0;
/// What a link keeps from the tables it goes by, how far past its ends it
/// looks for a way, and how many levels it tries.
const CLEAR: f32 = 4.0;
const REACH: f32 = 400.0;
const TRIES: usize = 16;
/// The corners of a link.
pub const CORNER: f32 = 8.0;
/// Longer types are cut: an enumeration lists all its values.
const TYPE_CHARS: usize = 24;

/// How much of each table shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Detail {
    #[default]
    All,
    /// The columns of primary and foreign keys.
    Keys,
    Names,
}

impl Detail {
    pub const ALL: [(&'static str, Self); 3] = [
        ("All columns", Self::All),
        ("Keys", Self::Keys),
        ("Names", Self::Names),
    ];
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub data_type: String,
    pub primary: bool,
    pub foreign: bool,
    pub nullable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub schema: String,
    pub name: String,
    /// The name as shown: with its schema when there are several.
    pub title: String,
    pub columns: Vec<Column>,
    /// Of a schema the diagram does not cover: only a foreign key names it,
    /// and only the columns of the key are known.
    pub outside: bool,
}

impl Table {
    /// The columns `detail` shows, by position.
    pub fn shown(&self, detail: Detail) -> impl Iterator<Item = (usize, &Column)> {
        self.columns
            .iter()
            .enumerate()
            .filter(move |(_, column)| match detail {
                Detail::All => true,
                Detail::Keys => column.primary || column.foreign,
                Detail::Names => false,
            })
    }

    /// The table's width and height.
    pub fn size(&self, detail: Detail) -> (f32, f32) {
        let mut width = text_width(&self.title, 7.6) + 52.0;
        let mut rows = 0;
        for (_, column) in self.shown(detail) {
            rows += 1;
            let texts = text_width(&column.name, 7.0) + text_width(&column.data_type, 6.4);
            width = width.max(texts + 60.0);
        }
        let foot = if rows > 0 { FOOT } else { 0.0 };
        (
            width.clamp(150.0, 380.0).round(),
            HEAD + rows as f32 * ROW + foot,
        )
    }

    /// How far down a link to `column` meets the table: its row, or the
    /// header when it is not shown.
    fn anchor(&self, column: usize, detail: Detail) -> f32 {
        self.shown(detail)
            .position(|(index, _)| index == column)
            .map_or(HEAD / 2.0, |row| HEAD + (row as f32 + 0.5) * ROW)
    }
}

/// `text`'s width, taking `each` for a character: the layout does not wait
/// for a font to measure.
fn text_width(text: &str, each: f32) -> f32 {
    text.chars().count() as f32 * each
}

/// A foreign key: rows of table `from` point at one of table `to`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relation {
    pub name: String,
    pub from: usize,
    pub to: usize,
    /// The columns, pair by pair, by position in each table.
    pub columns: Vec<(usize, usize)>,
    /// Several rows may point at the same one; not when the key is the
    /// table's primary key too.
    pub many: bool,
    /// A row may point at none.
    pub optional: bool,
}

/// A table as the catalog lists it.
pub struct Source<'a> {
    pub schema: &'a str,
    pub name: &'a str,
    pub columns: &'a [ColumnInfo],
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Model {
    pub tables: Vec<Table>,
    pub relations: Vec<Relation>,
}

impl Model {
    pub fn build<'a>(
        sources: impl IntoIterator<Item = Source<'a>>,
        keys: impl IntoIterator<Item = &'a ForeignKey>,
    ) -> Self {
        let mut building = Building::default();
        for source in sources {
            building.add(&source);
        }
        let mut seen = HashSet::new();
        for key in keys {
            // A key between two schemas is listed with both.
            if seen.insert((&key.schema, &key.table, &key.name)) {
                building.link(key);
            }
        }
        let mut model = building.model;
        let schemas: HashSet<&str> = model.tables.iter().map(|t| t.schema.as_str()).collect();
        if schemas.len() > 1 {
            for table in &mut model.tables {
                table.title = format!("{}.{}", table.schema, table.name);
            }
        }
        model
    }

    pub fn find(&self, schema: &str, name: &str) -> Option<usize> {
        self.tables
            .iter()
            .position(|table| table.schema == schema && table.name == name)
    }

    /// The tables within `depth` foreign keys of `start`, either way.
    pub fn related(&self, start: usize, depth: usize) -> Vec<bool> {
        let mut near = vec![Vec::new(); self.tables.len()];
        for relation in &self.relations {
            near[relation.from].push(relation.to);
            near[relation.to].push(relation.from);
        }
        let mut found = vec![false; self.tables.len()];
        let mut queue = VecDeque::from([(start, 0)]);
        if let Some(first) = found.get_mut(start) {
            *first = true;
        } else {
            return found;
        }
        while let Some((table, far)) = queue.pop_front() {
            if far == depth {
                continue;
            }
            for next in &near[table] {
                if !std::mem::replace(&mut found[*next], true) {
                    queue.push_back((*next, far + 1));
                }
            }
        }
        found
    }

    /// Where the tables of `shown` go; the others stay at the origin.
    pub fn arrange(&self, shown: &[bool], detail: Detail) -> Vec<Frame> {
        let mut frames: Vec<Frame> = self
            .tables
            .iter()
            .map(|table| {
                let (w, h) = table.size(detail);
                Frame {
                    x: 0.0,
                    y: 0.0,
                    w,
                    h,
                }
            })
            .collect();
        let picked: Vec<usize> = (0..self.tables.len()).filter(|at| shown[*at]).collect();
        let mut place = vec![usize::MAX; self.tables.len()];
        for (at, table) in picked.iter().enumerate() {
            place[*table] = at;
        }
        let sizes: Vec<(f32, f32)> = picked
            .iter()
            .map(|at| (frames[*at].w, frames[*at].h))
            .collect();
        let links: Vec<(usize, usize)> = self
            .relations
            .iter()
            .map(|relation| (place[relation.from], place[relation.to]))
            .filter(|(from, to)| *from != usize::MAX && *to != usize::MAX)
            .collect();
        for (table, (x, y)) in picked.into_iter().zip(arrange(&sizes, &links)) {
            frames[table].x = x;
            frames[table].y = y;
        }
        frames
    }

    /// The way each link between tables of `shown` takes.
    pub fn routes(&self, frames: &[Frame], shown: &[bool], detail: Detail) -> Vec<Route> {
        self.relations
            .iter()
            .map(|relation| {
                if shown[relation.from] && shown[relation.to] {
                    self.route(relation, frames, shown, detail)
                } else {
                    Route::default()
                }
            })
            .collect()
    }

    /// The way `relation`'s link takes, around the other tables of `shown`
    /// where it can.
    pub fn route(
        &self,
        relation: &Relation,
        frames: &[Frame],
        shown: &[bool],
        detail: Detail,
    ) -> Route {
        let (from, to) = (&frames[relation.from], &frames[relation.to]);
        let (first, second) = relation.columns.first().copied().unwrap_or_default();
        let ends = Ends {
            from,
            start: from.y + self.tables[relation.from].anchor(first, detail),
            to,
            end: to.y + self.tables[relation.to].anchor(second, detail),
            lane: (relation.to % LANES) as f32 * LANE,
        };
        let between = ends.between();
        let others: Vec<Frame> = (frames.iter().zip(shown).enumerate())
            .filter(|(at, (frame, shown))| {
                **shown && *at != relation.from && *at != relation.to && frame.touches(&between)
            })
            .map(|(_, (frame, _))| *frame)
            .collect();
        ends.route(&others)
    }
}

#[derive(Default)]
struct Building {
    model: Model,
    /// Positions by schema and name, and by both in lower case: SQLite
    /// keeps a key's table as it was typed.
    exact: HashMap<(String, String), usize>,
    lower: HashMap<(String, String), usize>,
}

impl Building {
    fn insert(&mut self, table: Table) -> usize {
        let at = self.model.tables.len();
        let key = (table.schema.clone(), table.name.clone());
        let lower = (key.0.to_lowercase(), key.1.to_lowercase());
        self.lower.entry(lower).or_insert(at);
        self.exact.insert(key, at);
        self.model.tables.push(table);
        at
    }

    fn add(&mut self, source: &Source<'_>) {
        let columns = source
            .columns
            .iter()
            .map(|column| Column {
                name: column.name.clone(),
                data_type: short_type(&column.data_type),
                primary: column.primary_key,
                foreign: false,
                nullable: column.nullable,
            })
            .collect();
        self.insert(Table {
            schema: source.schema.to_owned(),
            name: source.name.to_owned(),
            title: source.name.to_owned(),
            columns,
            outside: false,
        });
    }

    fn table(&mut self, schema: &str, name: &str) -> usize {
        let key = (schema.to_owned(), name.to_owned());
        if let Some(at) = self.exact.get(&key) {
            return *at;
        }
        let lower = (schema.to_lowercase(), name.to_lowercase());
        if let Some(at) = self.lower.get(&lower) {
            return *at;
        }
        self.insert(Table {
            schema: key.0,
            title: key.1.clone(),
            name: key.1,
            columns: Vec::new(),
            outside: true,
        })
    }

    /// The position of a key's column. One that is not listed is added:
    /// its table is not covered, or its columns could not be read.
    fn column(&mut self, table: usize, name: &str) -> usize {
        let columns = &mut self.model.tables[table].columns;
        let found = columns
            .iter()
            .position(|column| column.name == name)
            .or_else(|| {
                columns
                    .iter()
                    .position(|column| column.name.eq_ignore_ascii_case(name))
            });
        found.unwrap_or_else(|| {
            columns.push(Column {
                name: name.to_owned(),
                data_type: String::new(),
                primary: false,
                foreign: false,
                nullable: false,
            });
            columns.len() - 1
        })
    }

    fn link(&mut self, key: &ForeignKey) {
        let from = self.table(&key.schema, &key.table);
        let to = self.table(&key.ref_schema, &key.ref_table);
        let mut columns = Vec::with_capacity(key.columns.len());
        for (own, other) in key.columns.iter().zip(&key.ref_columns) {
            let own = self.column(from, own);
            self.model.tables[from].columns[own].foreign = true;
            columns.push((own, self.column(to, other)));
        }
        let table = &self.model.tables[from];
        let covers = |at: usize| columns.iter().any(|(own, _)| *own == at);
        let mut primary = (0..table.columns.len()).filter(|at| table.columns[*at].primary);
        let one = table.columns.iter().any(|column| column.primary)
            && primary.all(covers)
            && columns.iter().all(|(own, _)| table.columns[*own].primary);
        let optional = columns.iter().any(|(own, _)| table.columns[*own].nullable);
        self.model.relations.push(Relation {
            name: key.name.clone(),
            from,
            to,
            columns,
            many: !one,
            optional,
        });
    }
}

fn short_type(data_type: &str) -> String {
    if data_type.chars().count() <= TYPE_CHARS {
        return data_type.to_owned();
    }
    let mut short: String = data_type.chars().take(TYPE_CHARS - 1).collect();
    short.push('…');
    short
}

/// Where a table is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Frame {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn touches(&self, other: &Self) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    fn around(&self, other: &Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self {
            x,
            y,
            w: self.right().max(other.right()) - x,
            h: self.bottom().max(other.bottom()) - y,
        }
    }

    /// The frame around all of `frames`.
    pub fn bounds(frames: impl IntoIterator<Item = Self>) -> Option<Self> {
        frames.into_iter().reduce(|all, next| all.around(&next))
    }
}

/// A link: the points it goes through, turning a right angle at each.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Route {
    points: [(f32, f32); 6],
    count: usize,
}

impl Route {
    fn through(points: &[(f32, f32)]) -> Self {
        let mut route = Self::default();
        for (slot, point) in route.points.iter_mut().zip(points) {
            *slot = *point;
            route.count += 1;
        }
        route
    }

    /// Two to six points, or none when the link does not show.
    pub fn points(&self) -> &[(f32, f32)] {
        &self.points[..self.count]
    }

    /// Which way the link leaves its first end and its last: -1 or 1.
    fn leaves(&self) -> (f32, f32) {
        match self.points() {
            [start, next, .., last, end] => {
                ((next.0 - start.0).signum(), (last.0 - end.0).signum())
            }
            [start, end] => ((end.0 - start.0).signum(), (start.0 - end.0).signum()),
            _ => (1.0, 1.0),
        }
    }

    /// The frame the link takes, without its ends' marks.
    pub fn frame(&self) -> Frame {
        let points = self.points().iter();
        Frame::bounds(points.map(|(x, y)| Frame {
            x: *x,
            y: *y,
            w: 0.0,
            h: 0.0,
        }))
        .unwrap_or_default()
    }

    /// How many of `tables` the link runs over, counting no further than
    /// `most`.
    fn crosses(&self, tables: &[Frame], most: usize) -> usize {
        self.points()
            .windows(2)
            .flat_map(|ends| {
                let ((x0, y0), (x1, y1)) = (ends[0], ends[1]);
                let run = Frame {
                    x: x0.min(x1) - CLEAR,
                    y: y0.min(y1) - CLEAR,
                    w: (x1 - x0).abs() + 2.0 * CLEAR,
                    h: (y1 - y0).abs() + 2.0 * CLEAR,
                };
                tables.iter().filter(move |table| table.touches(&run))
            })
            .take(most)
            .count()
    }
}

/// The two ends of a link: each table, and how far down the link meets it.
struct Ends<'a> {
    from: &'a Frame,
    start: f32,
    to: &'a Frame,
    end: f32,
    lane: f32,
}

impl Ends<'_> {
    /// Where tables may be in the link's way.
    fn between(&self) -> Frame {
        let mut all = self.from.around(self.to);
        // Around a side, and past the tables above and below.
        all.x -= 2.0 * STUB;
        all.w += 4.0 * STUB;
        all.y -= REACH;
        all.h += 2.0 * REACH;
        all
    }

    fn route(&self, others: &[Frame]) -> Route {
        let (from, to, lane) = (self.from, self.to, self.lane);
        let (y0, y1) = (self.start, self.end);
        let toward = if from.x - to.right() >= 2.0 * STUB {
            -1.0
        } else if to.x - from.right() >= 2.0 * STUB {
            1.0
        } else {
            // One over the other: around the side where they are closer.
            let left = (from.x - to.x).abs() < (from.right() - to.right()).abs();
            let (x0, x1, turn) = if left {
                (from.x, to.x, from.x.min(to.x) - STUB - lane)
            } else {
                let turn = from.right().max(to.right()) + STUB + lane;
                (from.right(), to.right(), turn)
            };
            return Route::through(&[(x0, y0), (turn, y0), (turn, y1), (x1, y1)]);
        };
        let (x0, x1) = if toward > 0.0 {
            (from.right(), to.x)
        } else {
            (from.x, to.right())
        };
        // It turns next to the table it points at, so the links to a table
        // meet there.
        let room = (x1 - x0).abs();
        let near = x1 - toward * (STUB + lane).min(room - STUB);
        let straight = (y1 - y0).abs() < 0.5;
        let one = |turn: f32| Route::through(&[(x0, y0), (turn, y0), (turn, y1), (x1, y1)]);
        let first = if straight {
            Route::through(&[(x0, y0), (x1, y1)])
        } else {
            one(near)
        };
        let mut best = (first.crosses(others, usize::MAX), first);
        let early = x0 + toward * (STUB + lane);
        if best.0 == 0 || (near - early) * toward <= 0.0 {
            return best.1;
        }
        // Something is in the way: turn at the other end, or go by a level
        // between tables, the one that strays least.
        let mut consider = |route: Route| {
            let crossed = route.crosses(others, best.0);
            if crossed < best.0 {
                best = (crossed, route);
            }
            best.0 == 0
        };
        if !straight && consider(one(early)) {
            return best.1;
        }
        let shift = lane / 2.0 - LANE;
        let mut levels: Vec<f32> = others
            .iter()
            .flat_map(|table| [table.y - GAP_Y / 2.0, table.bottom() + GAP_Y / 2.0])
            .map(|level| level + shift)
            .collect();
        let strays = |level: f32| (level - y0).abs() + (level - y1).abs();
        // The few that stray least, out of thousands.
        let by_strays = |a: &f32, b: &f32| strays(*a).total_cmp(&strays(*b));
        if levels.len() > TRIES {
            levels.select_nth_unstable_by(TRIES, by_strays);
            levels.truncate(TRIES);
        }
        levels.sort_unstable_by(by_strays);
        levels.dedup();
        for level in levels {
            let way = [
                (x0, y0),
                (early, y0),
                (early, level),
                (near, level),
                (near, y1),
                (x1, y1),
            ];
            if consider(Route::through(&way)) {
                break;
            }
        }
        best.1
    }
}

// ---- layout -----------------------------------------------------------

/// Where boxes of `sizes` go, linked as `(child, parent)`: each group of
/// linked ones in columns, parents to the left, then the rest in a block.
fn arrange(sizes: &[(f32, f32)], links: &[(usize, usize)]) -> Vec<(f32, f32)> {
    let mut graph = Graph::new(sizes.len(), links);
    let (groups, single) = graph.groups();
    graph.drop_cycles();
    let mut placed = vec![(0.0, 0.0); sizes.len()];

    let area: f32 = sizes.iter().map(|(w, h)| (w + GAP_X) * (h + GAP_Y)).sum();
    let mut target = (area * 1.6).sqrt();
    let mut blocks: Vec<(Vec<usize>, f32, f32)> = groups
        .into_iter()
        .map(|group| {
            let (w, h) = graph.layer(&group, sizes, &mut placed);
            (group, w, h)
        })
        .collect();
    blocks.sort_by(|a, b| b.2.total_cmp(&a.2));
    for (_, w, _) in &blocks {
        target = target.max(*w);
    }

    // Groups side by side, in rows about as wide as the widest.
    let (mut x, mut y, mut tall) = (0.0, 0.0, 0.0f32);
    for (group, w, h) in blocks {
        if x > 0.0 && x + w > target {
            y += tall + 2.0 * GAP_Y;
            (x, tall) = (0.0, 0.0);
        }
        for at in group {
            placed[at].0 += x;
            placed[at].1 += y;
        }
        x += w + GAP_X;
        tall = tall.max(h);
    }
    if tall > 0.0 {
        y += tall + 2.0 * GAP_Y;
    }

    // Tables with no links, each under the shortest column.
    let wide = single.iter().map(|at| sizes[*at].0).fold(0.0, f32::max);
    let step = wide + GAP_Y;
    let columns = ((target / step.max(1.0)) as usize).clamp(1, single.len().max(1));
    let mut ends = vec![y; columns];
    for at in single {
        let shortest = (0..columns)
            .min_by(|a, b| ends[*a].total_cmp(&ends[*b]))
            .unwrap_or(0);
        placed[at] = (shortest as f32 * step, ends[shortest]);
        ends[shortest] += sizes[at].1 + GAP_Y;
    }
    for (x, y) in &mut placed {
        (*x, *y) = (x.round(), y.round());
    }
    placed
}

struct Graph {
    parents: Vec<Vec<usize>>,
    children: Vec<Vec<usize>>,
}

impl Graph {
    fn new(count: usize, links: &[(usize, usize)]) -> Self {
        let mut graph = Self {
            parents: vec![Vec::new(); count],
            children: vec![Vec::new(); count],
        };
        let mut seen = HashSet::with_capacity(links.len());
        for (child, parent) in links.iter().copied() {
            if child != parent && seen.insert((child, parent)) {
                graph.parents[child].push(parent);
                graph.children[parent].push(child);
            }
        }
        graph
    }

    /// The groups of linked nodes, and the nodes with no links.
    fn groups(&self) -> (Vec<Vec<usize>>, Vec<usize>) {
        let (mut groups, mut single) = (Vec::new(), Vec::new());
        let mut seen = vec![false; self.parents.len()];
        for start in 0..seen.len() {
            if std::mem::replace(&mut seen[start], true) {
                continue;
            }
            let mut group = vec![start];
            let mut next = 0;
            while let Some(at) = group.get(next).copied() {
                next += 1;
                for near in self.parents[at].iter().chain(&self.children[at]) {
                    if !std::mem::replace(&mut seen[*near], true) {
                        group.push(*near);
                    }
                }
            }
            if group.len() == 1 {
                single.push(start);
            } else {
                group.sort_unstable();
                groups.push(group);
            }
        }
        (groups, single)
    }

    /// Drops the links that close a cycle, so that ranks are finite.
    fn drop_cycles(&mut self) {
        #[derive(Clone, Copy, PartialEq)]
        enum Seen {
            No,
            Open,
            Done,
        }
        let mut seen = vec![Seen::No; self.parents.len()];
        let mut dropped = Vec::new();
        // An explicit stack: a chain of tables may be thousands long.
        let mut stack: Vec<(usize, usize)> = Vec::new();
        for start in 0..seen.len() {
            if seen[start] != Seen::No {
                continue;
            }
            seen[start] = Seen::Open;
            stack.push((start, 0));
            while let Some((at, next)) = stack.last_mut() {
                let Some(parent) = self.parents[*at].get(*next).copied() else {
                    seen[*at] = Seen::Done;
                    stack.pop();
                    continue;
                };
                *next += 1;
                match seen[parent] {
                    Seen::Open => dropped.push((*at, parent)),
                    Seen::Done => {}
                    Seen::No => {
                        seen[parent] = Seen::Open;
                        stack.push((parent, 0));
                    }
                }
            }
        }
        for (child, parent) in dropped {
            self.parents[child].retain(|at| *at != parent);
            self.children[parent].retain(|at| *at != child);
        }
    }

    /// The column each node of `group` goes in: past all its parents, and a
    /// node without any right before its first child.
    fn ranks(&self, group: &[usize]) -> BTreeMap<i32, Vec<usize>> {
        let mut rank: HashMap<usize, i32> = HashMap::with_capacity(group.len());
        let mut waits: HashMap<usize, usize> = group
            .iter()
            .map(|at| (*at, self.parents[*at].len()))
            .collect();
        let mut ready: VecDeque<usize> =
            group.iter().copied().filter(|at| waits[at] == 0).collect();
        while let Some(at) = ready.pop_front() {
            let own = self.parents[at]
                .iter()
                .filter_map(|parent| rank.get(parent))
                .max()
                .map_or(0, |most| most + 1);
            rank.insert(at, own);
            for child in &self.children[at] {
                if let Some(left) = waits.get_mut(child) {
                    *left -= 1;
                    if *left == 0 {
                        ready.push_back(*child);
                    }
                }
            }
        }
        let mut layers: BTreeMap<i32, Vec<usize>> = BTreeMap::new();
        for at in group {
            let first = self.children[*at].iter().map(|child| rank[child]).min();
            let own = match first {
                Some(first) if self.parents[*at].is_empty() => first - 1,
                _ => rank[at],
            };
            layers.entry(own).or_default().push(*at);
        }
        layers
    }

    /// Places `group` from the origin on; returns its width and height.
    fn layer(
        &self,
        group: &[usize],
        sizes: &[(f32, f32)],
        placed: &mut [(f32, f32)],
    ) -> (f32, f32) {
        let mut layers: Vec<Vec<usize>> = self.ranks(group).into_values().collect();
        let center = |placed: &[(f32, f32)], at: usize| placed[at].1 + sizes[at].1 / 2.0;
        // The middle of the nodes `at` is linked to on one side.
        let middle = |placed: &[(f32, f32)], near: &[usize]| {
            let sum: f32 = near.iter().map(|other| center(placed, *other)).sum();
            (!near.is_empty()).then_some(sum / near.len() as f32)
        };
        for layer in &layers {
            stack(layer, sizes, placed);
        }
        // Each layer in the order of what it links to, back and forth.
        for pass in 0..6 {
            let rightward = pass % 2 == 0;
            let near = if rightward {
                &self.parents
            } else {
                &self.children
            };
            let mut order: Vec<usize> = (0..layers.len()).collect();
            if !rightward {
                order.reverse();
            }
            for index in order {
                let layer = &mut layers[index];
                let mut keyed: Vec<(f32, usize)> = layer
                    .iter()
                    .map(|at| {
                        let own = center(placed, *at);
                        (middle(placed, &near[*at]).unwrap_or(own), *at)
                    })
                    .collect();
                keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
                *layer = keyed.into_iter().map(|(_, at)| at).collect();
                stack(layer, sizes, placed);
            }
        }

        // A layer far taller than the group would be as a square goes in
        // several columns: fifty tables may point at the same one.
        let area: f32 = group
            .iter()
            .map(|at| (sizes[*at].0 + GAP_X) * (sizes[*at].1 + GAP_Y))
            .sum();
        let most = area.sqrt() * 1.1;
        let columns: Vec<(Vec<usize>, bool)> = layers
            .into_iter()
            .flat_map(|layer| split(&layer, sizes, most))
            .collect();
        for (column, _) in &columns {
            stack(column, sizes, placed);
        }
        // Then each table level with what it links to, where there is room.
        for near in [&self.parents, &self.children, &self.parents] {
            for (column, whole) in &columns {
                if *whole {
                    let wanted: Vec<f32> = column
                        .iter()
                        .map(|at| {
                            let level = middle(placed, &near[*at]);
                            level.unwrap_or_else(|| center(placed, *at)) - sizes[*at].1 / 2.0
                        })
                        .collect();
                    settle(column, &wanted, sizes, placed);
                }
            }
        }

        let mut x = 0.0;
        for (column, _) in &columns {
            let wide = column.iter().map(|at| sizes[*at].0).fold(0.0, f32::max);
            for at in column {
                placed[*at].0 = x;
            }
            x += wide + GAP_X;
        }
        let top = group
            .iter()
            .map(|at| placed[*at].1)
            .fold(f32::MAX, f32::min);
        let mut tall = 0.0f32;
        for at in group {
            placed[*at].1 -= top;
            tall = tall.max(placed[*at].1 + sizes[*at].1);
        }
        (x - GAP_X, tall)
    }
}

/// One under the other, centred on zero.
fn stack(column: &[usize], sizes: &[(f32, f32)], placed: &mut [(f32, f32)]) {
    let total: f32 = column.iter().map(|at| sizes[*at].1 + GAP_Y).sum();
    let mut y = -(total - GAP_Y) / 2.0;
    for at in column {
        placed[*at].1 = y;
        y += sizes[*at].1 + GAP_Y;
    }
}

/// `layer` in columns at most `most` tall, and whether it stayed whole.
fn split(layer: &[usize], sizes: &[(f32, f32)], most: f32) -> Vec<(Vec<usize>, bool)> {
    let mut columns: Vec<Vec<usize>> = vec![Vec::new()];
    let mut tall = 0.0;
    for at in layer {
        let own = sizes[*at].1 + GAP_Y;
        if tall > 0.0 && tall + own > most {
            columns.push(Vec::new());
            tall = 0.0;
        }
        tall += own;
        if let Some(column) = columns.last_mut() {
            column.push(*at);
        }
    }
    let whole = columns.len() == 1;
    columns.into_iter().map(|column| (column, whole)).collect()
}

/// Puts `column` as near the tops `wanted` as fits, in its order.
fn settle(column: &[usize], wanted: &[f32], sizes: &[(f32, f32)], placed: &mut [(f32, f32)]) {
    let mut free = f32::MIN;
    let mut off = 0.0;
    for (at, want) in column.iter().zip(wanted) {
        let y = want.max(free);
        placed[*at].1 = y;
        off += y - want;
        free = y + sizes[*at].1 + GAP_Y;
    }
    // Pushed down by those above: all of them share it.
    let off = off / column.len().max(1) as f32;
    for at in column {
        placed[*at].1 -= off;
    }
}

// ---- picture ----------------------------------------------------------

/// The colours of the picture, as `#rrggbb`.
pub struct Palette {
    pub background: String,
    pub card: String,
    pub head: String,
    pub border: String,
    pub text: String,
    pub muted: String,
    pub link: String,
    pub key: String,
}

/// The diagram as SVG: the tables of `shown` and the links between them.
pub fn svg(
    model: &Model,
    frames: &[Frame],
    shown: &[bool],
    detail: Detail,
    palette: &Palette,
) -> String {
    const MARGIN: f32 = 40.0;
    let routes = model.routes(frames, shown, detail);
    let routes: Vec<(&Relation, Route)> = model
        .relations
        .iter()
        .zip(routes)
        .filter(|(relation, _)| shown[relation.from] && shown[relation.to])
        .collect();
    let tables = (frames.iter().zip(shown)).filter_map(|(frame, shown)| shown.then_some(*frame));
    let all = Frame::bounds(tables.chain(routes.iter().map(|(_, route)| route.frame())))
        .unwrap_or_default();
    let (width, height) = (all.w + 2.0 * MARGIN, all.h + 2.0 * MARGIN);
    let mut out = String::new();
    // Writing to a string does not fail.
    let _ = write!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" \
         viewBox=\"{} {} {width} {height}\" font-family=\"Inter, Segoe UI, sans-serif\">\n\
         <rect x=\"{0}\" y=\"{1}\" width=\"{width}\" height=\"{height}\" fill=\"{}\"/>\n",
        all.x - MARGIN,
        all.y - MARGIN,
        palette.background,
    );
    let _ = writeln!(
        out,
        "<g fill=\"none\" stroke=\"{}\" stroke-width=\"1.5\">",
        palette.link
    );
    for (relation, route) in &routes {
        let _ = writeln!(
            out,
            "<path d=\"{}{}\"><title>{}</title></path>",
            path(route),
            marks(relation, route),
            escaped(&relation.name)
        );
    }
    out.push_str("</g>\n");
    for ((table, frame), _) in (model.tables.iter().zip(frames))
        .zip(shown)
        .filter(|(_, shown)| **shown)
    {
        card(&mut out, table, frame, detail, palette);
    }
    out.push_str("</svg>\n");
    out
}

fn card(out: &mut String, table: &Table, frame: &Frame, detail: Detail, palette: &Palette) {
    let Frame { x, y, w, h } = *frame;
    let rows = h > HEAD;
    let _ = writeln!(
        out,
        "<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" rx=\"8\" fill=\"{}\" \
         stroke=\"{}\"/>",
        if rows { &palette.card } else { &palette.head },
        palette.border
    );
    if rows {
        let (right, under) = (x + w, y + HEAD);
        let _ = writeln!(
            out,
            "<path d=\"M{x} {under}V{}a8 8 0 0 1 8 -8H{}a8 8 0 0 1 8 8V{under}Z\" fill=\"{}\" \
             stroke=\"{}\"/>",
            y + 8.0,
            right - 8.0,
            palette.head,
            palette.border
        );
    }
    let _ = writeln!(
        out,
        "<text x=\"{}\" y=\"{}\" font-size=\"12.5\" font-weight=\"600\" fill=\"{}\">{}</text>",
        x + 10.0,
        y + HEAD / 2.0 + 4.5,
        palette.text,
        escaped(&table.title)
    );
    for (row, (_, column)) in table.shown(detail).enumerate() {
        let base = y + HEAD + (row as f32 + 0.5) * ROW + 4.0;
        let mark = match (column.primary, column.foreign) {
            (true, _) => "PK",
            (_, true) => "FK",
            _ => "",
        };
        if !mark.is_empty() {
            let _ = writeln!(
                out,
                "<text x=\"{}\" y=\"{base}\" font-size=\"8.5\" font-weight=\"700\" \
                 fill=\"{}\">{mark}</text>",
                x + 9.0,
                palette.key
            );
        }
        let _ = writeln!(
            out,
            "<text x=\"{}\" y=\"{base}\" font-size=\"12\" fill=\"{}\">{}</text>\
             <text x=\"{}\" y=\"{base}\" font-size=\"11\" text-anchor=\"end\" \
             fill=\"{}\">{}</text>",
            x + 27.0,
            palette.text,
            escaped(&column.name),
            x + w - 10.0,
            palette.muted,
            escaped(&column.data_type)
        );
    }
}

/// `route` as path commands, its corners rounded.
fn path(route: &Route) -> String {
    let points = route.points();
    let [start, .., end] = points else {
        return String::new();
    };
    let mut out = format!("M{} {}", start.0, start.1);
    for corner in points.windows(3) {
        let [before, at, after] = [corner[0], corner[1], corner[2]];
        let long = |to: (f32, f32)| (to.0 - at.0).abs() + (to.1 - at.1).abs();
        let r = CORNER.min(long(before) / 2.0).min(long(after) / 2.0);
        let toward = |to: (f32, f32)| {
            let by = r / long(to).max(f32::EPSILON);
            (at.0 + (to.0 - at.0) * by, at.1 + (to.1 - at.1) * by)
        };
        let (enter, leave) = (toward(before), toward(after));
        let _ = write!(
            out,
            "L{} {}Q{} {} {} {}",
            enter.0, enter.1, at.0, at.1, leave.0, leave.1
        );
    }
    let _ = write!(out, "L{} {}", end.0, end.1);
    out
}

/// The marks at a link's ends: a crow's foot where many rows point, a bar
/// where one does, and a ring where there may be none.
fn marks(relation: &Relation, route: &Route) -> String {
    let [(x0, y0), .., (x1, y1)] = *route.points() else {
        return String::new();
    };
    let (out, back) = route.leaves();
    let bar = |x: f32, y: f32| format!("M{x} {}V{}", y - 5.0, y + 5.0);
    let mut marks = if relation.many {
        format!(
            "M{x0} {}L{} {y0}L{x0} {}",
            y0 - 5.0,
            x0 + out * 10.0,
            y0 + 5.0
        )
    } else {
        bar(x0 + out * 6.0, y0)
    };
    marks.push_str(&bar(x1 + back * 6.0, y1));
    if relation.optional {
        let _ = write!(
            marks,
            "M{} {y1}a3.5 3.5 0 1 0 7 0a3.5 3.5 0 1 0 -7 0",
            x1 + back * 13.0 - 3.5
        );
    }
    marks
}

fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            // XML has no way to write these.
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, primary_key: bool, nullable: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: "integer".into(),
            nullable,
            default: None,
            primary_key,
            comment: None,
        }
    }

    fn key(table: &str, column: &str, target: &str) -> ForeignKey {
        ForeignKey {
            name: format!("{table}_{column}"),
            schema: "public".into(),
            table: table.into(),
            columns: vec![column.into()],
            ref_schema: "public".into(),
            ref_table: target.into(),
            ref_columns: vec!["id".into()],
        }
    }

    fn shop() -> Model {
        let id = || column("id", true, false);
        let customers = [id(), column("name", false, false)];
        let orders = [
            id(),
            column("customer_id", false, false),
            column("coupon_id", false, true),
        ];
        let items = [id(), column("order_id", false, false)];
        // One row per customer: its key is its primary key.
        let profiles = [id()];
        let alone = [id()];
        let source = |name, columns| Source {
            schema: "public",
            name,
            columns,
        };
        let mut outside = key("orders", "coupon_id", "coupons");
        outside.ref_schema = "sales".into();
        Model::build(
            [
                source("customers", &customers[..]),
                source("orders", &orders),
                source("items", &items),
                source("profiles", &profiles),
                source("logs", &alone),
            ],
            &[
                key("orders", "customer_id", "customers"),
                key("items", "order_id", "Orders"),
                key("profiles", "id", "customers"),
                key("orders", "customer_id", "customers"),
                outside,
            ],
        )
    }

    fn overlaps(frames: &[Frame], shown: &[bool]) -> usize {
        let on: Vec<&Frame> = (frames.iter().zip(shown))
            .filter_map(|(frame, on)| on.then_some(frame))
            .collect();
        let mut count = 0;
        for (at, a) in on.iter().enumerate() {
            count += on[at + 1..].iter().filter(|b| a.touches(b)).count();
        }
        count
    }

    #[test]
    fn keys_become_links_with_their_kind() {
        let model = shop();
        // The key listed twice counts once; a name in another case is found.
        assert_eq!(model.relations.len(), 4);
        let at = |name| {
            model
                .tables
                .iter()
                .position(|t| t.name == name)
                .expect("it")
        };
        let link = |from| {
            let from = at(from);
            model.relations.iter().find(|r| r.from == from).expect("it")
        };
        assert!(link("orders").many && !link("orders").optional);
        assert!(!link("profiles").many);
        assert_eq!(link("items").to, at("orders"));
        let coupons = &model.tables[at("coupons")];
        assert!(coupons.outside);
        assert_eq!(coupons.columns.len(), 1);
        assert_eq!(coupons.title, "sales.coupons");
        assert!(model.relations.last().expect("it").optional);
        let orders = &model.tables[at("orders")];
        assert_eq!(orders.shown(Detail::Keys).count(), 3);
        assert_eq!(orders.shown(Detail::Names).count(), 0);
    }

    #[test]
    fn related_tables_are_found_both_ways() {
        let model = shop();
        let names = |depth| {
            let start = model.find("public", "customers").expect("it");
            let near = model.related(start, depth);
            let mut names: Vec<&str> = (model.tables.iter().zip(near))
                .filter_map(|(table, near)| near.then_some(table.name.as_str()))
                .collect();
            names.sort_unstable();
            names
        };
        assert_eq!(names(0), ["customers"]);
        assert_eq!(names(1), ["customers", "orders", "profiles"]);
        assert_eq!(
            names(2),
            ["coupons", "customers", "items", "orders", "profiles"]
        );
    }

    #[test]
    fn parents_go_left_and_nothing_overlaps() {
        let model = shop();
        let all = vec![true; model.tables.len()];
        for (_, detail) in Detail::ALL {
            let frames = model.arrange(&all, detail);
            assert_eq!(overlaps(&frames, &all), 0);
            for relation in &model.relations {
                let (from, to) = (&frames[relation.from], &frames[relation.to]);
                assert!(from.x > to.right(), "{relation:?}");
            }
        }
    }

    /// Tables pointing at a few before them, some at themselves, and cycles.
    fn tangled(count: usize) -> Model {
        let columns = [column("id", true, false), column("a", false, false)];
        let names: Vec<String> = (0..count).map(|at| format!("t{at}")).collect();
        let mut keys = Vec::new();
        for at in 1..count {
            if at % 4 != 0 {
                keys.push(key(&names[at], "a", &names[at * 7 % at.min(40)]));
            }
            if at % 9 == 0 {
                keys.push(key(&names[at / 2], "id", &names[at]));
            }
        }
        keys.push(key("t0", "a", "t0"));
        Model::build(
            names.iter().map(|name| Source {
                schema: "public",
                name,
                columns: &columns,
            }),
            &keys,
        )
    }

    #[test]
    fn cycles_and_crowds_are_laid_out_in_a_fair_shape() {
        let model = tangled(400);
        let all = vec![true; model.tables.len()];
        let frames = model.arrange(&all, Detail::All);
        assert_eq!(overlaps(&frames, &all), 0);
        let bounds = Frame::bounds(frames.iter().copied()).expect("some");
        let shape = bounds.w / bounds.h;
        assert!((0.3..6.0).contains(&shape), "{bounds:?}");
        // A pick of them is laid out alone, from the origin on.
        let some: Vec<bool> = (0..400).map(|at| at % 5 == 0).collect();
        let frames = model.arrange(&some, Detail::Keys);
        assert_eq!(overlaps(&frames, &some), 0);
        let nothing = vec![false; 400];
        model.arrange(&nothing, Detail::All);
    }

    #[test]
    fn a_long_chain_does_not_overflow() {
        let links: Vec<(usize, usize)> = (1..20_000).map(|at| (at, at - 1)).collect();
        assert_eq!(arrange(&vec![(100.0, 30.0); 20_000], &links).len(), 20_000);
    }

    #[test]
    fn links_leave_by_the_sides_that_face() {
        let at = |x: f32| Frame {
            x,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        let route = |from: &Frame, to: &Frame, others: &[Frame]| {
            let ends = Ends {
                from,
                start: 10.0,
                to,
                end: 50.0,
                lane: 0.0,
            };
            ends.route(others)
        };
        let (left, right) = (at(0.0), at(500.0));
        let back = route(&right, &left, &[]);
        assert_eq!(
            back.points(),
            [(500.0, 10.0), (128.0, 10.0), (128.0, 50.0), (100.0, 50.0)]
        );
        assert_eq!(back.leaves(), (-1.0, 1.0));
        let points = route(&left, &right, &[]);
        assert_eq!((points.points()[0].0, points.points()[3].0), (100.0, 500.0));
        // One over the other, and a table that points at itself.
        for other in [at(20.0), left] {
            let around = route(&left, &other, &[]);
            let turn = around.points()[1].0;
            assert!(!(0.0..=120.0).contains(&turn), "{around:?}");
            assert_eq!(around.frame().h, 40.0);
        }
        // A table in between: the link goes by it, not behind it.
        let middle = Frame {
            x: 200.0,
            y: -50.0,
            w: 150.0,
            h: 200.0,
        };
        let around = route(&right, &left, &[middle]);
        assert_eq!(
            (around.points().len(), around.crosses(&[middle], usize::MAX)),
            (6, 0)
        );
    }

    #[test]
    fn the_picture_is_well_formed() {
        let mut model = shop();
        model.tables[0].title = "a<b> & \"c\"".into();
        let all = vec![true; model.tables.len()];
        let frames = model.arrange(&all, Detail::All);
        let color = || "#112233".to_owned();
        let palette = Palette {
            background: color(),
            card: color(),
            head: color(),
            border: color(),
            text: color(),
            muted: color(),
            link: color(),
            key: color(),
        };
        let picture = svg(&model, &frames, &all, Detail::All, &palette);
        assert!(picture.contains("a&lt;b&gt; &amp; \"c\""));
        assert!(picture.contains(">customer_id</text>"));
        assert_eq!(picture.matches("<path d=\"M").count(), 4 + 6);
        assert!(!picture.contains("NaN") && !picture.contains("inf"));
        let one: Vec<bool> = (0..all.len()).map(|at| at == 0).collect();
        let picture = svg(&model, &frames, &one, Detail::All, &palette);
        assert!(!picture.contains("customer_id"));
    }

    /// `cargo test --release layout_timing -- --ignored --nocapture`
    #[test]
    #[ignore = "prints how long a layout takes"]
    fn layout_timing() {
        for count in [300, 1_000, 3_000] {
            let model = tangled(count);
            let all = vec![true; model.tables.len()];
            let started = std::time::Instant::now();
            let frames = model.arrange(&all, Detail::All);
            let arranged = started.elapsed();
            model.routes(&frames, &all, Detail::All);
            println!(
                "{count} tables: {arranged:?}, {:?} with links",
                started.elapsed()
            );
        }
    }
}

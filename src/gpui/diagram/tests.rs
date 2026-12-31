//! Diagrams without a window or a server: the catalog's answers go in as
//! events, and the mouse goes through what is laid out.

use std::time::Duration;

use higanbana_gpui::testing::Headless;
use higanbana_gpui::{ElementId, Modifiers};
use violet_app::Event;
use violet_core::{DbError, DbObject, ErrorKind, ForeignKey, ResultSet, Rows};

use super::super::tests::{Fixture, connect, fixture};
use super::*;
use crate::ui::action::RunScope;

fn object(name: &str, kind: ObjectKind) -> DbObject {
    DbObject {
        schema: "public".into(),
        name: name.into(),
        kind,
        comment: None,
        estimated_rows: None,
        subtype: None,
        detail: None,
    }
}

fn key(table: &str, target: &str) -> ForeignKey {
    ForeignKey {
        name: format!("{table}_{target}"),
        schema: "public".into(),
        table: table.into(),
        columns: vec![format!("{target}_id")],
        ref_schema: "public".into(),
        ref_table: target.into(),
        ref_columns: vec!["id".into()],
    }
}

/// The answer to the query of all columns.
fn columns() -> QueryOutput {
    let mut rows = Rows::new(7);
    for (table, column, key) in [
        ("customers", "id", "1"),
        ("customers", "name", "0"),
        ("items", "id", "1"),
        ("items", "orders_id", "0"),
        ("logs", "id", "1"),
        ("orders", "id", "1"),
        ("orders", "customers_id", "0"),
    ] {
        rows.push([
            Some(table),
            Some(column),
            Some("integer"),
            Some("0"),
            None,
            Some(key),
            None,
        ]);
    }
    let column = |name: &str| violet_core::ColumnMeta {
        name: name.into(),
        type_name: None,
        numeric: false,
    };
    QueryOutput {
        sets: vec![ResultSet {
            columns: ["t", "c", "y", "n", "d", "k", "m"].map(column).into(),
            rows,
            ..ResultSet::default()
        }],
        elapsed: Duration::ZERO,
        page: None,
        cached: None,
    }
}

fn answer(shell: &mut Shell, result: violet_core::Result<QueryOutput>) {
    let requests: Vec<_> = shell.diagram_requests.keys().copied().collect();
    let [request] = requests[..] else {
        panic!("one query for all the columns, not {}", requests.len());
    };
    shell.handle(Event::QueryFinished { request, result });
    shell.follow_diagrams();
}

/// The diagram of `public`, read, or the one around `table`; and its tab.
fn opened(table: Option<&str>) -> (Fixture, u64) {
    let mut fixture = fixture();
    let (id, shell) = (fixture.id, &mut fixture.shell);
    connect(shell, id);
    shell.handle(Event::Objects {
        id,
        schema: "public".into(),
        result: Ok(vec![
            object("customers", ObjectKind::Table),
            object("items", ObjectKind::Table),
            object("logs", ObjectKind::Table),
            object("orders", ObjectKind::Table),
            object("totals", ObjectKind::View),
        ]),
    });
    match table {
        Some(table) => shell.open_table_diagram(id, "public", table),
        None => shell.open_diagram(id, vec!["public".into()]),
    }
    let tab = shell.tabs[shell.active].id;
    assert!(shell.diagram(tab).expect("a diagram").reading);
    shell.handle(Event::ForeignKeys {
        id,
        schema: "public".into(),
        result: Ok(vec![key("orders", "customers"), key("items", "orders")]),
    });
    answer(shell, Ok(columns()));
    assert!(!shell.diagram(tab).expect("a diagram").reading);
    (fixture, tab)
}

fn window(shell: &mut Shell) -> Headless<Shell> {
    let mut app = Headless::new(1360.0, 860.0).reduce_motion();
    app.settle(shell);
    app
}

fn at(shell: &Shell, tab: u64, name: &str) -> usize {
    let model = &shell.diagram(tab).expect("a diagram").model;
    model.find("public", name).expect("the table")
}

fn place(app: &Headless<Shell>, id: impl Into<ElementId>) -> Rect {
    app.tree.rect(app.tree.find(id).expect("the element"))
}

fn press(app: &mut Headless<Shell>, shell: &mut Shell, at: Point, button: MouseButton) {
    app.dispatch(shell, |tree, shell, cx| {
        tree.pointer_move(at, Modifiers::default(), shell, cx);
        tree.mouse_down(at, button, Modifiers::default(), shell, cx)
    });
}

fn release(app: &mut Headless<Shell>, shell: &mut Shell, at: Point) {
    app.dispatch(shell, |tree, shell, cx| {
        tree.pointer_move(at, Modifiers::default(), shell, cx);
        tree.mouse_up(at, MouseButton::Left, Modifiers::default(), shell, cx)
    });
}

fn shown(shell: &Shell, tab: u64) -> Vec<&str> {
    let diagram = shell.diagram(tab).expect("a diagram");
    (diagram.model.tables.iter().zip(&diagram.shown))
        .filter_map(|(table, shown)| shown.then_some(table.name.as_str()))
        .collect()
}

#[test]
fn the_shaders_translate() {
    assert!(LINK.with(Option::is_some) && GRID.with(Option::is_some));
}

#[test]
fn a_schema_is_read_and_drawn() {
    let (mut fixture, tab) = opened(None);
    let id = fixture.id;
    let shell = &mut fixture.shell;
    assert_eq!(shown(shell, tab), ["customers", "items", "logs", "orders"]);
    let mut app = window(shell);
    let canvas = place(&app, ("er-canvas", tab as usize));
    for index in 0..4 {
        let card = place(&app, ("er-place", index));
        assert_eq!(card.intersect(&canvas), card, "it fits the canvas");
    }
    // The columns read at once serve the rest of the app too.
    let known = (id, "public".to_owned(), "items".to_owned());
    assert!(matches!(
        shell.explorer.columns.get(&known),
        Some(Loadable::Ready(_))
    ));

    // From afar, all of it is drawn with fewer elements.
    let diagram = shell.diagram_mut(tab).expect("a diagram");
    (diagram.level, diagram.pan) = (-40.0, point(300.0, 300.0));
    app.update(shell, |_, cx| cx.notify());
    assert!(app.tree.find(("er-place", 0)).is_some());

    // Asking for it again brings it forward.
    shell.open_tab(Some(id), "");
    let tabs = shell.tabs.len();
    shell.open_diagram(id, vec!["public".into()]);
    assert_eq!((shell.tabs.len(), shell.tabs[shell.active].id), (tabs, tab));
}

#[test]
fn without_the_query_each_table_is_asked_for() {
    let mut fixture = fixture();
    let (id, shell) = (fixture.id, &mut fixture.shell);
    connect(shell, id);
    shell.open_diagram(id, vec!["public".into()]);
    answer(shell, Err(DbError::new(ErrorKind::Query, "no")));
    let key = (id, "public".to_owned(), "orders".to_owned());
    assert!(matches!(
        shell.explorer.columns.get(&key),
        Some(Loadable::Loading)
    ));
    let tab = shell.tabs[shell.active].id;
    shell.handle(Event::Columns {
        id,
        schema: "public".into(),
        relation: "orders".into(),
        result: Ok(Vec::new()),
    });
    shell.handle(Event::ForeignKeys {
        id,
        schema: "public".into(),
        result: Ok(Vec::new()),
    });
    shell.follow_diagrams();
    assert_eq!(shown(shell, tab), ["orders"]);

    // Disconnected while it reads, it says so instead of waiting.
    shell.diagram_mut(tab).expect("a diagram").reading = true;
    shell.handle(Event::Disconnected { id });
    shell.follow_diagrams();
    let diagram = shell.diagram(tab).expect("a diagram");
    assert!(!diagram.reading && diagram.error.is_some());
    window(shell);
}

#[test]
fn tables_and_the_canvas_are_dragged() {
    let (mut fixture, tab) = opened(None);
    let shell = &mut fixture.shell;
    let mut app = window(shell);
    let orders = at(shell, tab, "orders");
    let card = place(&app, ("er-place", orders));
    let grip = point(card.origin.x + 20.0, card.origin.y + 8.0);
    press(&mut app, shell, grip, MouseButton::Left);
    release(&mut app, shell, point(grip.x + 60.0, grip.y - 45.0));
    let moved = place(&app, ("er-place", orders));
    assert!(
        (moved.origin.x - card.origin.x - 60.0).abs() < 1.5,
        "{card:?} {moved:?}"
    );
    assert!(
        (moved.origin.y - card.origin.y + 45.0).abs() < 1.5,
        "{card:?} {moved:?}"
    );
    let diagram = shell.diagram(tab).expect("a diagram");
    assert_eq!((diagram.selected, diagram.moved.len()), (Some(orders), 1));

    // The canvas goes with all of them; then a click on it picks nothing.
    let canvas = place(&app, ("er-canvas", tab as usize));
    let free = point(canvas.origin.x + 5.0, canvas.origin.y + 5.0);
    press(&mut app, shell, free, MouseButton::Left);
    release(&mut app, shell, point(free.x + 30.0, free.y + 10.0));
    let after = place(&app, ("er-place", orders));
    assert!((after.origin.x - moved.origin.x - 30.0).abs() < 1.5);
    assert_eq!(
        shell.diagram(tab).expect("a diagram").selected,
        Some(orders)
    );
    press(&mut app, shell, free, MouseButton::Left);
    release(&mut app, shell, free);
    assert_eq!(shell.diagram(tab).expect("a diagram").selected, None);

    // What was put somewhere stays there with fewer columns.
    let frame = shell.diagram(tab).expect("a diagram").frames[orders];
    let diagram = shell.diagram_mut(tab).expect("a diagram");
    diagram.set_detail(Detail::Names);
    let kept = diagram.frames[orders];
    assert_eq!((kept.x, kept.y), (frame.x, frame.y));
    assert!(kept.h < frame.h);
}

#[test]
fn a_double_click_opens_the_rows() {
    let (mut fixture, tab) = opened(None);
    let shell = &mut fixture.shell;
    let mut app = window(shell);
    // The first of them: picked, it is drawn over all the others.
    let card = place(&app, ("er-place", 0));
    let on = point(card.origin.x + 20.0, card.origin.y + 8.0);
    let open = shell.tabs.len();
    press(&mut app, shell, on, MouseButton::Left);
    release(&mut app, shell, on);
    assert_eq!(shell.diagram(tab).expect("a diagram").selected, Some(0));
    assert_eq!(shell.tabs.len(), open);
    press(&mut app, shell, on, MouseButton::Left);
    release(&mut app, shell, on);
    assert_eq!(shell.tabs.len(), open + 1);
    let view = shell.tabs[shell.active].reading.view.as_ref();
    assert_eq!(view.expect("its rows").relation, "customers");
}

#[test]
fn the_wheel_zooms_where_the_pointer_is() {
    let (mut fixture, tab) = opened(None);
    let shell = &mut fixture.shell;
    let mut app = window(shell);
    let before = place(&app, ("er-place", 0));
    let zoom = shell.diagram(tab).expect("a diagram").zoom();
    app.dispatch(shell, |tree, shell, cx| {
        let none = Modifiers::default();
        tree.pointer_move(before.origin, none, shell, cx);
        tree.wheel(0.0, 2.0, none, shell, cx)
    });
    let after = place(&app, ("er-place", 0));
    assert!(shell.diagram(tab).expect("a diagram").zoom() > zoom);
    assert!(after.size.width > before.size.width);
    assert!(
        (after.origin.x - before.origin.x).abs() < 1.5,
        "{before:?} {after:?}"
    );
    assert!(
        (after.origin.y - before.origin.y).abs() < 1.5,
        "{before:?} {after:?}"
    );
}

#[test]
fn only_related_tables_show_and_the_rest_comes_back() {
    let (mut fixture, tab) = opened(Some("customers"));
    let shell = &mut fixture.shell;
    assert_eq!(shown(shell, tab), ["customers", "orders"]);
    let mut app = window(shell);
    app.click(shell, SegmentedControl::<Shell>::option_id("er-depth", 1));
    assert_eq!(shown(shell, tab), ["customers", "items", "orders"]);
    app.click(shell, "er-all");
    assert_eq!(shown(shell, tab).len(), 4);

    // A table moved stays where it was put once all of them show again.
    let items = at(shell, tab, "items");
    let diagram = shell.diagram_mut(tab).expect("a diagram");
    diagram.frames[items].x = 5_000.0;
    diagram.moved.insert(items);
    diagram.set_focus(Some((items, 1)));
    assert!(diagram.frames[items].x < 5_000.0);
    diagram.set_focus(None);
    assert_eq!(diagram.frames[items].x, 5_000.0);

    // Read again, with a table less: what was picked stays, by name.
    diagram.hide([0], true);
    let model = Model {
        tables: diagram.model.tables[..3].to_vec(),
        relations: Vec::new(),
    };
    diagram.selected = Some(items);
    diagram.show(model);
    assert_eq!(
        (diagram.selected, diagram.frames[items].x),
        (Some(items), 5_000.0)
    );
    assert_eq!(shown(shell, tab), ["items", "logs"]);
}

#[test]
fn the_list_filters_hides_and_finds() {
    let (mut fixture, tab) = opened(None);
    let shell = &mut fixture.shell;
    let mut app = window(shell);
    app.click(shell, "er-list");
    let diagram = shell.diagram_mut(tab).expect("a diagram");
    diagram.filter = TextInputState::with_text("ORD");
    app.click(shell, "er-hide");
    assert_eq!(shown(shell, tab), ["customers", "items", "logs"]);
    app.click(shell, "er-only");
    assert_eq!(shown(shell, tab), ["orders"]);
    let orders = at(shell, tab, "orders");
    app.click(shell, ("er-go", orders));
    let (card, canvas) = (
        place(&app, ("er-place", orders)).center(),
        place(&app, ("er-canvas", tab as usize)).center(),
    );
    assert!((card.x - canvas.x).abs() < 2.0 && (card.y - canvas.y).abs() < 2.0);
    // With nothing left to show there is nothing to trip on.
    app.click(shell, "er-hide");
    app.click(shell, "er-fit");
    assert!(shown(shell, tab).is_empty());
}

#[test]
fn a_table_opens_its_rows_and_its_menu() {
    let (mut fixture, tab) = opened(None);
    let shell = &mut fixture.shell;
    let mut app = window(shell);
    let logs = at(shell, tab, "logs");
    let card = place(&app, ("er-place", logs)).center();
    for _ in 0..2 {
        press(&mut app, shell, card, MouseButton::Left);
        release(&mut app, shell, card);
    }
    let view = shell.tabs[shell.active].reading.view.as_ref();
    assert_eq!(view.map(|view| view.relation.as_str()), Some("logs"));

    shell.open_diagram(fixture.id, vec!["public".into()]);
    app.update(shell, |_, cx| cx.notify());
    press(&mut app, shell, card, MouseButton::Right);
    assert!(shell.diagram_menu.is_open());
    assert_eq!(shell.diagram_menu.target().key, Some(logs as u64));
    let count = |shell: &Shell, key| shell.diagram_items(tab, key).len();
    assert!(count(shell, logs as u64) > 3 && count(shell, CANVAS) > 3);
}

#[test]
fn a_table_has_its_rows_and_its_diagram_in_one_tab() {
    let (mut fixture, _) = opened(None);
    let id = fixture.id;
    let shell = &mut fixture.shell;
    let rows_asked = |shell: &Shell, tab| shell.requests.values().any(|asked| *asked == tab);
    let open = shell.tabs.len();
    shell.open_table(id, &object("orders", ObjectKind::Table));
    let tab = shell.tabs[shell.active].id;
    // On the diagram first; the rows are not read until they are looked at.
    assert!(shell.tabs[shell.active].shows_diagram() && !rows_asked(shell, tab));
    assert_eq!(shown(shell, tab), ["customers", "items", "orders"]);
    let mut app = window(shell);
    let to = |app: &mut Headless<Shell>, shell: &mut Shell, index| {
        app.click(
            shell,
            SegmentedControl::<Shell>::option_id("table-view", index),
        );
    };
    to(&mut app, shell, 0);
    assert!(!shell.tabs[shell.active].shows_diagram() && rows_asked(shell, tab));
    // It is the same tab, and the next table opens on the view picked.
    assert_eq!(shell.tabs.len(), open + 1);
    shell.open_table(id, &object("items", ObjectKind::Table));
    assert_eq!(shell.tabs.len(), open + 2);
    assert!(!shell.tabs[shell.active].shows_diagram());
    // Asked for by name, each view shows, whichever was picked last.
    shell.open_table_diagram(id, "public", "orders");
    assert_eq!(shell.tabs[shell.active].id, tab);
    assert!(shell.tabs[shell.active].shows_diagram());
    shell.open_data(id, "public", "orders", None);
    assert_eq!(
        (shell.tabs[shell.active].id, shell.tabs.len()),
        (tab, open + 2)
    );
    assert!(!shell.tabs[shell.active].shows_diagram());
    assert_eq!(shell.settings.table_view, TableView::Data);
}

#[test]
fn a_view_has_only_rows() {
    let (mut fixture, _) = opened(None);
    let id = fixture.id;
    let shell = &mut fixture.shell;
    shell.open_table(id, &object("totals", ObjectKind::View));
    assert!(!shell.tabs[shell.active].shows_diagram());
    let app = window(shell);
    assert!(app.tree.find("table-view").is_none());
    assert!(app.tree.find("data-refresh").is_some());
}

#[test]
fn all_the_tables_show_from_a_table_opened_alone() {
    let (mut fixture, tab) = opened(Some("customers"));
    let shell = &mut fixture.shell;
    let diagram = shell.diagram_mut(tab).expect("a diagram");
    // The others are laid out only now, each in a place of its own.
    diagram.set_focus(None);
    let mut places: Vec<_> = (diagram.frames.iter())
        .map(|frame| (frame.x.to_bits(), frame.y.to_bits()))
        .collect();
    places.sort_unstable();
    places.dedup();
    assert_eq!(places.len(), 4);
}

#[test]
fn a_diagram_is_no_editor() {
    let (mut fixture, tab) = opened(None);
    let shell = &mut fixture.shell;
    assert!(!shell.tab(tab).expect("the tab").is_editor());
    shell.run_tab(tab, RunScope::Script, false);
    assert!(shell.tab(tab).expect("the tab").running.is_none());
    assert!(shell.keep_session(false));
    let saved = shell
        .services
        .session
        .read()
        .expect("it reads")
        .expect("one");
    assert_eq!(saved.tabs.len(), shell.tabs.len() - 1);
    let picture = shell.diagram_svg(tab, &theme::dark()).expect("a picture");
    assert!(picture.contains(">customers_id</text>") && picture.contains("#1a1725"));
}

#[test]
fn a_picture_is_cut_from_the_window() {
    // Out of the window's edges, it takes what there is.
    let whole = image::RgbaImage::from_fn(8, 6, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));
    let part = cut(whole, Rect::new(2.0, 1.0, 100.0, 3.0));
    assert_eq!((part.width(), part.height()), (6, 3));
    assert_eq!(part.get_pixel(0, 0).0, [2, 1, 0, 255]);
}

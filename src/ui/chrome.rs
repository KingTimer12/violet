//! The window's frame: title bar, tab strip, editor toolbar, status bar and
//! the welcome page.

use egui::{Align, Align2, CornerRadius, Layout, RichText, Sense, Stroke, Ui, Vec2};
use violet_app::TxCommand;
use violet_core::{ConnectionId, ConnectionProfile};

use super::action::{Action, ExplainFlag, RunScope};
use super::icons::Icon;
use super::shortcuts::{self, Command};
use super::sidebar::menu_item;
use super::state::{Explorer, Link};
use super::theme::{self, Palette};
use super::widgets::{self, Tone};
use super::workspace::{DataView, QueryTab, TabId, Workspace, format_duration, thousands};

pub const TITLE_BAR_HEIGHT: f32 = 44.0;

/// The title bar: brand, breadcrumb and global actions. On macOS it is
/// drawn under the traffic lights and drags the window.
pub fn title_bar(
    ui: &mut Ui,
    title: &str,
    settings: &crate::settings::Settings,
    theme_preference: egui::ThemePreference,
    update: &crate::update::Status,
    actions: &mut Vec<Action>,
) {
    let palette = Palette::current(ui.ctx());
    let rect = ui.max_rect();
    let background = ui.interact(rect, ui.id().with("title-drag"), Sense::click_and_drag());
    if cfg!(target_os = "macos") {
        if background.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if background.double_clicked() {
            match fastframe_macos::double_click_action() {
                fastframe_macos::DoubleClick::Minimize => {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
                fastframe_macos::DoubleClick::Nothing => {}
                fastframe_macos::DoubleClick::Zoom | fastframe_macos::DoubleClick::Fill => {
                    let maximized = ui.input(|input| input.viewport().maximized.unwrap_or(false));
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                }
            }
        }
    }

    ui.horizontal_centered(|ui| {
        ui.add_space(fastframe_macos::traffic_light_inset(ui.ctx()) + 12.0);
        if widgets::icon_button(ui, Icon::PanelLeft, "Toggle sidebar").clicked() {
            actions.push(Action::ToggleSidebar);
        }
        ui.add_space(4.0);
        let (logo, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
        ui.painter()
            .rect_filled(logo, CornerRadius::same(6), palette.accent);
        widgets::paint_icon(ui, Icon::Logo, logo.shrink(4.0), palette.on_accent);
        ui.label(
            RichText::new("Violet")
                .font(theme::bold(14.5))
                .color(palette.text),
        );
        ui.label(RichText::new("/").color(palette.dim));
        project_switcher(ui, settings, actions);
        if !title.is_empty() {
            ui.label(RichText::new("/").color(palette.dim));
            ui.label(
                RichText::new(title)
                    .font(theme::medium(13.0))
                    .color(palette.secondary),
            );
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(10.0);
            if widgets::button(ui, Tone::Primary, Some(Icon::Plus), "Connection").clicked() {
                actions.push(Action::NewConnection);
            }
            if widgets::icon_button(ui, Icon::Terminal, "New SQL editor").clicked() {
                actions.push(Action::OpenEditor {
                    connection: None,
                    sql: String::new(),
                });
            }
            let agent_tip = format!(
                "Agent ({})",
                ui.ctx()
                    .format_shortcut(&shortcuts::get(Command::ToggleAgent))
            );
            if widgets::icon_button(ui, Icon::Bot, &agent_tip).clicked() {
                actions.push(Action::ToggleAgent);
            }
            if widgets::icon_button(ui, Icon::Package, "Database providers").clicked() {
                actions.push(Action::OpenProviders);
            }
            if widgets::icon_button(ui, Icon::Keyboard, "Keyboard shortcuts").clicked() {
                actions.push(Action::OpenShortcuts);
            }
            let (icon, next, tip) = match theme_preference {
                egui::ThemePreference::System => {
                    (Icon::Monitor, egui::ThemePreference::Light, "Theme: system")
                }
                egui::ThemePreference::Light => {
                    (Icon::Sun, egui::ThemePreference::Dark, "Theme: light")
                }
                egui::ThemePreference::Dark => {
                    (Icon::Moon, egui::ThemePreference::System, "Theme: dark")
                }
            };
            if widgets::icon_button(ui, icon, tip).clicked() {
                actions.push(Action::SetTheme(next));
            }
            update_badge(ui, update, actions);
        });
    });
}

/// The open workspace, and a menu to open, add, rename or delete one.
fn project_switcher(ui: &mut Ui, settings: &crate::settings::Settings, actions: &mut Vec<Action>) {
    let palette = Palette::current(ui.ctx());
    let active = settings.project();
    let label = RichText::new(settings.project_name())
        .font(theme::medium(13.0))
        .color(palette.text);
    ui.menu_button(label, |ui| {
        let all = std::iter::once((None, "Default")).chain(
            settings
                .projects
                .iter()
                .map(|project| (Some(project.id.as_str()), project.name.as_str())),
        );
        for (id, name) in all {
            let icon = if id == active {
                Icon::Check
            } else {
                Icon::Folder
            };
            if menu_item(ui, icon, name) {
                actions.push(Action::SwitchProject(id.map(str::to_owned)));
            }
        }
        ui.separator();
        if menu_item(ui, Icon::Plus, "New workspace…") {
            actions.push(Action::AskRename(
                super::rename_flow::RenameTarget::NewProject,
            ));
        }
        if let Some(id) = active
            && menu_item(ui, Icon::Pencil, "Rename…")
        {
            actions.push(Action::AskRename(
                super::rename_flow::RenameTarget::Project(id.to_owned()),
            ));
        }
        ui.separator();
        if menu_item(ui, Icon::Archive, "Export workspace…") {
            actions.push(Action::ExportProject);
        }
        if menu_item(ui, Icon::ArchiveRestore, "Import backup…") {
            actions.push(Action::ImportProject);
        }
        if menu_item(ui, Icon::Lock, "Master password…") {
            actions.push(Action::MasterPassword);
        }
        // The default workspace and the open one stay.
        let others: Vec<_> = settings
            .projects
            .iter()
            .filter(|project| Some(project.id.as_str()) != active)
            .collect();
        if !others.is_empty() {
            ui.menu_button("Delete", |ui| {
                for project in others {
                    if menu_item(ui, Icon::Trash, &format!("{}…", project.name)) {
                        actions.push(Action::AskDeleteProject(project.id.clone()));
                    }
                }
            });
        }
    })
    .response
    .on_hover_text("Workspace: its own connections, editors and scripts");
}

/// A new version: downloading, ready to install on restart, or to be
/// downloaded by hand.
fn update_badge(ui: &mut Ui, update: &crate::update::Status, actions: &mut Vec<Action>) {
    use crate::update::Status;
    let palette = Palette::current(ui.ctx());
    match update {
        Status::Idle => {}
        Status::Downloading { version, percent } => {
            ui.label(
                RichText::new(format!("Downloading Violet {version}… {percent}%"))
                    .font(theme::medium(12.0))
                    .color(palette.secondary),
            );
        }
        Status::Ready { version } => {
            if widgets::button(
                ui,
                Tone::Secondary,
                Some(Icon::Download),
                "Restart to update",
            )
            .on_hover_text(format!("Violet {version} is downloaded and verified"))
            .clicked()
            {
                actions.push(Action::RestartToUpdate);
            }
        }
        Status::Installing { version } => {
            ui.label(
                RichText::new(format!("Installing Violet {version}…"))
                    .font(theme::medium(12.0))
                    .color(palette.secondary),
            );
        }
        Status::Manual {
            version,
            url,
            reason,
        } => {
            // Labelled, not a bare icon: this copy cannot update itself and
            // the reason has to be seen.
            if widgets::button(
                ui,
                Tone::Secondary,
                Some(Icon::Download),
                &format!("Violet {version} available"),
            )
            .on_hover_text(format!("{reason}\n\nClick to open the release page."))
            .clicked()
            {
                actions.push(Action::OpenUrl(url.clone()));
            }
        }
        Status::Failed {
            version,
            url,
            error,
        } => {
            let response = widgets::button(
                ui,
                Tone::Secondary,
                Some(Icon::CircleAlert),
                "Update failed",
            )
            .on_hover_text(format!(
                "Violet {version} could not be installed: {error}\n\n\
                 Click to try again, or right-click to open the release page."
            ));
            if response.clicked() {
                actions.push(Action::RetryUpdate);
            }
            if response.secondary_clicked() {
                actions.push(Action::OpenUrl(url.clone()));
            }
        }
    }
}

/// Tabs along the top of the workspace.
pub fn tab_strip(
    ui: &mut Ui,
    workspace: &Workspace,
    profiles: &[ConnectionProfile],
    actions: &mut Vec<Action>,
) {
    let palette = Palette::current(ui.ctx());
    let bar = ui.max_rect();
    ui.painter().rect_filled(bar, 0.0, palette.panel);
    ui.painter().hline(
        bar.x_range(),
        bar.bottom() - 0.5,
        Stroke::new(1.0, palette.outline),
    );
    // The bar behind the tabs: tabs added after it take the clicks on them.
    ui.interact(bar, ui.id().with("tab-strip-bar"), Sense::click())
        .context_menu(|ui| strip_menu(ui, workspace, actions));

    egui::ScrollArea::horizontal()
        .id_salt("tab-strip")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (index, tab) in workspace.tabs.iter().enumerate() {
                    let active = workspace.active == Some(tab.id);
                    let color = tab
                        .connection
                        .and_then(|id| profiles.iter().find(|p| p.id == id))
                        .and_then(|p| p.color)
                        .map(theme::tag);
                    tab_button(ui, tab, active, color, actions)
                        .context_menu(|ui| tab_menu(ui, workspace, index, actions));
                }
                ui.add_space(4.0);
                if widgets::icon_button_sized(ui, Icon::Plus, "New SQL editor", 26.0, 15.0)
                    .clicked()
                {
                    let connection = workspace.active().and_then(|tab| tab.connection);
                    actions.push(Action::OpenEditor {
                        connection,
                        sql: String::new(),
                    });
                }
            });
        });
}

/// A tab's context menu: closing it or several at once, as editors do,
/// and its script's file.
fn tab_menu(ui: &mut Ui, workspace: &Workspace, index: usize, actions: &mut Vec<Action>) {
    let ids: Vec<TabId> = workspace.tabs.iter().map(|tab| tab.id).collect();
    let tab = &workspace.tabs[index];
    let shortcut = |command| ui.ctx().format_shortcut(&shortcuts::get(command));
    let (refresh, rename) = (shortcut(Command::Refresh), shortcut(Command::Rename));
    if (tab.data().is_some() || tab.last_run.is_some())
        && menu_item(ui, Icon::Refresh, &format!("Refresh  ({refresh})"))
    {
        actions.push(Action::RefreshTab(tab.id));
    }
    if menu_item(ui, Icon::Pencil, &format!("Rename…  ({rename})")) {
        actions.push(Action::AskRename(super::rename_flow::RenameTarget::Tab(
            tab.id,
        )));
    }
    ui.separator();
    let mut close = |ui: &mut Ui, label: &str, icon: Icon, ids: &[TabId]| {
        let clicked = ui
            .add_enabled_ui(!ids.is_empty(), |ui| menu_item(ui, icon, label))
            .inner;
        if clicked {
            actions.push(Action::CloseTabs(ids.to_vec()));
        }
    };
    close(ui, "Close", Icon::Close, &[tab.id]);
    let others: Vec<TabId> = ids.iter().copied().filter(|id| *id != tab.id).collect();
    close(ui, "Close others", Icon::Close, &others);
    close(ui, "Close to the left", Icon::Close, &ids[..index]);
    close(ui, "Close to the right", Icon::Close, &ids[index + 1..]);
    let saved: Vec<TabId> = workspace
        .tabs
        .iter()
        .filter(|tab| !tab.unsaved())
        .map(|tab| tab.id)
        .collect();
    close(ui, "Close saved", Icon::Close, &saved);
    close(ui, "Close all", Icon::Close, &ids);
    if let Some(file) = &tab.file {
        ui.separator();
        if menu_item(ui, Icon::Copy, "Copy path") {
            actions.push(Action::Copy(file.path.display().to_string()));
        }
        if menu_item(ui, Icon::FolderOpen, "Show in folder") {
            actions.push(Action::Reveal(file.path.clone()));
        }
    }
}

fn tab_button(
    ui: &mut Ui,
    tab: &QueryTab,
    active: bool,
    color: Option<egui::Color32>,
    actions: &mut Vec<Action>,
) -> egui::Response {
    let palette = Palette::current(ui.ctx());
    let height = ui.available_height().max(36.0);
    // A dot after the title: changes the script's file does not have.
    let title = if tab.unsaved() {
        format!("{} ●", tab.title)
    } else {
        tab.title.clone()
    };
    let title_galley = widgets::elided(ui, &title, theme::medium(12.5), palette.text, 170.0);
    let width = 14.0 + 16.0 + 8.0 + title_galley.size().x + 8.0 + 18.0 + 10.0;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let painter = ui.painter();

    if active {
        painter.rect_filled(rect, 0.0, palette.window);
        painter.hline(
            rect.x_range(),
            rect.top() + 1.0,
            Stroke::new(2.0, palette.accent),
        );
    } else if response.hovered() {
        painter.rect_filled(rect, 0.0, palette.surface_hover);
    }
    painter.vline(
        rect.right() - 0.5,
        rect.y_range(),
        Stroke::new(1.0, palette.outline),
    );

    let center = rect.center().y;
    let mut x = rect.left() + 14.0;
    let icon = if tab.data().is_some() {
        Icon::Table
    } else {
        Icon::FileCode
    };
    let tint = color.unwrap_or(if active { palette.accent } else { palette.dim });
    widgets::paint_icon(
        ui,
        icon,
        egui::Rect::from_center_size(egui::pos2(x + 7.0, center), Vec2::splat(14.0)),
        tint,
    );
    x += 22.0;
    let text_color = if active {
        palette.text
    } else {
        palette.secondary
    };
    painter.galley(
        egui::pos2(x, center - title_galley.size().y / 2.0),
        title_galley.clone(),
        text_color,
    );
    x += title_galley.size().x + 8.0;

    let close_rect = egui::Rect::from_center_size(egui::pos2(x + 9.0, center), Vec2::splat(18.0));
    let close = ui.interact(
        close_rect,
        ui.id().with(("close-tab", tab.id)),
        Sense::click(),
    );
    if tab.running.is_some() {
        ui.put(
            close_rect,
            egui::Spinner::new().size(12.0).color(palette.accent),
        );
    } else if active || response.hovered() || close.hovered() {
        if close.hovered() {
            ui.painter()
                .rect_filled(close_rect, CornerRadius::same(4), palette.surface_active);
        }
        widgets::paint_icon(ui, Icon::Close, close_rect.shrink(3.0), palette.secondary);
    }
    if close.clicked() || response.middle_clicked() {
        actions.push(Action::CloseTab(tab.id));
    } else if response.clicked() {
        actions.push(Action::SelectTab(tab.id));
    }
    response
}

/// Intervals offered for reading a tab's rows again on their own.
pub const AUTO_REFRESH: [(u64, &str); 7] = [
    (5, "5 seconds"),
    (10, "10 seconds"),
    (30, "30 seconds"),
    (60, "1 minute"),
    (300, "5 minutes"),
    (900, "15 minutes"),
    (3600, "1 hour"),
];

/// Picks the interval a tab's rows are read again on.
pub fn auto_refresh(ui: &mut Ui, tab: &QueryTab, actions: &mut Vec<Action>) {
    let every = tab.auto_refresh.map(|(every, _)| every.as_secs());
    let selected = every
        .and_then(|secs| AUTO_REFRESH.iter().find(|(s, _)| *s == secs))
        .map_or("Auto-refresh off", |(_, label)| label);
    egui::ComboBox::from_id_salt(("auto-refresh", tab.id))
        .selected_text(RichText::new(selected).font(theme::medium(12.5)))
        .width(130.0)
        .show_ui(ui, |ui| {
            if ui.selectable_label(every.is_none(), "Off").clicked() {
                actions.push(Action::SetAutoRefresh(tab.id, None));
            }
            for (secs, label) in AUTO_REFRESH {
                if ui.selectable_label(every == Some(secs), label).clicked() {
                    actions.push(Action::SetAutoRefresh(
                        tab.id,
                        Some(std::time::Duration::from_secs(secs)),
                    ));
                }
            }
        })
        .response
        .on_hover_text("Read the rows again on their own, as long as no cell is changed");
}

/// Right-click menu of the empty part of the tab strip.
fn strip_menu(ui: &mut Ui, workspace: &Workspace, actions: &mut Vec<Action>) {
    let tabs = &workspace.tabs;
    if menu_item(ui, Icon::Close, "Close saved") {
        let saved = tabs.iter().filter(|t| !t.unsaved()).map(|t| t.id);
        actions.push(Action::CloseTabs(saved.collect()));
    }
    if menu_item(ui, Icon::Close, "Close all") {
        actions.push(Action::CloseTabs(tabs.iter().map(|t| t.id).collect()));
    }
}

/// The bar above an editor: connection, run buttons.
pub fn toolbar(
    ui: &mut Ui,
    tab: &QueryTab,
    profiles: &[ConnectionProfile],
    explorer: &Explorer,
    language: violet_core::Language,
    actions: &mut Vec<Action>,
) {
    let palette = Palette::current(ui.ctx());
    if let Some(view) = tab.data() {
        data_toolbar(ui, tab, view, profiles, explorer, language, actions);
        return;
    }
    ui.horizontal_centered(|ui| {
        ui.add_space(10.0);
        let running = tab.running.is_some();
        let run_tip = format!(
            "Run statement ({})",
            ui.ctx()
                .format_shortcut(&shortcuts::get(Command::RunStatement))
        );
        let response = ui
            .add_enabled_ui(!running, |ui| {
                widgets::button(ui, Tone::Primary, Some(Icon::Play), "Run")
            })
            .inner;
        if response.on_hover_text(run_tip).clicked() {
            actions.push(Action::Run(tab.id, RunScope::Statement));
        }
        let script_tip = format!(
            "Run script ({})",
            ui.ctx()
                .format_shortcut(&shortcuts::get(Command::RunScript))
        );
        let response = ui
            .add_enabled_ui(!running, |ui| {
                widgets::button(ui, Tone::Secondary, Some(Icon::FileCode), "Run script")
            })
            .inner;
        if response.on_hover_text(script_tip).clicked() {
            actions.push(Action::Run(tab.id, RunScope::Script));
        }
        // SQL and MongoDB explain a query. Redis has no plans: its button
        // profiles the key of a command.
        let redis = language == violet_core::Language::Redis;
        let (button, tip) = if redis {
            (
                "Analyze",
                "The type, size, encoding and time to live of the key the command uses",
            )
        } else {
            (
                "Explain",
                "How the server runs the statement under the cursor",
            )
        };
        let explain = ui
            .add_enabled_ui(!running, |ui| {
                widgets::button(ui, Tone::Secondary, Some(Icon::Zap), button)
            })
            .inner
            .on_hover_text(tip);
        {
            egui::Popup::menu(&explain).show(|ui| {
                let ctx = ui.ctx().clone();
                let analyze = if language == violet_core::Language::Sql {
                    "Explain analyze (writes rolled back)"
                } else {
                    "Explain analyze (reads only)"
                };
                let items = [
                    (
                        Icon::Zap,
                        if redis {
                            "Profile the key"
                        } else {
                            "Explain plan"
                        },
                        shortcuts::get(Command::Explain),
                        RunScope::Explain,
                    ),
                    (
                        Icon::Clock,
                        analyze,
                        shortcuts::get(Command::ExplainAnalyze),
                        RunScope::ExplainAnalyze,
                    ),
                ];
                for (icon, label, shortcut, scope) in
                    items.into_iter().take(if redis { 1 } else { 2 })
                {
                    if mode_item(ui, icon, label, &ctx.format_shortcut(&shortcut)) {
                        actions.push(Action::Run(tab.id, scope));
                    }
                }
                // Only Postgres counts pages and can leave the clock out.
                let postgres = tab
                    .connection
                    .and_then(|id| profiles.iter().find(|profile| profile.id == id))
                    .is_some_and(|profile| {
                        crate::dialect::Family::of(profile.driver.as_str())
                            == crate::dialect::Family::Postgres
                    });
                if postgres {
                    ui.separator();
                    for (flag, label, on, tip) in [
                        (
                            ExplainFlag::Buffers,
                            "Buffers",
                            tab.explain.buffers,
                            "Pages hit, read and written by each step (analyze)",
                        ),
                        (
                            ExplainFlag::Timing,
                            "Timing",
                            tab.explain.timing,
                            "A clock reading per step; off, analyze costs less but shows no times",
                        ),
                    ] {
                        let mut value = on;
                        if ui.checkbox(&mut value, label).on_hover_text(tip).changed() {
                            actions.push(Action::ToggleExplain(tab.id, flag));
                        }
                    }
                }
            });
        }
        let cancel_tip = format!(
            "Cancel ({})",
            ui.ctx().format_shortcut(&shortcuts::get(Command::Cancel))
        );
        if ui
            .add_enabled_ui(running, |ui| {
                widgets::icon_button(ui, Icon::Stop, &cancel_tip)
            })
            .inner
            .clicked()
        {
            actions.push(Action::Cancel(tab.id));
        }
        let format_tip = format!(
            "Format the selection, or the whole script ({})",
            ui.ctx().format_shortcut(&shortcuts::get(Command::Format))
        );
        if widgets::icon_button(ui, Icon::Function, &format_tip).clicked() {
            actions.push(Action::FormatSql(tab.id));
        }
        let ai = widgets::icon_button(ui, Icon::Sparkles, "Ask AI");
        egui::Popup::menu(&ai).show(|ui| {
            use super::ai_flow::Mode;
            let failed = super::results::fixable(tab);
            let write = ui.ctx().format_shortcut(&shortcuts::get(Command::AskAi));
            if mode_item(ui, Icon::Sparkles, "Write a query…", &write) {
                actions.push(Action::AskAi(tab.id, Mode::Write));
            }
            if mode_item(ui, Icon::Info, "Explain the statement", "") {
                actions.push(Action::AskAi(tab.id, Mode::Explain));
            }
            if ui
                .add_enabled_ui(failed, |ui| {
                    mode_item(ui, Icon::CircleAlert, "Fix the failed statement", "")
                })
                .inner
            {
                actions.push(Action::AskAi(tab.id, Mode::Fix));
            }
        });
        let find_tip = format!(
            "Find ({}), replace ({})",
            ui.ctx().format_shortcut(&shortcuts::get(Command::Find)),
            ui.ctx().format_shortcut(&shortcuts::get(Command::Replace))
        );
        if widgets::icon_button(ui, Icon::Search, &find_tip).clicked() {
            actions.push(Action::Find(tab.id, false));
        }
        let save_tip = match &tab.file {
            Some(file) => format!(
                "Save ({})\n{}",
                ui.ctx().format_shortcut(&shortcuts::get(Command::Save)),
                file.path.display()
            ),
            None => format!(
                "Save script ({})",
                ui.ctx().format_shortcut(&shortcuts::get(Command::Save))
            ),
        };
        let save = widgets::icon_button(ui, Icon::Save, &save_tip);
        if save.clicked() {
            actions.push(Action::SaveScript(tab.id));
        }
        save.context_menu(|ui| {
            if ui.button("Save with comment…").clicked() {
                actions.push(Action::CommentSave(tab.id));
            }
            let label = format!(
                "Save as… ({})",
                ui.ctx().format_shortcut(&shortcuts::get(Command::SaveAs))
            );
            if ui.button(label).clicked() {
                actions.push(Action::SaveScriptAs(tab.id));
            }
            let label = format!(
                "Open… ({})",
                ui.ctx().format_shortcut(&shortcuts::get(Command::Open))
            );
            if ui.button(label).clicked() {
                actions.push(Action::OpenScriptFile);
            }
        });
        transaction_controls(ui, tab, explorer, language, actions);

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(10.0);
            connection_picker(ui, tab, profiles, explorer, actions);
            // A narrow editor, beside the agent panel say, keeps the picker
            // and drops its label rather than draw over the buttons.
            if ui.available_width() > 120.0 {
                ui.label(RichText::new("Connection").color(palette.dim));
            }
            let history_tip = format!(
                "Query history ({})",
                ui.ctx().format_shortcut(&shortcuts::get(Command::History))
            );
            if ui.available_width() > 36.0
                && widgets::icon_button(ui, Icon::Clock, &history_tip).clicked()
            {
                actions.push(Action::OpenHistory);
            }
        });
    });
}

/// The tab's connection in auto-commit or manual commit, and while a
/// transaction is open, Commit and Rollback.
fn transaction_controls(
    ui: &mut Ui,
    tab: &QueryTab,
    explorer: &Explorer,
    language: violet_core::Language,
    actions: &mut Vec<Action>,
) {
    // Transactions are SQL's.
    if language != violet_core::Language::Sql {
        return;
    }
    let Some(id) = tab.connection.filter(|id| explorer.link(*id).is_online()) else {
        return;
    };
    let state = explorer.transaction(id);
    ui.add_space(4.0);
    let mut manual = state.manual;
    let switch =
        ui.scope(|ui| widgets::segmented(ui, &mut manual, &[(false, "Auto"), (true, "Manual")]));
    if switch.inner {
        actions.push(Action::Transact(id, TxCommand::AutoCommit(!manual)));
    }
    switch.response.on_hover_text(
        "Auto: auto-commit, each statement is committed as it runs.\n\
         Manual: changes wait in a transaction until you commit or roll them back.",
    );
    if !state.manual && !state.open {
        return;
    }
    // Ending it while a statement runs would race that statement.
    let idle = tab.running.is_none();
    let label = match state.writes {
        0 => "Commit".to_owned(),
        n => format!("Commit ({n})"),
    };
    let commit = ui
        .add_enabled_ui(idle && state.open, |ui| {
            widgets::button(ui, Tone::Secondary, Some(Icon::Check), &label)
        })
        .inner;
    let tip = if state.open {
        "Make the transaction's changes permanent"
    } else {
        "No transaction is open: the next change opens one"
    };
    if commit.on_hover_text(tip).clicked() {
        actions.push(Action::Transact(id, TxCommand::Commit));
    }
    if ui
        .add_enabled_ui(idle && state.open, |ui| {
            widgets::icon_button(ui, Icon::Undo, "Roll back: undo the transaction's changes")
        })
        .inner
        .clicked()
    {
        actions.push(Action::Transact(id, TxCommand::Rollback));
    }
}

/// A menu entry with its shortcut on the right.
fn mode_item(ui: &mut Ui, icon: Icon, label: &str, shortcut: &str) -> bool {
    let palette = Palette::current(ui.ctx());
    ui.add(
        egui::Button::image_and_text(icon.image(palette.secondary, 14.0), label)
            .shortcut_text(RichText::new(shortcut).color(palette.dim))
            .frame(false)
            .min_size(Vec2::new(250.0, 26.0)),
    )
    .clicked()
}

/// A data tab's bar: refresh, stop, and what is being browsed.
fn data_toolbar(
    ui: &mut Ui,
    tab: &QueryTab,
    view: &DataView,
    profiles: &[ConnectionProfile],
    explorer: &Explorer,
    language: violet_core::Language,
    actions: &mut Vec<Action>,
) {
    let palette = Palette::current(ui.ctx());
    ui.horizontal_centered(|ui| {
        ui.add_space(10.0);
        let running = tab.running.is_some();
        let refresh = ui
            .add_enabled_ui(!running, |ui| {
                widgets::button(ui, Tone::Primary, Some(Icon::Refresh), "Refresh")
            })
            .inner;
        if refresh
            .on_hover_text("Read the rows again from the server, past the cache")
            .clicked()
        {
            actions.push(Action::RefreshTab(tab.id));
        }
        auto_refresh(ui, tab, actions);
        let cancel_tip = format!(
            "Cancel ({})",
            ui.ctx().format_shortcut(&shortcuts::get(Command::Cancel))
        );
        if ui
            .add_enabled_ui(running, |ui| {
                widgets::icon_button(ui, Icon::Stop, &cancel_tip)
            })
            .inner
            .clicked()
        {
            actions.push(Action::Cancel(tab.id));
        }
        match view.subtype {
            Some(_) => {
                if widgets::icon_button(ui, Icon::Terminal, "Open this command in a Redis editor")
                    .clicked()
                {
                    let select =
                        violet_lang::redis::actions::select(&view.schema).unwrap_or_default();
                    actions.push(Action::OpenEditor {
                        connection: tab.connection,
                        sql: format!("{select}\n{}\n", tab.sql),
                    });
                }
            }
            None => {
                if widgets::icon_button(ui, Icon::Terminal, "Open this query in a SQL editor")
                    .clicked()
                {
                    actions.push(Action::OpenEditor {
                        connection: tab.connection,
                        sql: format!("{};\n", tab.sql),
                    });
                }
            }
        }
        transaction_controls(ui, tab, explorer, language, actions);

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(12.0);
            let connection = tab
                .connection
                .and_then(|id| profiles.iter().find(|p| p.id == id))
                .map(ConnectionProfile::display_name)
                .unwrap_or_default();
            ui.label(RichText::new(connection).color(palette.dim));
            let (name, icon) = match &view.subtype {
                Some(subtype) => (
                    format!("{} · {} · {subtype}", view.schema, view.relation),
                    Icon::for_subtype(Some(subtype)),
                ),
                None => (format!("{}.{}", view.schema, view.relation), Icon::Table),
            };
            ui.label(
                RichText::new(name)
                    .font(theme::mono(12.5))
                    .color(palette.secondary),
            );
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
            widgets::paint_icon(ui, icon, rect, palette.accent);
        });
    });
}

/// DBeaver's filter box: a `WHERE` condition applied on Enter.
pub fn filter_bar(ui: &mut Ui, tab: &mut QueryTab, actions: &mut Vec<Action>) {
    let palette = Palette::current(ui.ctx());
    let id = tab.id;
    let Some(view) = tab.data_mut() else {
        return;
    };
    ui.horizontal_centered(|ui| {
        ui.add_space(12.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
        let active = !view.applied.is_empty();
        widgets::paint_icon(
            ui,
            Icon::Funnel,
            rect,
            if active { palette.accent } else { palette.dim },
        );
        // A key's fields or members are matched with a glob, by the
        // types Redis scans.
        let (word, hint) = match view.subtype.as_deref() {
            None => (
                "WHERE",
                "Filter rows, e.g. id > 10 AND name ILIKE 'a%'  —  press Enter",
            ),
            Some("hash") => ("MATCH", "Match fields, e.g. name*  —  press Enter"),
            Some("set" | "zset") => ("MATCH", "Match members, e.g. user:*  —  press Enter"),
            Some(_) => {
                ui.label(
                    RichText::new("Only hashes, sets and sorted sets can be filtered")
                        .color(palette.dim),
                );
                return;
            }
        };
        ui.label(
            RichText::new(word)
                .font(theme::mono(12.0))
                .color(palette.syntax.keyword),
        );
        let changed = view.filter.trim() != view.applied;
        let width = (ui.available_width() - 120.0).max(120.0);
        let response = ui.add(
            egui::TextEdit::singleline(&mut view.filter)
                .id_salt(("filter", id))
                .hint_text(hint)
                .font(theme::mono(12.5))
                .frame(egui::Frame::NONE)
                .desired_width(width),
        );
        if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
            actions.push(Action::ApplyFilter(id));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(10.0);
            if (active || !view.filter.is_empty())
                && widgets::icon_button(ui, Icon::Close, "Clear the filter").clicked()
            {
                actions.push(Action::ClearFilter(id));
            }
            if changed
                && widgets::icon_button(ui, Icon::Check, "Apply the filter (Enter)").clicked()
            {
                actions.push(Action::ApplyFilter(id));
            }
        });
    });
}

fn connection_picker(
    ui: &mut Ui,
    tab: &QueryTab,
    profiles: &[ConnectionProfile],
    explorer: &Explorer,
    actions: &mut Vec<Action>,
) {
    let palette = Palette::current(ui.ctx());
    let selected = tab
        .connection
        .and_then(|id| profiles.iter().find(|profile| profile.id == id))
        .map_or_else(|| "Choose…".to_owned(), ConnectionProfile::display_name);
    egui::ComboBox::from_id_salt(("tab-connection", tab.id))
        .selected_text(RichText::new(selected).font(theme::medium(12.5)))
        .width(200.0)
        .show_ui(ui, |ui| {
            for profile in profiles {
                let online = explorer.link(profile.id).is_online();
                let dot = if online { "●  " } else { "○  " };
                let text =
                    RichText::new(format!("{dot}{}", profile.display_name())).color(if online {
                        palette.text
                    } else {
                        palette.secondary
                    });
                if ui
                    .selectable_label(tab.connection == Some(profile.id), text)
                    .clicked()
                {
                    actions.push(Action::SetTabConnection(tab.id, Some(profile.id)));
                }
            }
            if profiles.is_empty() {
                ui.label(RichText::new("No connections").color(palette.dim));
            }
        });
}

/// What the status bar's round trip stands for.
pub fn health_card(metrics: &crate::metrics::Metrics, sessions: usize) -> String {
    let ms = |duration: Option<std::time::Duration>| {
        duration.map_or("-".to_owned(), |d| {
            format!("{:.1} ms", d.as_secs_f64() * 1000.0)
        })
    };
    let latency = &metrics.latency;
    let mut lines = vec![
        format!(
            "Round trip: last {}, average {}, best {}, worst {}",
            ms(latency.last()),
            ms(latency.average()),
            ms(latency.min()),
            ms(latency.max())
        ),
        format!("Jitter: {}", ms(latency.jitter())),
    ];
    if let Some(connect) = metrics.connect_time {
        lines.push(format!("Connected in {}", format_duration(connect)));
    }
    if let Some(online) = metrics.online_for(std::time::Instant::now()) {
        lines.push(format!("Online for {}", format_duration(online)));
    }
    lines.push(format!(
        "{} reconnects, {} lost connections this run",
        metrics.reconnects(),
        metrics.drops
    ));
    lines.push(format!(
        "{sessions} open session{}; Violet keeps one per database and no pool",
        if sessions == 1 { "" } else { "s" }
    ));
    lines.join("\n")
}

/// The strip along the bottom of the window.
pub fn status_bar(
    ui: &mut Ui,
    tab: Option<&QueryTab>,
    profiles: &[ConnectionProfile],
    explorer: &Explorer,
) {
    let palette = Palette::current(ui.ctx());
    ui.horizontal_centered(|ui| {
        ui.add_space(12.0);
        ui.spacing_mut().item_spacing.x = 6.0;
        let connection: Option<(ConnectionId, &ConnectionProfile)> = tab
            .and_then(|tab| tab.connection)
            .and_then(|id| profiles.iter().find(|p| p.id == id).map(|p| (id, p)));
        let small = |text: String, color| RichText::new(text).size(11.5).color(color);
        match connection {
            Some((id, profile)) => {
                let (color, state) = match explorer.link(id) {
                    Link::Online(server) => (
                        palette.success,
                        format!("{} · {}", server.version, server.database),
                    ),
                    Link::Connecting => (palette.warning, "Connecting…".to_owned()),
                    Link::Failed(_) => (palette.danger, "Connection failed".to_owned()),
                    Link::Offline => (palette.dim, "Disconnected".to_owned()),
                };
                let metrics = explorer.metrics.get(&id);
                let stuck = metrics.is_some_and(crate::metrics::Metrics::not_answering);
                let color = if stuck && explorer.link(id).is_online() {
                    palette.warning
                } else {
                    color
                };
                widgets::dot(ui, color, 3.5);
                ui.label(small(profile.display_name(), palette.secondary));
                ui.label(small(state, palette.dim));
                if explorer.link(id).is_online()
                    && let Some(metrics) = metrics
                {
                    let (text, level) = if stuck {
                        ("Not answering".to_owned(), palette.warning)
                    } else {
                        match metrics.latency.last() {
                            Some(rtt) => (
                                format!("{} ms", rtt.as_millis().max(1)),
                                match rtt.as_millis() {
                                    0..=99 => palette.dim,
                                    100..=299 => palette.warning,
                                    _ => palette.danger,
                                },
                            ),
                            None => ("…".to_owned(), palette.dim),
                        }
                    };
                    let sessions = 1 + explorer
                        .opened
                        .values()
                        .filter(|(parent, _)| *parent == id)
                        .count();
                    ui.label(small(format!("· {text}"), level))
                        .on_hover_text(health_card(metrics, sessions));
                }
                let transaction = explorer.transaction(id);
                if transaction.open {
                    let text = match transaction.writes {
                        0 => "· Transaction open".to_owned(),
                        1 => "· Transaction open, 1 change not committed".to_owned(),
                        n => format!("· Transaction open, {n} changes not committed"),
                    };
                    ui.label(small(text, palette.warning));
                } else if transaction.manual {
                    ui.label(small("· Manual commit".to_owned(), palette.dim));
                }
            }
            None => {
                ui.label(small("No connection selected".to_owned(), palette.dim));
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(12.0);
            ui.label(small(
                format!("Violet {}", env!("CARGO_PKG_VERSION")),
                palette.dim,
            ));
            if let Some(super::workspace::Outcome::Done { output, .. }) =
                tab.and_then(|tab| tab.outcome.as_ref())
            {
                let rows: usize = output.sets.iter().map(|set| set.rows.len()).sum();
                ui.label(small(
                    format!(
                        "{} rows · {}",
                        thousands(rows),
                        format_duration(output.elapsed)
                    ),
                    palette.secondary,
                ));
            }
        });
    });
}

/// Shown when no tab is open.
pub fn welcome(
    ui: &mut Ui,
    profiles: &[ConnectionProfile],
    explorer: &Explorer,
    uri: &mut String,
    actions: &mut Vec<Action>,
) {
    let palette = Palette::current(ui.ctx());
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() * 0.14).max(32.0));
                let (logo, _) = ui.allocate_exact_size(Vec2::splat(64.0), Sense::hover());
                ui.painter()
                    .rect_filled(logo, CornerRadius::same(18), palette.accent);
                widgets::paint_icon(ui, Icon::Logo, logo.shrink(14.0), palette.on_accent);
                ui.add_space(14.0);
                ui.label(
                    RichText::new("Violet")
                        .font(theme::bold(30.0))
                        .color(palette.text),
                );
                ui.label(
                    RichText::new("A fast, modern client for every database.")
                        .size(15.0)
                        .color(palette.secondary),
                );
                ui.add_space(22.0);

                let width = 2.0 * 160.0 + 10.0;
                ui.allocate_ui_with_layout(
                    Vec2::new(width, 32.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        if widgets::button(ui, Tone::Primary, Some(Icon::Plus), "New connection")
                            .clicked()
                        {
                            actions.push(Action::NewConnection);
                        }
                        if widgets::button(
                            ui,
                            Tone::Secondary,
                            Some(Icon::Terminal),
                            "Open SQL editor",
                        )
                        .clicked()
                        {
                            actions.push(Action::OpenEditor {
                                connection: profiles.first().map(|p| p.id),
                                sql: String::new(),
                            });
                        }
                    },
                );

                // A connection string opens the form filled in.
                ui.add_space(14.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(width + 120.0, 32.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        let masked = uri.contains('@');
                        let input = ui.add_sized(
                            [width + 120.0 - 80.0, 30.0],
                            widgets::text_input(
                                uri,
                                "…or paste a connection string: redis://, postgres://",
                            )
                            .password(masked),
                        );
                        let entered = input.lost_focus()
                            && ui.input(|input| input.key_pressed(egui::Key::Enter));
                        if (widgets::button(ui, Tone::Secondary, Some(Icon::Link), "Open")
                            .clicked()
                            || entered)
                            && !uri.trim().is_empty()
                        {
                            actions.push(Action::NewConnectionFromUri(std::mem::take(uri)));
                        }
                    },
                );

                if !profiles.is_empty() {
                    ui.add_space(36.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(560.0, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            widgets::caption(ui, "Connections");
                            ui.add_space(6.0);
                            for profile in profiles.iter().take(6) {
                                connection_card(ui, profile, explorer, actions);
                            }
                        },
                    );
                }

                ui.add_space(36.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(560.0, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        widgets::caption(ui, "Shortcuts");
                        ui.add_space(6.0);
                        let ctx = ui.ctx().clone();
                        egui::Grid::new("shortcuts")
                            .num_columns(2)
                            .spacing([40.0, 8.0])
                            .show(ui, |ui| {
                                for (label, shortcut) in [
                                    (
                                        "Run statement under cursor",
                                        shortcuts::get(Command::RunStatement),
                                    ),
                                    ("Run whole script", shortcuts::get(Command::RunScript)),
                                    ("Cancel running query", shortcuts::get(Command::Cancel)),
                                    ("Explain the statement", shortcuts::get(Command::Explain)),
                                    ("Query history", shortcuts::get(Command::History)),
                                    ("New SQL editor", shortcuts::get(Command::NewEditor)),
                                    ("New connection", shortcuts::get(Command::NewConnection)),
                                    ("Close tab", shortcuts::get(Command::CloseTab)),
                                    ("Toggle sidebar", shortcuts::get(Command::ToggleSidebar)),
                                ] {
                                    ui.label(RichText::new(label).color(palette.secondary));
                                    widgets::pill(
                                        ui,
                                        &ctx.format_shortcut(&shortcut),
                                        palette.text,
                                        palette.surface_hover,
                                    );
                                    ui.end_row();
                                }
                            });
                    },
                );
                ui.add_space(32.0);
            });
        });
}

fn connection_card(
    ui: &mut Ui,
    profile: &ConnectionProfile,
    explorer: &Explorer,
    actions: &mut Vec<Action>,
) {
    let palette = Palette::current(ui.ctx());
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 52.0), Sense::click());
    let hovered = response.hovered();
    ui.painter().rect(
        rect,
        CornerRadius::same(10),
        if hovered {
            palette.surface_hover
        } else {
            palette.surface
        },
        Stroke::new(
            1.0,
            if hovered {
                palette.accent.gamma_multiply(0.6)
            } else {
                palette.outline
            },
        ),
        egui::StrokeKind::Inside,
    );
    let tag = profile.color.map_or(palette.accent, theme::tag);
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 28.0, rect.center().y),
        Vec2::splat(32.0),
    );
    ui.painter()
        .rect_filled(icon_rect, CornerRadius::same(8), tag.gamma_multiply(0.16));
    widgets::paint_icon(ui, Icon::Database, icon_rect.shrink(8.0), tag);

    let text_left = rect.left() + 54.0;
    let name_rect = egui::Rect::from_min_max(
        egui::pos2(text_left, rect.top() + 8.0),
        egui::pos2(rect.right() - 120.0, rect.center().y + 1.0),
    );
    widgets::paint_text(
        ui,
        name_rect,
        Align2::LEFT_CENTER,
        &profile.display_name(),
        theme::semibold(13.5),
        palette.text,
    );
    let detail = if profile.is_file() {
        profile.host.clone()
    } else {
        format!(
            "{}@{}:{}/{}",
            profile.username, profile.host, profile.port, profile.database
        )
    };
    let detail_rect = egui::Rect::from_min_max(
        egui::pos2(text_left, rect.center().y),
        egui::pos2(rect.right() - 120.0, rect.bottom() - 8.0),
    );
    widgets::paint_text(
        ui,
        detail_rect,
        Align2::LEFT_CENTER,
        &detail,
        theme::mono(11.5),
        palette.dim,
    );

    let (label, color) = match explorer.link(profile.id) {
        Link::Online(_) => ("Connected", palette.success),
        Link::Connecting => ("Connecting…", palette.warning),
        Link::Failed(_) => ("Failed", palette.danger),
        Link::Offline => ("Open", palette.secondary),
    };
    let label_rect = egui::Rect::from_min_max(
        egui::pos2(rect.right() - 110.0, rect.top()),
        egui::pos2(rect.right() - 16.0, rect.bottom()),
    );
    widgets::paint_text(
        ui,
        label_rect,
        Align2::RIGHT_CENTER,
        label,
        theme::medium(12.5),
        color,
    );

    if response.clicked() {
        if !explorer.link(profile.id).is_online() {
            actions.push(Action::Connect(profile.id));
        }
        actions.push(Action::OpenEditor {
            connection: Some(profile.id),
            sql: String::new(),
        });
    }
    ui.add_space(8.0);
}

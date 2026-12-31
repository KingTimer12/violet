//! Picking the schemas a database shows in the tree, or the databases a
//! connection shows. The choice is a `ui::catalog_flow::Chooser`,
//! kept in the settings.

use std::collections::BTreeSet;

use higanbana_gpui::components::{
    Button, Checkbox, Component, ComponentSize, Dialog, DialogSize, Input, Variant,
};
use higanbana_gpui::prelude::*;
use higanbana_gpui::scroll;
use violet_core::{ConnectionId, Language};

use super::Shell;
use crate::ui::catalog_flow::Chooser;
use crate::ui::state::{Explorer, Loadable, TreeFilter};

/// The dialog, and its filter box, which is always there.
#[derive(Default)]
pub struct ChooserDialog {
    pub(super) choice: Option<Chooser>,
    pub(super) filter: TextInputState,
}

impl Shell {
    pub(super) fn choose_schemas(&mut self, session: ConnectionId) {
        let Some(Loadable::Ready(all)) = self.explorer.schemas.get(&session) else {
            self.info("The schemas are still loading.");
            return;
        };
        let Some(scope) = self.explorer.schema_scope(session) else {
            return;
        };
        let picked = self.settings.schema_filters.get(&scope).cloned();
        self.chooser = ChooserDialog {
            choice: Some(Chooser::new(
                TreeFilter::Schemas,
                scope,
                all.to_vec(),
                picked,
            )),
            filter: TextInputState::default(),
        };
    }

    pub(super) fn choose_databases(&mut self, parent: ConnectionId) {
        let list = if self.language(parent) == Language::Redis {
            self.explorer.schemas.get(&parent)
        } else {
            self.explorer.databases.get(&parent)
        };
        let Some(Loadable::Ready(all)) = list else {
            self.info("The databases are still loading.");
            return;
        };
        let scope = Explorer::database_scope(parent);
        let picked = self.settings.database_filters.get(&scope).cloned();
        self.chooser = ChooserDialog {
            choice: Some(Chooser::new(
                TreeFilter::Databases,
                scope,
                all.to_vec(),
                picked,
            )),
            filter: TextInputState::default(),
        };
    }

    /// Keeps the schemas or databases picked; `None` shows them all.
    pub(super) fn set_tree_filter(
        &mut self,
        kind: TreeFilter,
        scope: &str,
        picked: Option<BTreeSet<String>>,
    ) {
        let (kept, shown) = match kind {
            TreeFilter::Schemas => (
                &mut self.settings.schema_filters,
                &mut self.explorer.schema_filters,
            ),
            TreeFilter::Databases => (
                &mut self.settings.database_filters,
                &mut self.explorer.database_filters,
            ),
        };
        match picked {
            Some(picked) => {
                kept.insert(scope.to_owned(), picked);
            }
            None => {
                kept.remove(scope);
            }
        }
        shown.clone_from(kept);
        self.save_settings();
        self.rebuild_tree();
    }

    pub(super) fn save_choice(&mut self) {
        if self
            .chooser
            .choice
            .as_ref()
            .is_none_or(|choice| choice.picked.is_empty())
        {
            return;
        }
        if let Some(choice) = self.chooser.choice.take() {
            self.set_tree_filter(choice.kind, &choice.scope, choice.choice());
        }
    }

    pub(super) fn chooser_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let dialog = Dialog::new("tree-chooser", self.chooser.choice.is_some())
            .size(DialogSize::Sm)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.chooser.choice = None;
                }
                cx.notify();
            });
        let Some(choice) = &self.chooser.choice else {
            return dialog.render(cx);
        };
        let (title, noun, hide) = choice.wording();
        let quick = |id: &'static str, label: &'static str, change: fn(&mut Chooser)| {
            Button::new(id, label)
                .variant(Variant::Ghost)
                .size(ComponentSize::Sm)
                .on_click(move |shell: &mut Self, _, cx| {
                    if let Some(choice) = &mut shell.chooser.choice {
                        change(choice);
                    }
                    cx.notify();
                })
        };
        let buttons = div()
            .gap(4.0)
            .child(
                quick("choose-all", "All", |choice| {
                    choice.picked = choice.all.iter().cloned().collect();
                })
                .render(cx),
            )
            .child(quick("choose-none", "None", |choice| choice.picked.clear()).render(cx))
            .child(quick("choose-hide", hide, Chooser::hide_system).render(cx));
        let mut list = div().flex_col().gap(6.0).py(2.0);
        for (index, name) in choice.shown().enumerate() {
            let picked = name.clone();
            list = list.child(
                Checkbox::new(("choose", index), choice.picked.contains(name))
                    .label(name.clone())
                    .on_change(move |shell: &mut Self, on, cx| {
                        if let Some(choice) = &mut shell.chooser.choice {
                            if on {
                                choice.picked.insert(picked.clone());
                            } else {
                                choice.picked.remove(&picked);
                            }
                        }
                        cx.notify();
                    })
                    .render(cx),
            );
        }
        let body = div()
            .flex_col()
            .gap(10.0)
            .child(
                Input::new("choose-filter", &self.chooser.filter, |shell: &mut Self| {
                    &mut shell.chooser.filter
                })
                .placeholder(format!("Filter {noun}"))
                .on_change(|shell: &mut Self, filter, cx| {
                    if let Some(choice) = &mut shell.chooser.choice {
                        filter.clone_into(&mut choice.filter);
                    }
                    cx.notify();
                })
                .render(cx),
            )
            .child(buttons)
            .child(scroll("choose-list").h(300.0).child(list));
        dialog
            .initial_focus("choose-filter")
            .title(title)
            .description(format!(
                "{} of {} picked. The others only leave the tree: the editor still reaches them.",
                choice.picked.len(),
                choice.all.len()
            ) + if choice.picked.is_empty() {
                " Pick at least one."
            } else {
                ""
            })
            .child(body)
            .cancel(
                Button::new("choose-cancel", "Cancel")
                    .variant(Variant::Ghost)
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.chooser.choice = None;
                        cx.notify();
                    }),
            )
            .primary(
                Button::new("choose-save", "Save")
                    .disabled(choice.picked.is_empty())
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.save_choice();
                        cx.notify();
                    }),
            )
            .render(cx)
    }
}

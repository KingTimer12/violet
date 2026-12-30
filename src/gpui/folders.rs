//! The folders saved connections are filed in: made, renamed, deleted, and
//! what moves between them.

use higanbana_gpui::components::{DropPosition, MenuItem, NodeId};
use violet_core::ConnectionId;

use super::Shell;
use super::tree::NodeKey;

/// `name` inside folder `parent`, empty for the top level.
fn folder_path(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    }
}

impl Shell {
    pub(super) fn create_connection_folder(
        &mut self,
        parent: &str,
        name: &str,
    ) -> Result<(), String> {
        let path = self.free_folder(parent, name)?;
        self.services
            .profiles
            .add_folder(&path)
            .map_err(|error| error.to_string())?;
        self.rebuild_tree();
        self.expand(self.tree.folder_node(parent));
        Ok(())
    }

    pub(super) fn rename_connection_folder(&mut self, from: &str, name: &str) -> Result<(), String> {
        let parent = violet_app::parent_folder(from);
        if folder_path(parent, name) == from {
            return Ok(());
        }
        let to = self.free_folder(parent, name)?;
        self.refile_folder(from, &to)
    }

    /// The path of a folder `name` in `parent`, when it can be made.
    fn free_folder(&self, parent: &str, name: &str) -> Result<String, String> {
        if name.is_empty() {
            return Err("Type a name.".into());
        }
        if name.contains(['/', '\\']) {
            return Err("A folder name cannot hold / or \\.".into());
        }
        let path = folder_path(parent, name);
        if self.services.profiles.folders().contains(&path) {
            return Err("There is a folder with this name here.".into());
        }
        Ok(path)
    }

    /// Gives a folder another path. The nodes in it are new ones to the
    /// tree: those that were open open again.
    fn refile_folder(&mut self, from: &str, to: &str) -> Result<(), String> {
        let within = format!("{from}/");
        let open: Vec<String> = self
            .services
            .profiles
            .folders()
            .into_iter()
            .filter(|path| path == from || path.starts_with(&within))
            .filter(|path| {
                self.tree
                    .folder_node(path)
                    .is_some_and(|node| self.tree_state.is_expanded(node))
            })
            .collect();
        self.services
            .profiles
            .rename_folder(from, to)
            .map_err(|error| error.to_string())?;
        self.rebuild_tree();
        for path in open {
            let moved = format!("{to}{}", &path[from.len()..]);
            self.expand(self.tree.folder_node(&moved));
        }
        Ok(())
    }

    fn delete_connection_folder(&mut self, folder: &str) {
        if let Err(error) = self.services.profiles.delete_folder(folder) {
            self.fail("Could not delete the folder", error.to_string());
        }
        self.rebuild_tree();
    }

    fn move_connection(&mut self, id: ConnectionId, folder: &str) {
        if let Err(error) = self.services.profiles.move_to_folder(id, folder) {
            self.fail("Could not move the connection", error.to_string());
        }
        self.rebuild_tree();
    }

    fn move_connection_folder(&mut self, folder: &str, parent: &str) {
        let Some(to) = violet_app::moved_folder(folder, parent) else {
            return;
        };
        if self.services.profiles.folders().contains(&to) {
            self.info("There is a folder with this name there");
        } else if let Err(error) = self.refile_folder(folder, &to) {
            self.fail("Could not move the folder", error);
        }
    }

    /// Nodes dropped on another: connections and their folders move to the
    /// folder it is or is in, scripts within their connection.
    pub(super) fn drop_nodes(&mut self, dragged: &[NodeId], target: NodeId, at: DropPosition) {
        let folder = match self.tree.key(target) {
            // Folders are listed by name: anywhere on one is in it, but
            // what is somewhere in it already leaves it by its edges.
            Some(NodeKey::ConnectionFolder(path)) => {
                let within = format!("{path}/");
                let inside = dragged.iter().any(|node| match self.tree.key(*node) {
                    Some(NodeKey::Connection(id)) => self
                        .services
                        .profiles
                        .get(*id)
                        .is_some_and(|profile| {
                            profile.folder == *path || profile.folder.starts_with(&within)
                        }),
                    Some(NodeKey::ConnectionFolder(folder)) => folder.starts_with(&within),
                    _ => false,
                });
                if inside && at != DropPosition::Inside {
                    violet_app::parent_folder(path).to_owned()
                } else {
                    path.clone()
                }
            }
            Some(NodeKey::Connection(id)) => match self.services.profiles.get(*id) {
                Some(profile) => profile.folder.clone(),
                None => return,
            },
            _ => return self.drop_scripts(dragged, target),
        };
        self.file_nodes(dragged, &folder);
    }

    /// Moves the connections and folders of `dragged` to `folder`, or to the
    /// top level when it is empty.
    pub(super) fn file_nodes(&mut self, dragged: &[NodeId], folder: &str) {
        let keys: Vec<NodeKey> = dragged
            .iter()
            .filter_map(|node| self.tree.key(*node).cloned())
            .collect();
        for key in keys {
            match key {
                NodeKey::Connection(id)
                    if self
                        .services
                        .profiles
                        .get(id)
                        .is_some_and(|profile| profile.folder != folder) =>
                {
                    self.move_connection(id, folder);
                }
                NodeKey::ConnectionFolder(path) => self.move_connection_folder(&path, folder),
                _ => {}
            }
        }
    }

    /// The context menu of a folder of connections.
    pub(super) fn folder_items(&self, folder: &str) -> Vec<MenuItem<Self>> {
        let action = |label: &'static str, f: fn(&mut Self, &str)| {
            let folder = folder.to_owned();
            MenuItem::action(label, move |shell: &mut Self, _| f(shell, &folder))
        };
        vec![
            action("New subfolder…", |shell, folder| {
                shell.ask_connection_folder(folder);
            })
            .icon("folder"),
            action("Rename…", |shell, folder| shell.ask_rename_folder(folder)).icon("pencil"),
            action("Delete", |shell, folder| shell.delete_connection_folder(folder))
                .icon("trash-2"),
        ]
    }

    /// The folders a connection can move to, as a submenu.
    pub(super) fn move_menu(&self, id: ConnectionId) -> MenuItem<Self> {
        let current = self
            .services
            .profiles
            .get(id)
            .map_or("", |profile| profile.folder.as_str());
        let mut items = Vec::new();
        if !current.is_empty() {
            items.push(
                MenuItem::action("(root)", move |shell: &mut Self, _| {
                    shell.move_connection(id, "");
                })
                .icon("database"),
            );
        }
        for folder in self.services.profiles.folders() {
            if folder != current {
                items.push(
                    MenuItem::action(folder.clone(), move |shell: &mut Self, _| {
                        shell.move_connection(id, &folder);
                    })
                    .icon("folder"),
                );
            }
        }
        items.push(
            MenuItem::action("New folder…", |shell: &mut Self, _| {
                shell.ask_connection_folder("");
            })
            .icon("plus"),
        );
        MenuItem::submenu("Move to folder", items).icon("folder")
    }
}

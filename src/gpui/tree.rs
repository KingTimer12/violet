//! The sidebar's tree as data for `TreeView`: connections, their schemas and
//! the objects of each schema, with a stable `NodeId` for each.
//!
//! The model is rebuilt from the shell's state when something in it changes
//! (`generation` goes up); the `TreeView` flattens it only then.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use higanbana_gpui::components::{Children, NodeId, NodeStatus};
use violet_core::{ConnectionId, ConnectionProfile, DbObject, ObjectKind};
use violet_storage::{SavedScript, ScriptFolder};

use crate::ui::state::{Explorer, Link, Loadable};

/// What a node stands for.
#[derive(Debug, Clone)]
pub enum NodeKey {
    Connection(ConnectionId),
    Schema(ConnectionId, String),
    Object(ConnectionId, DbObject),
    /// The scripts saved for a connection, and the database it is on.
    Scripts(ConnectionId, String),
    ScriptFolder(ScriptFolder),
    Script(SavedScript),
    /// Why a connection has nothing else to show, beside its scripts.
    Failure(ConnectionId),
}

/// The scripts to list, and the connections they are saved for.
#[derive(Default)]
pub struct Saved<'a> {
    pub scripts: &'a [SavedScript],
    pub folders: &'a [ScriptFolder],
    pub profiles: &'a [ConnectionProfile],
}

impl NodeKey {
    pub fn connection(&self) -> ConnectionId {
        match self {
            Self::Connection(id)
            | Self::Schema(id, _)
            | Self::Object(id, _)
            | Self::Scripts(id, _)
            | Self::Failure(id) => *id,
            Self::ScriptFolder(folder) => folder.connection,
            Self::Script(script) => script.connection,
        }
    }
}

/// The children of a node that has any way to expand.
#[derive(Debug, Clone)]
enum Branch {
    Loading,
    Error(String),
    Nodes(Vec<NodeId>),
}

#[derive(Debug, Default)]
pub struct TreeModel {
    pub roots: Vec<NodeId>,
    branches: HashMap<NodeId, Branch>,
    names: HashMap<NodeId, String>,
    keys: HashMap<NodeId, NodeKey>,
    status: HashMap<NodeId, NodeStatus>,
    /// Bumped by the shell on each rebuild, for `TreeView::generation`.
    pub generation: u64,
}

impl TreeModel {
    /// Builds the tree of `connections` (id and display name, in order).
    pub fn build(
        connections: &[(ConnectionId, String)],
        explorer: &Explorer,
        saved: &Saved<'_>,
        generation: u64,
    ) -> Self {
        let mut model = Self {
            generation,
            ..Self::default()
        };
        for (id, name) in connections {
            let root = model.add(NodeKey::Connection(*id), name.clone());
            model.roots.push(root);
            let (status, branch) = match explorer.link(*id) {
                Link::Offline => (NodeStatus::Idle, Branch::Nodes(Vec::new())),
                Link::Connecting => (NodeStatus::Connecting, Branch::Loading),
                Link::Failed(error) => (NodeStatus::Error, Branch::Error(error.clone())),
                Link::Online { .. } => match explorer.schemas.get(id) {
                    None | Some(Loadable::Idle | Loadable::Loading) => {
                        (NodeStatus::Connected, Branch::Loading)
                    }
                    Some(Loadable::Failed(error)) => {
                        (NodeStatus::Connected, Branch::Error(error.clone()))
                    }
                    Some(Loadable::Ready(schemas)) => {
                        let mut kids = Vec::with_capacity(schemas.len());
                        for schema in schemas.iter() {
                            kids.push(model.schema(*id, schema, explorer));
                        }
                        (NodeStatus::Connected, Branch::Nodes(kids))
                    }
                },
            };
            model.status.insert(root, status);
            let branch = model.with_scripts(*id, branch, explorer, saved);
            model.branches.insert(root, branch);
        }
        model
    }

    /// `branch` with the connection's scripts first. They show whether it is
    /// connected or not, so a failure becomes a row beside them.
    fn with_scripts(
        &mut self,
        id: ConnectionId,
        branch: Branch,
        explorer: &Explorer,
        saved: &Saved<'_>,
    ) -> Branch {
        let any = saved.scripts.iter().any(|s| s.connection == id)
            || saved.folders.iter().any(|f| f.connection == id);
        if !any || matches!(branch, Branch::Loading) {
            return branch;
        }
        let own = match explorer.link(id) {
            Link::Online(server) => server.database.clone(),
            _ => saved
                .profiles
                .iter()
                .find(|profile| profile.id == id)
                .map(|profile| profile.database.clone())
                .unwrap_or_default(),
        };
        let node = self.add(NodeKey::Scripts(id, own.clone()), "Scripts".to_owned());
        let kids = self.script_level(id, &own, None, "", saved);
        self.branches.insert(node, Branch::Nodes(kids));
        let mut nodes = vec![node];
        match branch {
            Branch::Nodes(kids) => nodes.extend(kids),
            Branch::Error(error) => nodes.push(self.add(NodeKey::Failure(id), error)),
            Branch::Loading => {}
        }
        Branch::Nodes(nodes)
    }

    /// The folders, then the scripts, in `folder` of `database` (of every
    /// database at the top). Those of another database than the
    /// connection's say which.
    fn script_level(
        &mut self,
        id: ConnectionId,
        own: &str,
        database: Option<&str>,
        folder: &str,
        saved: &Saved<'_>,
    ) -> Vec<NodeId> {
        let here = |connection: ConnectionId, name: &str| {
            connection == id && database.is_none_or(|database| database == name)
        };
        let label = |name: &str, database: &str| {
            if database == own {
                name.to_owned()
            } else {
                format!("{name} · {database}")
            }
        };
        let mut nodes = Vec::new();
        for child in saved.folders.iter().filter(|child| {
            here(child.connection, &child.database)
                && violet_app::parent_folder(&child.folder) == folder
        }) {
            let name = child.folder.rsplit('/').next().unwrap_or(&child.folder);
            let node = self.add(
                NodeKey::ScriptFolder(child.clone()),
                label(name, &child.database),
            );
            let kids = self.script_level(id, own, Some(&child.database), &child.folder, saved);
            self.branches.insert(node, Branch::Nodes(kids));
            nodes.push(node);
        }
        for script in saved.scripts.iter().filter(|script| {
            here(script.connection, &script.database) && script.folder == folder
        }) {
            nodes.push(self.add(
                NodeKey::Script(script.clone()),
                label(&script.name, &script.database),
            ));
        }
        nodes
    }

    fn schema(&mut self, id: ConnectionId, schema: &str, explorer: &Explorer) -> NodeId {
        let key = self.add(NodeKey::Schema(id, schema.to_owned()), schema.to_owned());
        let branch = match explorer.objects.get(&(id, schema.to_owned())) {
            None | Some(Loadable::Idle | Loadable::Loading) => Branch::Loading,
            Some(Loadable::Failed(error)) => Branch::Error(error.clone()),
            Some(Loadable::Ready(objects)) => Branch::Nodes(
                objects
                    .iter()
                    .map(|object| self.add(NodeKey::Object(id, object.clone()), object.name.clone()))
                    .collect(),
            ),
        };
        self.branches.insert(key, branch);
        key
    }

    fn add(&mut self, key: NodeKey, name: String) -> NodeId {
        let mut hasher = DefaultHasher::new();
        match &key {
            NodeKey::Connection(id) => (0u8, id).hash(&mut hasher),
            NodeKey::Schema(id, schema) => (1u8, id, schema).hash(&mut hasher),
            NodeKey::Object(id, object) => {
                (2u8, id, &object.schema, &object.name, object.kind, &object.subtype)
                    .hash(&mut hasher);
            }
            NodeKey::Scripts(id, _) => (3u8, id).hash(&mut hasher),
            NodeKey::ScriptFolder(folder) => {
                (4u8, folder.connection, &folder.database, &folder.folder).hash(&mut hasher);
            }
            NodeKey::Script(script) => (5u8, &script.path).hash(&mut hasher),
            NodeKey::Failure(id) => (6u8, id).hash(&mut hasher),
        }
        let mut id = hasher.finish();
        // Overloaded functions share name and kind: probe for a free id.
        while self.keys.contains_key(&id) {
            id = id.wrapping_add(1);
        }
        self.names.insert(id, name);
        self.keys.insert(id, key);
        id
    }

    pub fn children(&self, id: NodeId) -> Children<'_> {
        match self.branches.get(&id) {
            None => Children::Leaf,
            Some(Branch::Loading) => Children::Loading,
            Some(Branch::Error(message)) => Children::Error(message),
            Some(Branch::Nodes(kids)) => Children::Nodes(kids),
        }
    }

    pub fn name(&self, id: NodeId) -> &str {
        self.names.get(&id).map_or("", String::as_str)
    }

    pub fn key(&self, id: NodeId) -> Option<&NodeKey> {
        self.keys.get(&id)
    }

    pub fn status(&self, id: NodeId) -> Option<NodeStatus> {
        self.status.get(&id).copied()
    }

    /// The node of a connection.
    pub fn connection_node(&self, connection: ConnectionId) -> Option<NodeId> {
        self.roots
            .iter()
            .copied()
            .find(|id| matches!(self.keys.get(id), Some(NodeKey::Connection(c)) if *c == connection))
    }

    /// The node of a schema.
    pub fn schema_node(&self, connection: ConnectionId, schema: &str) -> Option<NodeId> {
        self.keys.iter().find_map(|(id, key)| match key {
            NodeKey::Schema(c, s) if *c == connection && s == schema => Some(*id),
            _ => None,
        })
    }

    /// The node of a connection's scripts, or of one of their folders.
    pub fn scripts_node(&self, id: ConnectionId, database: &str, folder: &str) -> Option<NodeId> {
        self.keys.iter().find_map(|(node, key)| {
            let found = match key {
                NodeKey::Scripts(owner, _) => *owner == id && folder.is_empty(),
                NodeKey::ScriptFolder(at) => {
                    at.connection == id && at.database == database && at.folder == folder
                }
                _ => false,
            };
            found.then_some(*node)
        })
    }

    /// The icon of a node.
    pub fn icon(&self, id: NodeId) -> Option<&'static str> {
        Some(match self.keys.get(&id)? {
            NodeKey::Connection(_) => "database",
            NodeKey::Schema(..) => "layers",
            NodeKey::Scripts(..) | NodeKey::ScriptFolder(_) => "folder",
            NodeKey::Script(_) => "file-code",
            NodeKey::Failure(_) => "circle-alert",
            NodeKey::Object(_, object) => match object.kind {
                ObjectKind::View | ObjectKind::MaterializedView => "eye",
                ObjectKind::Function => "braces",
                ObjectKind::Sequence => "hash",
                ObjectKind::Key => "key",
                ObjectKind::Table | ObjectKind::ForeignTable => "table",
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(schema: &str, name: &str, kind: ObjectKind) -> DbObject {
        DbObject {
            schema: schema.into(),
            name: name.into(),
            kind,
            comment: None,
            estimated_rows: None,
            subtype: None,
            detail: None,
        }
    }

    fn online(explorer: &mut Explorer, id: ConnectionId, schemas: &[&str], objects: Vec<DbObject>) {
        let server = violet_core::ServerInfo {
            version: "Test 1".into(),
            database: "db".into(),
            user: "me".into(),
        };
        explorer.links.insert(id, Link::Online(server));
        let schemas: Vec<String> = schemas.iter().map(|s| (*s).to_owned()).collect();
        explorer
            .schemas
            .insert(id, Loadable::Ready(schemas.into()));
        explorer.objects_loaded(
            id,
            "public".into(),
            Ok(objects.into()),
            std::time::Instant::now(),
        );
    }

    #[test]
    fn offline_connections_are_roots_without_children() {
        let a = ConnectionId::new();
        let model = TreeModel::build(&[(a, "A".into())], &Explorer::default(), &Saved::default(), 1);
        assert_eq!(model.roots.len(), 1);
        assert_eq!(model.status(model.roots[0]), Some(NodeStatus::Idle));
        assert_eq!(model.children(model.roots[0]), Children::Nodes(&[]));
    }

    #[test]
    fn an_online_connection_lists_schemas_then_objects() {
        let a = ConnectionId::new();
        let mut nodes = Explorer::default();
        online(
            &mut nodes,
            a,
            &["public", "audit"],
            vec![object("public", "users", ObjectKind::Table)],
        );
        let model = TreeModel::build(&[(a, "A".into())], &nodes, &Saved::default(), 1);
        let Children::Nodes(schemas) = model.children(model.roots[0]) else {
            panic!("schemas");
        };
        assert_eq!(schemas.len(), 2);
        let public = schemas[0];
        assert_eq!(model.name(public), "public");
        let Children::Nodes(objects) = model.children(public) else {
            panic!("objects");
        };
        assert_eq!(model.name(objects[0]), "users");
        assert_eq!(model.icon(objects[0]), Some("table"));
        // `audit` was never listed: it shows the loading row.
        assert_eq!(model.children(schemas[1]), Children::Loading);
        assert_eq!(model.schema_node(a, "audit"), Some(schemas[1]));
    }

    #[test]
    fn overloaded_functions_get_distinct_ids() {
        let a = ConnectionId::new();
        let f = object("public", "f", ObjectKind::Function);
        let mut nodes = Explorer::default();
        online(&mut nodes, a, &["public"], vec![f.clone(), f]);
        let model = TreeModel::build(&[(a, "A".into())], &nodes, &Saved::default(), 1);
        let Children::Nodes(schemas) = model.children(model.roots[0]) else {
            panic!();
        };
        let Children::Nodes(objects) = model.children(schemas[0]) else {
            panic!();
        };
        assert_ne!(objects[0], objects[1]);
    }

    #[test]
    fn failures_and_connecting_have_their_own_rows() {
        let (a, b) = (ConnectionId::new(), ConnectionId::new());
        let mut nodes = Explorer::default();
        nodes.links.insert(a, Link::Connecting);
        nodes.links.insert(b, Link::Failed("refused".into()));
        let model = TreeModel::build(&[(a, "A".into()), (b, "B".into())], &nodes, &Saved::default(), 1);
        assert_eq!(model.children(model.roots[0]), Children::Loading);
        assert_eq!(model.children(model.roots[1]), Children::Error("refused"));
        assert_eq!(model.status(model.roots[1]), Some(NodeStatus::Error));
    }

    #[test]
    fn a_schema_that_did_not_load_says_why() {
        let a = ConnectionId::new();
        let mut nodes = Explorer::default();
        online(&mut nodes, a, &["public"], Vec::new());
        nodes
            .objects
            .insert((a, "public".into()), Loadable::Failed("denied".into()));
        let model = TreeModel::build(&[(a, "A".into())], &nodes, &Saved::default(), 1);
        let public = model.schema_node(a, "public").expect("the schema");
        assert_eq!(model.children(public), Children::Error("denied"));
    }
}

//! The sidebar's tree as data for `TreeView`: connections in their folders,
//! their schemas, the objects of each schema by kind and the columns of each
//! relation, with a stable `NodeId` for each.
//!
//! The model is rebuilt from the shell's state when something in it changes
//! (`generation` goes up); the `TreeView` flattens it only then.

use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};

use higanbana_gpui::components::{ChildState, Children, NodeId, NodeStatus, matches_filter};
use higanbana_gpui::{Color, Theme, rgb};
use violet_core::{ColumnInfo, ConnectionId, ConnectionProfile, DbObject, Language, ObjectKind};
use violet_storage::{SavedScript, ScriptFolder};

use crate::dialect::Family;
use crate::ui::catalog_flow;
use crate::ui::sidebar::{compact_count, picked_databases};
use crate::ui::state::{Explorer, Folder, FolderItem, Link, Loadable};

/// What a node stands for.
#[derive(Debug, Clone)]
pub enum NodeKey {
    /// A folder of saved connections, by its `/`-separated path.
    ConnectionFolder(String),
    Connection(ConnectionId),
    /// A database of a connection that lists its server's, and the session
    /// on it once it has one: the connection's own, or one of its own.
    Database(ConnectionId, String, Option<ConnectionId>),
    /// How many databases the user's choice leaves out.
    HiddenDatabases(ConnectionId),
    /// A folder of a session's database, and what it lists.
    Folder(ConnectionId, Folder),
    Item(ConnectionId, Folder, FolderItem),
    /// What a folder with nothing in it shows.
    Nothing(ConnectionId, Folder),
    Schema(ConnectionId, String),
    /// The glob a key-value store's database lists its keys with.
    MatchKeys(ConnectionId, String),
    /// What it shows when the glob finds none, and when there are more.
    NoKeys(ConnectionId, String),
    MoreKeys(ConnectionId, String),
    /// A schema's objects of one kind.
    Group(ConnectionId, String, ObjectKind),
    Object(ConnectionId, DbObject),
    /// A column of the relation of that schema and name.
    Column(ConnectionId, String, String, ColumnInfo),
    /// The scripts saved for a connection, and the database it is on.
    Scripts(ConnectionId, String),
    ScriptFolder(ScriptFolder),
    Script(SavedScript),
}

/// The scripts to list, the connections they are saved for and the folders
/// those are filed in.
#[derive(Default)]
pub struct Saved<'a> {
    pub scripts: &'a [SavedScript],
    pub folders: &'a [ScriptFolder],
    pub profiles: &'a [ConnectionProfile],
    pub connection_folders: &'a [String],
}

impl NodeKey {
    /// The connection a node belongs to; folders of connections have none.
    pub fn connection(&self) -> Option<ConnectionId> {
        Some(match self {
            Self::ConnectionFolder(_) => return None,
            Self::Database(parent, _, session) => session.unwrap_or(*parent),
            Self::Connection(id)
            | Self::HiddenDatabases(id)
            | Self::Folder(id, _)
            | Self::Item(id, ..)
            | Self::Nothing(id, _)
            | Self::Schema(id, _)
            | Self::MatchKeys(id, _)
            | Self::NoKeys(id, _)
            | Self::MoreKeys(id, _)
            | Self::Group(id, ..)
            | Self::Object(id, _)
            | Self::Column(id, ..)
            | Self::Scripts(id, _) => *id,
            Self::ScriptFolder(folder) => folder.connection,
            Self::Script(script) => script.connection,
        })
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
    /// The colour tags of connections.
    tags: HashMap<NodeId, [u8; 3]>,
    /// What is shown, dimmed, at the right of a node.
    details: HashMap<NodeId, String>,
    /// What the server of a connection says of itself, or why it failed.
    links: HashMap<NodeId, String>,
    /// What is still coming (`None`), or why it did not, above the children
    /// a node already has.
    notes: HashMap<NodeId, Option<String>>,
    /// Schemas that are databases, as MySQL's are.
    databases: HashSet<NodeId>,
    /// The database of a key-value store its editors are on.
    own: HashSet<NodeId>,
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
        model.roots = model.connection_level("", connections, explorer, saved);
        model
    }

    /// The folders in `parent`, then its connections.
    fn connection_level(
        &mut self,
        parent: &str,
        connections: &[(ConnectionId, String)],
        explorer: &Explorer,
        saved: &Saved<'_>,
    ) -> Vec<NodeId> {
        let mut nodes = Vec::new();
        for folder in saved
            .connection_folders
            .iter()
            .filter(|folder| violet_app::parent_folder(folder) == parent)
        {
            let name = folder.rsplit('/').next().unwrap_or(folder);
            let node = self.add(NodeKey::ConnectionFolder(folder.clone()), name.to_owned());
            let prefix = format!("{folder}/");
            let count = saved
                .profiles
                .iter()
                .filter(|profile| profile.folder == *folder || profile.folder.starts_with(&prefix))
                .count();
            self.details.insert(node, count.to_string());
            let kids = self.connection_level(folder, connections, explorer, saved);
            self.branches.insert(node, Branch::Nodes(kids));
            nodes.push(node);
        }
        let model = self;
        for (id, name) in connections {
            let profile = saved.profiles.iter().find(|profile| profile.id == *id);
            if profile.map_or("", |profile| profile.folder.as_str()) != parent {
                continue;
            }
            let root = model.add(NodeKey::Connection(*id), name.clone());
            nodes.push(root);
            let (status, branch) = match explorer.link(*id) {
                Link::Offline => (NodeStatus::Idle, Branch::Nodes(Vec::new())),
                Link::Connecting => (NodeStatus::Connecting, Branch::Loading),
                Link::Failed(error) => (NodeStatus::Error, Branch::Error(error.clone())),
                Link::Online(_) => (
                    NodeStatus::Connected,
                    model.connected(root, *id, profile, explorer),
                ),
            };
            model.status.insert(root, status);
            match explorer.link(*id) {
                Link::Online(server) => {
                    let tip = format!(
                        "{} · {} as {}",
                        server.version, server.database, server.user
                    );
                    model.links.insert(root, tip);
                }
                Link::Failed(error) => {
                    model.links.insert(root, error.clone());
                }
                Link::Offline | Link::Connecting => {}
            }
            if let Some(profile) = profile {
                model.details.insert(root, profile.address());
                if let Some(tag) = profile.color {
                    model.tags.insert(root, tag);
                }
            }
            let branch = model.with_scripts(root, *id, branch, explorer, saved);
            model.branches.insert(root, branch);
        }
        nodes
    }

    /// What a connected connection holds: every database on the server, when
    /// it lists them; else its own database's folders straight away.
    fn connected(
        &mut self,
        root: NodeId,
        id: ConnectionId,
        profile: Option<&ConnectionProfile>,
        explorer: &Explorer,
    ) -> Branch {
        let driver = profile.map_or("", |profile| profile.driver.as_str());
        let family = Family::of(driver);
        if explorer.language(driver) == Language::Redis {
            return match explorer.schemas.get(&id) {
                None | Some(Loadable::Idle | Loadable::Loading) => Branch::Loading,
                Some(Loadable::Failed(error)) => Branch::Error(error.clone()),
                Some(Loadable::Ready(all)) => Branch::Nodes(
                    picked_databases(explorer, id, all)
                        .into_iter()
                        .map(|name| self.keyspace(id, name, explorer))
                        .collect(),
                ),
            };
        }
        let listed = profile
            .filter(|profile| profile.show_all_databases)
            .and_then(|_| explorer.databases.get(&id));
        match listed {
            None => Branch::Nodes(self.folders(root, id, family, explorer)),
            Some(Loadable::Idle | Loadable::Loading) => Branch::Loading,
            Some(Loadable::Failed(error)) => Branch::Error(error.clone()),
            Some(Loadable::Ready(all)) => {
                let picked = explorer.database_filters.get(&Explorer::database_scope(id));
                let mut kids: Vec<_> = all
                    .iter()
                    .filter(|name| picked.is_none_or(|picked| picked.contains(*name)))
                    .map(|name| self.database(id, name, family, explorer))
                    .collect();
                let hidden = all.len() - kids.len();
                if hidden > 0 {
                    let noun = if hidden == 1 { "database" } else { "databases" };
                    kids.push(self.add(
                        NodeKey::HiddenDatabases(id),
                        format!("{hidden} hidden {noun}"),
                    ));
                }
                Branch::Nodes(kids)
            }
        }
    }

    /// A database of connection `parent`. Its own is browsed on the
    /// connection's session; any other has a session of its own.
    fn database(
        &mut self,
        parent: ConnectionId,
        name: &str,
        family: Family,
        explorer: &Explorer,
    ) -> NodeId {
        let own = matches!(
            explorer.link(parent),
            Link::Online(server) if server.database == name
        );
        let session = if own {
            Some(parent)
        } else {
            explorer.opened(parent, name)
        };
        let key = NodeKey::Database(parent, name.to_owned(), session);
        let node = self.add(key, name.to_owned());
        let link = session.map_or(&Link::Offline, |id| explorer.link(id));
        let (status, branch) = match (session, link) {
            (Some(id), Link::Online(_)) => (
                NodeStatus::Connected,
                Branch::Nodes(self.folders(node, id, family, explorer)),
            ),
            (_, Link::Connecting) => (NodeStatus::Connecting, Branch::Loading),
            (_, Link::Failed(error)) => {
                self.links.insert(node, error.clone());
                (NodeStatus::Error, Branch::Error(error.clone()))
            }
            _ => (NodeStatus::Idle, Branch::Nodes(Vec::new())),
        };
        self.status.insert(node, status);
        self.branches.insert(node, branch);
        node
    }

    /// The folders of session `id`'s database, below `host`, as DBeaver
    /// lays them out.
    fn folders(
        &mut self,
        host: NodeId,
        id: ConnectionId,
        family: Family,
        explorer: &Explorer,
    ) -> Vec<NodeId> {
        let mut nodes = Vec::new();
        for folder in catalog_flow::folders(family) {
            if *folder != Folder::Schemas {
                nodes.push(self.folder(id, *folder, explorer));
            } else if family == Family::MySql {
                nodes.extend(self.databases_inline(host, id, explorer));
            } else {
                nodes.push(self.schemas_folder(id, explorer));
            }
        }
        nodes
    }

    /// MySQL's schemas are its databases: the session's own one shows its
    /// objects straight away; without one, every database shows. What is
    /// not there yet is told on `host`.
    fn databases_inline(
        &mut self,
        host: NodeId,
        id: ConnectionId,
        explorer: &Explorer,
    ) -> Vec<NodeId> {
        let note = match explorer.schemas.get(&id) {
            None | Some(Loadable::Idle | Loadable::Loading) => None,
            Some(Loadable::Failed(error)) => Some(error.clone()),
            Some(Loadable::Ready(schemas)) => match &schemas[..] {
                [database] => match explorer.objects.get(&(id, database.clone())) {
                    None | Some(Loadable::Idle | Loadable::Loading) => None,
                    Some(Loadable::Failed(error)) => Some(error.clone()),
                    Some(Loadable::Ready(objects)) => {
                        return self.groups(id, database, objects, explorer);
                    }
                },
                schemas => {
                    return schemas
                        .iter()
                        .map(|name| self.schema_database(id, name, explorer))
                        .collect();
                }
            },
        };
        self.notes.insert(host, note);
        Vec::new()
    }

    /// A schema shown as the database it is.
    fn schema_database(&mut self, id: ConnectionId, name: &str, explorer: &Explorer) -> NodeId {
        let node = self.schema(id, name, explorer);
        self.databases.insert(node);
        node
    }

    /// A key-value store's database: the glob its keys are listed with,
    /// then the keys read so far.
    fn keyspace(&mut self, id: ConnectionId, name: &str, explorer: &Explorer) -> NodeId {
        let entry = (id, name.to_owned());
        let node = self.add(NodeKey::Schema(id, name.to_owned()), name.to_owned());
        self.databases.insert(node);
        if matches!(explorer.link(id), Link::Online(server) if server.database == name) {
            self.own.insert(node);
        }
        let Some(keys) = explorer
            .keys
            .get(&entry)
            .filter(|keys| keys.listed || keys.error.is_some())
        else {
            self.branches.insert(node, Branch::Loading);
            return node;
        };
        let more = keys.next.is_some();
        self.details.insert(
            node,
            format!("{}{}", keys.list.len(), if more { "+" } else { "" }),
        );
        let glob = match keys.glob() {
            all if all == "*" => "Match keys, e.g. user:*".to_owned(),
            glob => glob,
        };
        let mut kids = vec![self.add(NodeKey::MatchKeys(id, entry.1.clone()), glob)];
        for object in keys.list.iter() {
            let kid = self.add(NodeKey::Object(id, object.clone()), object.name.clone());
            if let Some(size) = object.estimated_rows {
                self.details.insert(kid, compact_count(size));
            }
            kids.push(kid);
        }
        if let Some(error) = &keys.error {
            self.notes.insert(node, Some(error.clone()));
        } else if keys.loading {
            self.notes.insert(node, None);
        } else if keys.list.is_empty() {
            kids.push(self.add(
                NodeKey::NoKeys(id, entry.1.clone()),
                "No keys match".to_owned(),
            ));
        }
        if more && !keys.loading {
            kids.push(self.add(NodeKey::MoreKeys(id, entry.1), "Load more keys…".to_owned()));
        }
        self.branches.insert(node, Branch::Nodes(kids));
        node
    }

    /// The schemas picked for the database, or all.
    fn schemas_folder(&mut self, id: ConnectionId, explorer: &Explorer) -> NodeId {
        let node = self.add(
            NodeKey::Folder(id, Folder::Schemas),
            Folder::Schemas.label().to_owned(),
        );
        let picked = explorer
            .schema_scope(id)
            .and_then(|scope| explorer.schema_filters.get(&scope));
        let branch = match explorer.schemas.get(&id) {
            None | Some(Loadable::Idle | Loadable::Loading) => Branch::Loading,
            Some(Loadable::Failed(error)) => Branch::Error(error.clone()),
            Some(Loadable::Ready(all)) => {
                let kids: Vec<_> = all
                    .iter()
                    .filter(|schema| picked.is_none_or(|picked| picked.contains(*schema)))
                    .map(|schema| self.schema(id, schema, explorer))
                    .collect();
                let detail = if picked.is_some() {
                    self.links.insert(
                        node,
                        "Showing the schemas picked for this database".to_owned(),
                    );
                    format!("{} of {}", kids.len(), all.len())
                } else {
                    all.len().to_string()
                };
                self.details.insert(node, detail);
                Branch::Nodes(kids)
            }
        };
        self.branches.insert(node, branch);
        node
    }

    /// The triggers, roles or extensions folder, listed the first time it
    /// opens.
    fn folder(&mut self, id: ConnectionId, folder: Folder, explorer: &Explorer) -> NodeId {
        let node = self.add(NodeKey::Folder(id, folder), folder.label().to_owned());
        let branch = match explorer.folders.get(&(id, folder)) {
            None | Some(Loadable::Idle | Loadable::Loading) => Branch::Loading,
            Some(Loadable::Failed(error)) => Branch::Error(error.clone()),
            Some(Loadable::Ready(items)) => {
                self.details.insert(node, items.len().to_string());
                let mut kids = Vec::with_capacity(items.len().max(1));
                for item in items.iter() {
                    let kid = self.add(NodeKey::Item(id, folder, item.clone()), item.name.clone());
                    if let Some(detail) = &item.detail {
                        self.details.insert(kid, detail.clone());
                    }
                    kids.push(kid);
                }
                if kids.is_empty() {
                    kids.push(self.add(NodeKey::Nothing(id, folder), "None".to_owned()));
                }
                Branch::Nodes(kids)
            }
        };
        self.branches.insert(node, branch);
        node
    }

    /// `branch` with the connection's scripts first. They show whether it is
    /// connected or not, so a failure is told beside them.
    fn with_scripts(
        &mut self,
        root: NodeId,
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
        let count = saved.scripts.iter().filter(|s| s.connection == id).count();
        self.details.insert(node, count.to_string());
        let kids = self.script_level(id, &own, None, "", saved);
        self.branches.insert(node, Branch::Nodes(kids));
        let mut nodes = vec![node];
        match branch {
            Branch::Nodes(kids) => nodes.extend(kids),
            Branch::Error(error) => {
                self.notes.insert(root, Some(error));
            }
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
        let mut nodes = Vec::new();
        for child in saved.folders.iter().filter(|child| {
            here(child.connection, &child.database)
                && violet_app::parent_folder(&child.folder) == folder
        }) {
            let name = child.folder.rsplit('/').next().unwrap_or(&child.folder);
            let node = self.add(NodeKey::ScriptFolder(child.clone()), name.to_owned());
            let prefix = format!("{}/", child.folder);
            let count = saved
                .scripts
                .iter()
                .filter(|script| {
                    here(script.connection, &script.database)
                        && script.database == child.database
                        && (script.folder == child.folder || script.folder.starts_with(&prefix))
                })
                .count();
            let detail = if child.database == own {
                count.to_string()
            } else {
                format!("{} · {count}", child.database)
            };
            self.details.insert(node, detail);
            let kids = self.script_level(id, own, Some(&child.database), &child.folder, saved);
            self.branches.insert(node, Branch::Nodes(kids));
            nodes.push(node);
        }
        for script in saved
            .scripts
            .iter()
            .filter(|script| here(script.connection, &script.database) && script.folder == folder)
        {
            let node = self.add(NodeKey::Script(script.clone()), script.name.clone());
            self.say_database(node, own, &script.database);
            nodes.push(node);
        }
        nodes
    }

    /// Those of another database than the connection's say which.
    fn say_database(&mut self, node: NodeId, own: &str, database: &str) {
        if database != own {
            self.details.insert(node, database.to_owned());
        }
    }

    fn schema(&mut self, id: ConnectionId, schema: &str, explorer: &Explorer) -> NodeId {
        let key = self.add(NodeKey::Schema(id, schema.to_owned()), schema.to_owned());
        let branch = match explorer.objects.get(&(id, schema.to_owned())) {
            None | Some(Loadable::Idle | Loadable::Loading) => Branch::Loading,
            Some(Loadable::Failed(error)) => Branch::Error(error.clone()),
            Some(Loadable::Ready(objects)) => {
                Branch::Nodes(self.groups(id, schema, objects, explorer))
            }
        };
        self.branches.insert(key, branch);
        key
    }

    /// A schema's objects by kind.
    fn groups(
        &mut self,
        id: ConnectionId,
        schema: &str,
        objects: &[DbObject],
        explorer: &Explorer,
    ) -> Vec<NodeId> {
        // One pass sorts the objects into their groups.
        let mut groups: [Vec<&DbObject>; ObjectKind::ALL.len()] = Default::default();
        for object in objects {
            let group = ObjectKind::ALL
                .iter()
                .position(|kind| *kind == object.kind)
                .unwrap_or_default();
            groups[group].push(object);
        }
        let mut kids = Vec::new();
        for (kind, members) in ObjectKind::ALL.into_iter().zip(&groups) {
            if !members.is_empty() {
                kids.push(self.group(id, schema, kind, members, explorer));
            }
        }
        kids
    }

    /// A schema's objects of one kind.
    fn group(
        &mut self,
        id: ConnectionId,
        schema: &str,
        kind: ObjectKind,
        members: &[&DbObject],
        explorer: &Explorer,
    ) -> NodeId {
        let group = self.add(
            NodeKey::Group(id, schema.to_owned(), kind),
            kind.plural().to_owned(),
        );
        self.details.insert(group, members.len().to_string());
        let kids = members
            .iter()
            .map(|object| self.object(id, object, explorer))
            .collect();
        self.branches.insert(group, Branch::Nodes(kids));
        group
    }

    /// An object; a relation opens into its columns.
    fn object(&mut self, id: ConnectionId, object: &DbObject, explorer: &Explorer) -> NodeId {
        let node = self.add(NodeKey::Object(id, object.clone()), object.name.clone());
        if !object.kind.is_relation() {
            return node;
        }
        if let Some(rows) = object.estimated_rows {
            self.details.insert(node, compact_count(rows));
        }
        let relation = (id, object.schema.clone(), object.name.clone());
        let branch = match explorer.columns.get(&relation) {
            None | Some(Loadable::Idle | Loadable::Loading) => Branch::Loading,
            Some(Loadable::Failed(error)) => Branch::Error(error.clone()),
            Some(Loadable::Ready(columns)) => {
                let mut kids = Vec::with_capacity(columns.len());
                for column in columns.iter() {
                    let key = NodeKey::Column(
                        id,
                        object.schema.clone(),
                        object.name.clone(),
                        column.clone(),
                    );
                    let kid = self.add(key, column.name.clone());
                    self.details.insert(kid, column.data_type.clone());
                    kids.push(kid);
                }
                Branch::Nodes(kids)
            }
        };
        self.branches.insert(node, branch);
        node
    }

    fn add(&mut self, key: NodeKey, name: String) -> NodeId {
        let mut hasher = DefaultHasher::new();
        match &key {
            NodeKey::Connection(id) => (0u8, id).hash(&mut hasher),
            NodeKey::Schema(id, schema) => (1u8, id, schema).hash(&mut hasher),
            NodeKey::Object(id, object) => {
                (
                    2u8,
                    id,
                    &object.schema,
                    &object.name,
                    object.kind,
                    &object.subtype,
                )
                    .hash(&mut hasher);
            }
            NodeKey::Scripts(id, _) => (3u8, id).hash(&mut hasher),
            NodeKey::ScriptFolder(folder) => {
                (4u8, folder.connection, &folder.database, &folder.folder).hash(&mut hasher);
            }
            NodeKey::Script(script) => (5u8, &script.path).hash(&mut hasher),
            NodeKey::ConnectionFolder(folder) => (6u8, folder).hash(&mut hasher),
            NodeKey::Group(id, schema, kind) => (7u8, id, schema, kind).hash(&mut hasher),
            NodeKey::Column(id, schema, relation, column) => {
                (8u8, id, schema, relation, &column.name).hash(&mut hasher);
            }
            // Not its session, so that it stays open when it gets one.
            NodeKey::Database(parent, name, _) => (9u8, parent, name).hash(&mut hasher),
            NodeKey::HiddenDatabases(id) => (10u8, id).hash(&mut hasher),
            NodeKey::Folder(id, folder) => (11u8, id, folder).hash(&mut hasher),
            NodeKey::Item(id, folder, item) => {
                (12u8, id, folder, &item.name, &item.schema, &item.table).hash(&mut hasher);
            }
            NodeKey::Nothing(id, folder) => (13u8, id, folder).hash(&mut hasher),
            NodeKey::MatchKeys(id, schema) => (14u8, id, schema).hash(&mut hasher),
            NodeKey::NoKeys(id, schema) => (15u8, id, schema).hash(&mut hasher),
            NodeKey::MoreKeys(id, schema) => (16u8, id, schema).hash(&mut hasher),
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

    pub fn detail(&self, id: NodeId) -> Option<&str> {
        self.details.get(&id).map(String::as_str)
    }

    /// What hovering a node says.
    pub fn tip(&self, id: NodeId) -> Option<Cow<'_, str>> {
        match self.keys.get(&id)? {
            NodeKey::Connection(_) | NodeKey::Database(..) | NodeKey::Folder(..) => {
                self.links.get(&id).map(Into::into)
            }
            NodeKey::HiddenDatabases(..) => Some("Choose the databases to show".into()),
            NodeKey::Item(_, _, item) => match (&item.schema, &item.table) {
                (Some(schema), Some(table)) => Some(format!("On {schema}.{table}").into()),
                _ => None,
            },
            NodeKey::ConnectionFolder(folder) => Some(folder.into()),
            NodeKey::Object(_, object) if object.kind == ObjectKind::Key => {
                object.detail.as_ref().map(Into::into)
            }
            NodeKey::Object(_, object) => object.comment.as_ref().map(Into::into),
            NodeKey::Schema(..) if self.own.contains(&id) => Some("The editor's database".into()),
            NodeKey::MatchKeys(..) => Some("The glob the server matches keys with".into()),
            NodeKey::Column(.., column) => Some(column_tip(column).into()),
            NodeKey::Script(script) => Some(script_tip(script).into()),
            _ => None,
        }
    }

    /// Whether a click on the row, and not only on its chevron, opens it:
    /// not a relation, which shows its data, nor a connection still to be
    /// made.
    pub fn opens_on_click(&self, id: NodeId) -> bool {
        match self.keys.get(&id) {
            Some(NodeKey::Connection(_) | NodeKey::Database(..)) => {
                self.status(id) == Some(NodeStatus::Connected)
            }
            Some(NodeKey::Object(..)) => false,
            _ => true,
        }
    }

    pub fn child_state(&self, id: NodeId) -> Option<ChildState<'_>> {
        self.notes.get(&id).map(|note| match note {
            Some(error) => ChildState::Error(error),
            None => ChildState::Loading,
        })
    }

    pub fn key(&self, id: NodeId) -> Option<&NodeKey> {
        self.keys.get(&id)
    }

    pub fn status(&self, id: NodeId) -> Option<NodeStatus> {
        self.status.get(&id).copied()
    }

    /// The node of a connection.
    pub fn connection_node(&self, connection: ConnectionId) -> Option<NodeId> {
        self.find(|key| matches!(key, NodeKey::Connection(c) if *c == connection))
    }

    /// The node of a session: its connection, or the database it is on.
    pub fn session_node(&self, id: ConnectionId) -> Option<NodeId> {
        self.connection_node(id).or_else(|| {
            self.find(|key| matches!(key, NodeKey::Database(_, _, Some(session)) if *session == id))
        })
    }

    /// The node of a database of a connection.
    pub fn database_node(&self, parent: ConnectionId, name: &str) -> Option<NodeId> {
        self.find(|key| matches!(key, NodeKey::Database(p, n, _) if *p == parent && n == name))
    }

    /// The node of a folder of a session's database.
    #[cfg(test)]
    pub fn catalog_node(&self, id: ConnectionId, folder: Folder) -> Option<NodeId> {
        self.find(|key| matches!(key, NodeKey::Folder(c, f) if *c == id && *f == folder))
    }

    /// The node of a folder of connections.
    pub fn folder_node(&self, folder: &str) -> Option<NodeId> {
        self.find(|key| matches!(key, NodeKey::ConnectionFolder(path) if path == folder))
    }

    fn find(&self, wanted: impl Fn(&NodeKey) -> bool) -> Option<NodeId> {
        self.keys
            .iter()
            .find_map(|(node, key)| wanted(key).then_some(*node))
    }

    /// The nodes of a session's schemas.
    pub fn schema_nodes(&self, connection: ConnectionId) -> Vec<NodeId> {
        self.keys
            .iter()
            .filter(|(_, key)| matches!(key, NodeKey::Schema(c, _) if *c == connection))
            .map(|(node, _)| *node)
            .collect()
    }

    /// The node of a schema.
    pub fn schema_node(&self, connection: ConnectionId, schema: &str) -> Option<NodeId> {
        self.find(|key| matches!(key, NodeKey::Schema(c, s) if *c == connection && s == schema))
    }

    /// The node of a connection's scripts, or of one of their folders.
    pub fn scripts_node(&self, id: ConnectionId, database: &str, folder: &str) -> Option<NodeId> {
        self.find(|key| match key {
            NodeKey::Scripts(owner, _) => *owner == id && folder.is_empty(),
            NodeKey::ScriptFolder(at) => {
                at.connection == id && at.database == database && at.folder == folder
            }
            _ => false,
        })
    }

    /// Whether the filter box is after this node. What only holds others
    /// shows when one of them matches.
    pub fn matches(&self, id: NodeId, filter: &str) -> bool {
        // What is not listed yet may hold a match, and what stands for more
        // names stays, to ask for them.
        let more = match self.keys.get(&id) {
            Some(NodeKey::Connection(_)) => self.status(id) == Some(NodeStatus::Connected),
            Some(NodeKey::Schema(..)) => matches!(
                self.branches.get(&id),
                Some(Branch::Loading | Branch::Error(_))
            ),
            Some(NodeKey::MoreKeys(..) | NodeKey::HiddenDatabases(..)) => true,
            _ => false,
        };
        if more {
            return true;
        }
        matches!(
            self.keys.get(&id),
            Some(
                NodeKey::Connection(_)
                    | NodeKey::Database(..)
                    | NodeKey::Item(..)
                    | NodeKey::Schema(..)
                    | NodeKey::Object(..)
                    | NodeKey::Script(_)
            )
        ) && matches_filter(self.name(id), filter)
    }

    /// The colour of a node's icon, when it has one of its own.
    pub fn tint(&self, id: NodeId, theme: &Theme) -> Option<Color> {
        match self.keys.get(&id)? {
            NodeKey::Connection(_) => self
                .tags
                .get(&id)
                .map(|[r, g, b]| rgb(u32::from_be_bytes([0, *r, *g, *b]))),
            NodeKey::Column(.., column) if column.primary_key => Some(theme.warning),
            NodeKey::HiddenDatabases(..) | NodeKey::Nothing(..) | NodeKey::NoKeys(..) => {
                Some(super::theme::dim(theme))
            }
            NodeKey::MoreKeys(..) => Some(theme.primary),
            _ => None,
        }
    }

    /// The weight of a node's name: connections stand out, and each one's
    /// own database.
    pub fn weight(&self, id: NodeId) -> Option<u16> {
        match self.keys.get(&id)? {
            NodeKey::Connection(_) => Some(500),
            NodeKey::Database(parent, _, session) => (*session == Some(*parent)).then_some(500),
            NodeKey::Schema(..) => self.own.contains(&id).then_some(500),
            _ => None,
        }
    }

    /// The icon of a node; folders have one for when they are open.
    pub fn icon(&self, id: NodeId, open: bool) -> Option<&'static str> {
        Some(match self.keys.get(&id)? {
            NodeKey::Connection(_) | NodeKey::Database(..) => "database",
            NodeKey::HiddenDatabases(..) | NodeKey::MatchKeys(..) => "funnel",
            NodeKey::Nothing(..) | NodeKey::NoKeys(..) => "info",
            NodeKey::MoreKeys(..) => "chevrons-down",
            NodeKey::Item(_, folder, _) => match folder {
                Folder::Triggers => "zap",
                Folder::Roles => "lock",
                Folder::Extensions => "package",
                Folder::Schemas => "layers",
            },
            NodeKey::Schema(..) if self.databases.contains(&id) => "database",
            NodeKey::Schema(..) => "layers",
            NodeKey::ConnectionFolder(_) | NodeKey::ScriptFolder(_) if open => "folder-open",
            NodeKey::ConnectionFolder(_)
            | NodeKey::ScriptFolder(_)
            | NodeKey::Scripts(..)
            | NodeKey::Folder(..)
            | NodeKey::Group(..) => "folder",
            NodeKey::Column(.., column) if column.primary_key => "key",
            NodeKey::Column(..) => "columns",
            NodeKey::Script(_) => "file-code",
            NodeKey::Object(_, object) => match object.kind {
                ObjectKind::View => "eye",
                ObjectKind::MaterializedView => "box",
                ObjectKind::ForeignTable => "globe",
                ObjectKind::Function => "braces",
                ObjectKind::Sequence => "hash",
                ObjectKind::Key => key_icon(object.subtype.as_deref()),
                ObjectKind::Table => "table",
            },
        })
    }
}

/// The icon of a key, by the type of its value.
fn key_icon(subtype: Option<&str>) -> &'static str {
    match subtype {
        Some("string") => "type",
        Some("hash") => "braces",
        Some("list") => "list",
        Some("set") => "shapes",
        Some("zset") => "list-ordered",
        Some("stream") => "activity",
        Some("json") => "code",
        _ => "key",
    }
}

/// A column's declaration and its comment.
fn column_tip(column: &ColumnInfo) -> String {
    let mut tip = format!("{} {}", column.name, column.data_type);
    if !column.nullable {
        tip.push_str(" NOT NULL");
    }
    if let Some(default) = &column.default {
        let _ = write!(tip, "\nDEFAULT {default}");
    }
    if let Some(comment) = &column.comment {
        let _ = write!(tip, "\n\n{comment}");
    }
    tip
}

/// The database a script is for and where it is saved.
fn script_tip(script: &SavedScript) -> String {
    format!("{}\n{}", script.database, script.path.display())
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
        explorer.schemas.insert(id, Loadable::Ready(schemas.into()));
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
        let model = TreeModel::build(
            &[(a, "A".into())],
            &Explorer::default(),
            &Saved::default(),
            1,
        );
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
        let Children::Nodes(folders) = model.children(model.roots[0]) else {
            panic!("folders");
        };
        // A driver nobody knows has these two.
        let names: Vec<_> = folders.iter().map(|node| model.name(*node)).collect();
        assert_eq!(names, ["Schemas", "Triggers"]);
        assert_eq!(model.detail(folders[0]), Some("2"));
        let Children::Nodes(schemas) = model.children(folders[0]) else {
            panic!("schemas");
        };
        assert_eq!(schemas.len(), 2);
        let public = schemas[0];
        assert_eq!(model.name(public), "public");
        let Children::Nodes(groups) = model.children(public) else {
            panic!("groups");
        };
        assert_eq!(model.name(groups[0]), "Tables");
        assert_eq!(model.detail(groups[0]), Some("1"));
        let Children::Nodes(objects) = model.children(groups[0]) else {
            panic!("objects");
        };
        assert_eq!(model.name(objects[0]), "users");
        assert_eq!(model.icon(objects[0], false), Some("table"));
        // Its columns were never asked for.
        assert_eq!(model.children(objects[0]), Children::Loading);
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
        let public = model.schema_node(a, "public").expect("the schema");
        let Children::Nodes(groups) = model.children(public) else {
            panic!();
        };
        let Children::Nodes(objects) = model.children(groups[0]) else {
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
        let model = TreeModel::build(
            &[(a, "A".into()), (b, "B".into())],
            &nodes,
            &Saved::default(),
            1,
        );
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

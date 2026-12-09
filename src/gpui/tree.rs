//! The sidebar's tree as data for `TreeView`: connections, their schemas and
//! the objects of each schema, with a stable `NodeId` for each.
//!
//! The model is rebuilt from the shell's state when something in it changes
//! (`generation` goes up); the `TreeView` flattens it only then.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use higanbana_gpui::components::{Children, NodeId, NodeStatus};
use violet_core::{ConnectionId, DbObject, ObjectKind};

use super::{ConnectionNode, Link};

/// What a node stands for.
#[derive(Debug, Clone)]
pub enum NodeKey {
    Connection(ConnectionId),
    Schema(ConnectionId, String),
    Object(ConnectionId, DbObject),
}

impl NodeKey {
    pub fn connection(&self) -> ConnectionId {
        match self {
            Self::Connection(id) | Self::Schema(id, _) | Self::Object(id, _) => *id,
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
        nodes: &HashMap<ConnectionId, ConnectionNode>,
        generation: u64,
    ) -> Self {
        let mut model = Self {
            generation,
            ..Self::default()
        };
        let offline = ConnectionNode::default();
        for (id, name) in connections {
            let node = nodes.get(id).unwrap_or(&offline);
            let root = model.add(NodeKey::Connection(*id), name.clone());
            model.roots.push(root);
            let (status, branch) = match &node.link {
                Link::Offline => (NodeStatus::Idle, Branch::Nodes(Vec::new())),
                Link::Connecting => (NodeStatus::Connecting, Branch::Loading),
                Link::Failed(error) => (NodeStatus::Error, Branch::Error(error.clone())),
                Link::Online { .. } => match &node.schemas {
                    None => (NodeStatus::Connected, Branch::Loading),
                    Some(schemas) => {
                        let mut kids = Vec::with_capacity(schemas.len());
                        for schema in schemas {
                            kids.push(model.schema(*id, schema, node));
                        }
                        (NodeStatus::Connected, Branch::Nodes(kids))
                    }
                },
            };
            model.status.insert(root, status);
            model.branches.insert(root, branch);
        }
        model
    }

    fn schema(&mut self, id: ConnectionId, schema: &str, node: &ConnectionNode) -> NodeId {
        let key = self.add(NodeKey::Schema(id, schema.to_owned()), schema.to_owned());
        let branch = match node.schema_nodes.get(schema).and_then(|s| s.objects.as_ref()) {
            None => Branch::Loading,
            Some(objects) => Branch::Nodes(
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

    /// The icon of a node.
    pub fn icon(&self, id: NodeId) -> Option<&'static str> {
        Some(match self.keys.get(&id)? {
            NodeKey::Connection(_) => "database",
            NodeKey::Schema(..) => "layers",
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
    use crate::gpui::SchemaNode;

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

    fn online(schemas: &[&str], objects: Vec<DbObject>) -> ConnectionNode {
        let mut node = ConnectionNode {
            link: Link::Online { database: "db".into() },
            schemas: Some(schemas.iter().map(|s| (*s).to_owned()).collect()),
            ..ConnectionNode::default()
        };
        node.schema_nodes.insert(
            "public".into(),
            SchemaNode { objects: Some(objects) },
        );
        node
    }

    #[test]
    fn offline_connections_are_roots_without_children() {
        let a = ConnectionId::new();
        let model = TreeModel::build(&[(a, "A".into())], &HashMap::new(), 1);
        assert_eq!(model.roots.len(), 1);
        assert_eq!(model.status(model.roots[0]), Some(NodeStatus::Idle));
        assert_eq!(model.children(model.roots[0]), Children::Nodes(&[]));
    }

    #[test]
    fn an_online_connection_lists_schemas_then_objects() {
        let a = ConnectionId::new();
        let mut nodes = HashMap::new();
        nodes.insert(
            a,
            online(
                &["public", "audit"],
                vec![object("public", "users", ObjectKind::Table)],
            ),
        );
        let model = TreeModel::build(&[(a, "A".into())], &nodes, 1);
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
        let mut nodes = HashMap::new();
        nodes.insert(a, online(&["public"], vec![f.clone(), f]));
        let model = TreeModel::build(&[(a, "A".into())], &nodes, 1);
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
        let mut nodes = HashMap::new();
        nodes.insert(a, ConnectionNode { link: Link::Connecting, ..ConnectionNode::default() });
        nodes.insert(b, ConnectionNode { link: Link::Failed("refused".into()), ..ConnectionNode::default() });
        let model = TreeModel::build(&[(a, "A".into()), (b, "B".into())], &nodes, 1);
        assert_eq!(model.children(model.roots[0]), Children::Loading);
        assert_eq!(model.children(model.roots[1]), Children::Error("refused"));
        assert_eq!(model.status(model.roots[1]), Some(NodeStatus::Error));
    }
}

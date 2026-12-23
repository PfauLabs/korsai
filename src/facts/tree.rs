use rustc_hash::FxHashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeKind {
    Workspace,
    Package,
    Module,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub name: String,
    pub kind: NodeKind,
    parent: Option<NodeId>,
    pub test: bool,
    depth: u32,
    package: Option<NodeId>,
    in_test: bool,
}

#[derive(Debug, Clone)]
pub struct Tree {
    nodes: Vec<Node>,
    children: Vec<FxHashMap<String, NodeId>>,
}

impl Default for Tree {
    fn default() -> Self {
        Self::new()
    }
}

impl Tree {
    pub fn new() -> Self {
        let root = Node {
            name: String::new(),
            kind: NodeKind::Workspace,
            parent: None,
            test: false,
            depth: 0,
            package: None,
            in_test: false,
        };
        Self {
            nodes: vec![root],
            children: vec![FxHashMap::default()],
        }
    }

    pub fn root() -> NodeId {
        NodeId(0)
    }

    pub fn child(&mut self, parent: NodeId, kind: NodeKind, name: &str) -> NodeId {
        if let Some(&id) = self
            .children
            .get(parent.index())
            .and_then(|by_name| by_name.get(name))
        {
            return id;
        }
        let id = NodeId(u32::try_from(self.nodes.len()).unwrap_or(u32::MAX));
        let (depth, package, in_test) = match self.node(parent) {
            Some(parent_node) => (
                parent_node.depth.saturating_add(1),
                if kind == NodeKind::Package {
                    Some(id)
                } else {
                    parent_node.package
                },
                parent_node.in_test,
            ),
            None => (0, (kind == NodeKind::Package).then_some(id), false),
        };
        self.nodes.push(Node {
            name: name.to_owned(),
            kind,
            parent: Some(parent),
            test: false,
            depth,
            package,
            in_test,
        });
        self.children.push(FxHashMap::default());
        if let Some(by_name) = self.children.get_mut(parent.index()) {
            by_name.insert(name.to_owned(), id);
        }
        id
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.index())
    }

    pub fn set_test(&mut self, id: NodeId, test: bool) {
        let parent_in_test = self
            .parent(id)
            .and_then(|parent| self.node(parent))
            .is_some_and(|parent| parent.in_test);
        let Some(node) = self.nodes.get_mut(id.index()) else {
            return;
        };
        node.test = test;
        let updated = test || parent_in_test;
        if node.in_test == updated {
            return;
        }
        node.in_test = updated;
        let mut stack = vec![id];
        while let Some(current) = stack.pop() {
            let current_in_test = self
                .nodes
                .get(current.index())
                .is_some_and(|node| node.in_test);
            if let Some(by_name) = self.children.get(current.index()) {
                for &child_id in by_name.values() {
                    if let Some(child) = self.nodes.get_mut(child_id.index()) {
                        let child_in_test = child.test || current_in_test;
                        if child.in_test != child_in_test {
                            child.in_test = child_in_test;
                            stack.push(child_id);
                        }
                    }
                }
            }
        }
    }

    pub fn ids(&self) -> impl Iterator<Item = NodeId> + use<> {
        (0..u32::try_from(self.nodes.len()).unwrap_or(u32::MAX)).map(NodeId)
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.parent
    }

    pub fn ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(Some(id), |&id| self.parent(id))
    }

    pub fn common_ancestor(&self, mut a: NodeId, mut b: NodeId) -> NodeId {
        let (Some(mut depth_a), Some(mut depth_b)) = (
            self.node(a).map(|node| node.depth),
            self.node(b).map(|node| node.depth),
        ) else {
            return Self::root();
        };
        while depth_a > depth_b {
            let Some(parent) = self.parent(a) else {
                return Self::root();
            };
            a = parent;
            depth_a -= 1;
        }
        while depth_b > depth_a {
            let Some(parent) = self.parent(b) else {
                return Self::root();
            };
            b = parent;
            depth_b -= 1;
        }
        while a != b {
            let (Some(pa), Some(pb)) = (self.parent(a), self.parent(b)) else {
                return Self::root();
            };
            a = pa;
            b = pb;
        }
        a
    }

    pub fn is_within(&self, mut id: NodeId, ancestor: NodeId) -> bool {
        let (Some(mut depth), Some(target_depth)) = (
            self.node(id).map(|node| node.depth),
            self.node(ancestor).map(|node| node.depth),
        ) else {
            return id == ancestor;
        };
        if depth < target_depth {
            return false;
        }
        while depth > target_depth {
            let Some(parent) = self.parent(id) else {
                return false;
            };
            id = parent;
            depth -= 1;
        }
        id == ancestor
    }

    pub fn package_of(&self, id: NodeId) -> Option<NodeId> {
        let node = self.node(id)?;
        node.package
    }

    pub fn is_test(&self, id: NodeId) -> bool {
        self.node(id).is_some_and(|node| node.in_test)
    }

    pub fn display(&self, id: NodeId) -> String {
        let mut names: Vec<&str> = self
            .ancestors(id)
            .filter_map(|node| self.node(node))
            .filter(|node| node.kind != NodeKind::Workspace)
            .map(|node| node.name.as_str())
            .collect();
        if names.is_empty() {
            return ".".to_owned();
        }
        names.reverse();
        names.join("::")
    }
}

impl NodeId {
    fn index(self) -> usize {
        self.0 as usize
    }
}

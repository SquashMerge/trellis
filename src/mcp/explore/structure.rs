//! The `structure` aspect (#1783): the outbound reference relation of a target's selected
//! sources, summed by app and by directory as `trellis_references` groups it (#775, #837).
use super::project::tagged;
use crate::mcp::architecture::{self, GroupKey, Grouping, NO_APP, ReferenceGroup};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The apps an app view groups by: each file's group text, and the Explore selector of each
/// text. A text no app has is [`NO_APP`]'s, which selects nothing.
pub(super) struct Apps {
    /// `{path: group text}` for the files in an app.
    files: Value,
    selectors: BTreeMap<String, String>,
}

impl Apps {
    /// `items` are the inventory's apps and `files` each path with its app's ordinal. A
    /// detected app is named by its manifest path, which is unique when app names repeat; an
    /// authored app has none, and its name is its selector.
    pub(super) fn new<'a>(
        items: &[Value],
        files: impl IntoIterator<Item = (&'a str, Option<usize>)>,
    ) -> Self {
        let ends: Vec<(String, String)> = items
            .iter()
            .map(|app| match app["manifest"].as_str() {
                Some(manifest) => (manifest.to_owned(), manifest.to_owned()),
                None => {
                    let name = app["name"].as_str().unwrap_or_default();
                    (crate::apps::authored_group(name), name.to_owned())
                }
            })
            .collect();
        let files = files
            .into_iter()
            .filter_map(|(path, app)| Some((path.to_owned(), json!(ends.get(app?)?.0))))
            .collect::<serde_json::Map<_, _>>();
        Self {
            files: Value::Object(files),
            selectors: ends.into_iter().collect(),
        }
    }
}

struct View {
    name: &'static str,
    depth: Option<usize>,
    groups: Vec<ReferenceGroup>,
}

pub(super) struct Structure {
    views: Vec<View>,
    selectors: BTreeMap<String, String>,
    /// #908: the relation's external packages, and each one's place by its identity.
    packages: Vec<Value>,
    package_index: BTreeMap<String, usize>,
}

impl Structure {
    /// The views of `relation`, one references:v2 payload of file-level edges: by app when
    /// `apps` is given, then by directory when `directory` is.
    pub(super) fn new(relation: &Value, apps: Option<Apps>, directory: Option<Grouping>) -> Self {
        let mut views = Vec::new();
        let mut selectors = BTreeMap::new();
        if let Some(apps) = apps {
            let grouping = Grouping {
                package: true,
                ..Default::default()
            };
            views.push(View {
                name: "app",
                depth: None,
                groups: architecture::reference_groups(relation, &grouping, Some(&apps.files)),
            });
            selectors = apps.selectors;
        }
        if let Some(grouping) = directory {
            views.push(View {
                name: "directory",
                depth: grouping.depth,
                groups: architecture::reference_groups(relation, &grouping, None),
            });
        }
        let packages = relation["externalPackages"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let package_index = packages
            .iter()
            .enumerate()
            .map(|(index, package)| (package["identity"].to_string(), index))
            .collect();
        Self {
            views,
            selectors,
            packages,
            package_index,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.views.iter().map(|view| view.groups.len()).sum()
    }

    /// `meta.structure`, without the page's `externalPackages`.
    pub(super) fn meta(&self) -> Value {
        json!({"views":self.views.iter().map(|view| {
            json!({"view":view.name,"depth":view.depth,"total":view.groups.len()})
        }).collect::<Vec<_>>()})
    }

    /// The rows of `range`, which counts the views in order, and the descriptors of their
    /// external targets, each once, in the whole answer's order (#908).
    pub(super) fn page(
        &self,
        range: std::ops::Range<usize>,
        compact: bool,
    ) -> (Vec<Value>, Vec<Value>) {
        let mut used = BTreeSet::<usize>::new();
        let rows = self
            .views
            .iter()
            .flat_map(|view| view.groups.iter().map(move |group| (view, group)))
            .skip(range.start)
            .take(range.len())
            .map(|(view, group)| {
                let target = match &group.target {
                    GroupKey::Native(text) => self.end(view.name, text, compact),
                    external => {
                        let identity = external.value();
                        used.extend(self.package_index.get(&identity.to_string()).copied());
                        identity
                    }
                };
                tagged(
                    "reference_group",
                    json!({"view":view.name,"source":self.end(view.name, &group.source, compact),
                        "target":target,"sites":group.sites(),"production":group.production,
                        "test":group.test}),
                )
            })
            .collect();
        let packages = used
            .into_iter()
            .map(|index| self.packages[index].clone())
            .collect();
        (rows, packages)
    }

    /// One native end: its #775/#837 group text, and the Explore target that opens it. In a
    /// compact row an end whose `target` is `{kind:<view>, target:<group>}` leaves it out.
    fn end(&self, view: &str, text: &str, compact: bool) -> Value {
        let selector = if view == "directory" {
            Some(text)
        } else {
            self.selectors.get(text).map(String::as_str)
        };
        debug_assert!(view == "directory" || (selector.is_none() == (text == NO_APP)));
        if compact && selector == Some(text) {
            return json!({"group":text});
        }
        json!({"group":text,
            "target":selector.map(|target| json!({"kind":view,"target":target}))})
    }
}

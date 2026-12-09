#![cfg(feature = "test-support")]
use crate::mcp_protocol::{architecture_built, modern, next_reply, published_inactive_checkout};
use serde_json::{Value, json};
use std::io::{BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use trellis::daemon::registry::{CheckoutRegistry, CheckoutRuntime};
use trellis::mcp::catalog::CatalogSelection;

pub(super) const RULES: &str = "version = 1\n\
[layers.server]\napp = \"srv\"\norder = 1\npaths = [\"src/**\"]\n\
[layers.web]\napp = \"web\"\norder = 2\npaths = [\"web/**\"]\n";

pub(super) fn files() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "Cargo.toml",
            "[package]\nname = \"srv\"\nversion = \"0.1.0\"\n",
        ),
        (
            "src/lib.rs",
            "mod outside;\npub fn target() {}\npub fn caller() { target(); target(); }\n#[test]\nfn test_caller() { target(); }\n",
        ),
        ("src/outside.rs", "pub fn outside() { crate::target(); }\n"),
        (
            "tests/it.rs",
            "use srv::target;\n#[test]\nfn integration_caller() { target(); }\n",
        ),
        (
            "src/main.rs",
            "async fn health() {}\nfn router() -> Router { Router::new().route(\"/health\", get(health)) }\nfn main() {}\n",
        ),
        ("web/package.json", "{\"name\":\"web\"}\n"),
        (
            "web/app.js",
            "import {util} from './util.js';\nexport async function load() { await fetch('/health'); util(); }\n",
        ),
        ("web/util.js", "export function util() {}\n"),
        (".trellis/rules.toml", RULES),
    ]
}

pub(super) struct Checkout {
    pub temp: tempfile::TempDir,
    pub identity: trellis::store::topology::WorkspaceIdentity,
    pub registry: Arc<tokio::sync::Mutex<CheckoutRegistry>>,
    pub runtime: Arc<CheckoutRuntime>,
}

impl Checkout {
    pub async fn new() -> Self {
        Self::with_files(&files()).await
    }

    pub async fn with_files(files: &[(&str, &str)]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let (identity, topology) = published_inactive_checkout(temp.path(), files);
        let mut registry = CheckoutRegistry::with_roots(topology);
        registry.attach_launch(1584, &identity).unwrap();
        let runtime = registry.activate(&identity.root_key).unwrap();
        let registry = Arc::new(tokio::sync::Mutex::new(registry));
        architecture_built(&registry, &identity).await;
        runtime.settled_for_tests(None).await.unwrap();
        Self {
            temp,
            identity,
            registry,
            runtime,
        }
    }

    pub fn session(&self, selection: CatalogSelection) -> Session {
        self.hooked(selection, Default::default())
    }

    pub fn hooked(
        &self,
        selection: CatalogSelection,
        hooks: trellis::mcp::TransportHooksForTests,
    ) -> Session {
        let (client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
            .unwrap();
        let workspace = trellis::mcp::OpenedWorkspace::new(
            trellis::store::topology::WorkspaceIdentity::discover(
                Some(&self.identity.root),
                &self.identity.root,
            )
            .unwrap()
            .attach_marker()
            .unwrap(),
        )
        .with_catalog(selection)
        .with_transport_hooks_for_tests(hooks)
        .with_call_workers_for_tests(Default::default());
        let registry = self.registry.clone();
        let handle = tokio::runtime::Handle::current();
        let thread = std::thread::spawn(move || {
            trellis::mcp::run_socket(workspace, server, registry, 1584, handle)
        });
        Session {
            reader: Some(BufReader::new(client.try_clone().unwrap())),
            client: Some(client),
            thread: Some(thread),
            next: 0,
        }
    }
}

pub(super) struct Session {
    client: Option<UnixStream>,
    reader: Option<BufReader<UnixStream>>,
    thread: Option<std::thread::JoinHandle<std::io::Result<()>>>,
    next: u64,
    legacy: bool,
}
impl Session {
    pub fn request(&mut self, method: &str, fields: Value) -> Value {
        self.next += 1;
        writeln!(
            self.client.as_mut().unwrap(),
            "{}",
            modern(json!(self.next), method, fields)
        )
        .unwrap();
        next_reply(self.reader.as_mut().unwrap())
    }
    pub fn ask(&mut self, name: &str, arguments: Value) -> Value {
        let reply = self.request("tools/call", json!({"name":name,"arguments":arguments}));
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"]["structuredContent"].clone()
    }
    pub fn explore(&mut self, arguments: Value) -> Value {
        self.ask("trellis_explore", arguments)
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if let Some(client) = self.client.take() {
            let _ = client.shutdown(std::net::Shutdown::Both);
        }
        self.reader.take();
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap().unwrap();
        }
    }
}

pub(super) fn section<'a>(answer: &'a Value, aspect: &str) -> &'a Value {
    assert!(answer.get("error").is_none(), "{answer}");
    answer["data"]["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|section| section["aspect"] == aspect)
        .unwrap_or_else(|| panic!("missing {aspect}: {answer}"))
}

pub(super) fn success(answer: &Value) {
    assert!(answer.get("error").is_none(), "{answer}");
    assert!(answer.get("basis").is_some(), "{answer}");
    assert!(answer.get("evidenceBasis").is_none(), "{answer}");
}

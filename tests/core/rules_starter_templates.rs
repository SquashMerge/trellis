//! Validate the documented TOML itself, not a separate template distribution.
#![cfg(feature = "test-support")]
use serde_json::Value;
use std::{fs, path::Path, process::Command};

const DOC: &str = include_str!("../../docs/rules-starter-templates.md");
// Source path, expected layer, source text.
type Source = (&'static str, &'static str, &'static str);

struct Fixture {
    name: &'static str,
    sources: Vec<Source>,
    support_files: Vec<(&'static str, &'static str)>,
    edges: Vec<(usize, usize)>,
}

fn fixtures() -> Vec<Fixture> {
    vec![
        Fixture {
            name: "Rust workspace",
            sources: vec![
                (
                    "crates/cli/src/main.rs",
                    "binary",
                    "fn main() { app::run(); }",
                ),
                (
                    "crates/app/src/lib.rs",
                    "application",
                    "pub fn run() { storage::load(); }",
                ),
                (
                    "crates/storage/src/lib.rs",
                    "storage",
                    "pub fn load() { model::item(); }",
                ),
                ("crates/model/src/lib.rs", "models", "pub fn item() {}"),
            ],
            support_files: vec![
                (
                    "Cargo.toml",
                    "[workspace]\nmembers = ['crates/*']\nresolver = '2'\n",
                ),
                (
                    "crates/cli/Cargo.toml",
                    "[package]\nname='cli'\nversion='0.1.0'\nedition='2021'\n[dependencies]\napp={path='../app'}\n",
                ),
                (
                    "crates/app/Cargo.toml",
                    "[package]\nname='app'\nversion='0.1.0'\nedition='2021'\n[dependencies]\nstorage={path='../storage'}\n",
                ),
                (
                    "crates/storage/Cargo.toml",
                    "[package]\nname='storage'\nversion='0.1.0'\nedition='2021'\n[dependencies]\nmodel={path='../model'}\n",
                ),
                (
                    "crates/model/Cargo.toml",
                    "[package]\nname='model'\nversion='0.1.0'\nedition='2021'\n",
                ),
            ],
            edges: vec![(0, 1), (1, 2), (2, 3)],
        },
        Fixture {
            name: "Next.js App Router",
            sources: vec![
                (
                    "app/page.tsx",
                    "routes",
                    "import { view } from '../features/catalog/view'; import { load } from '../lib/server/data'; export function page() { view(); load(); }",
                ),
                (
                    "features/catalog/view.tsx",
                    "features",
                    "import { button } from '../../components/ui/button'; export function view() { button(); }",
                ),
                (
                    "components/ui/button.tsx",
                    "ui",
                    "import { format } from '../../lib/format'; export function button() { return format(); }",
                ),
                (
                    "lib/format.ts",
                    "shared",
                    "export function format() { return 'item'; }",
                ),
                (
                    "lib/server/data.ts",
                    "data",
                    "import { item } from '../../models/item'; export function load() { return item(); }",
                ),
                (
                    "models/item.ts",
                    "shared",
                    "export function item() { return 'item'; }",
                ),
            ],
            support_files: vec![("package.json", r#"{"name":"starter-next","private":true}"#)],
            edges: vec![(0, 1), (1, 2), (2, 3), (0, 4), (4, 5)],
        },
        Fixture {
            name: "React / Vite",
            sources: vec![
                (
                    "src/main.tsx",
                    "shell",
                    "import { app } from './App'; app();",
                ),
                (
                    "src/App.tsx",
                    "shell",
                    "import { catalog } from './features/catalog'; export function app() { catalog(); }",
                ),
                (
                    "src/features/catalog.tsx",
                    "features",
                    "import { button } from '../components/ui/button'; import { load } from '../api/catalog'; export function catalog() { button(); load(); }",
                ),
                (
                    "src/components/ui/button.tsx",
                    "ui",
                    "import { format } from '../../lib/format'; export function button() { return format(); }",
                ),
                (
                    "src/lib/format.ts",
                    "shared",
                    "export function format() { return 'item'; }",
                ),
                (
                    "src/api/catalog.ts",
                    "api",
                    "import { item } from '../models/item'; export function load() { return item(); }",
                ),
                (
                    "src/models/item.ts",
                    "shared",
                    "export function item() { return 'item'; }",
                ),
            ],
            support_files: vec![("package.json", r#"{"name":"starter-vite","private":true}"#)],
            edges: vec![(0, 1), (1, 2), (2, 3), (3, 4), (2, 5), (5, 6)],
        },
        Fixture {
            name: "NestJS",
            sources: vec![
                (
                    "src/main.ts",
                    "composition",
                    "import { compose } from './app.module'; compose();",
                ),
                (
                    "src/app.module.ts",
                    "composition",
                    "import { controller } from './controllers/catalog.controller'; export function compose() { controller(); }",
                ),
                (
                    "src/controllers/catalog.controller.ts",
                    "controllers",
                    "import { service } from '../services/catalog.service'; export function controller() { service(); }",
                ),
                (
                    "src/services/catalog.service.ts",
                    "services",
                    "import { load } from '../repositories/catalog.repository'; export function service() { load(); }",
                ),
                (
                    "src/repositories/catalog.repository.ts",
                    "repositories",
                    "import { item } from '../dto/item'; export function load() { return item(); }",
                ),
                (
                    "src/dto/item.ts",
                    "shared",
                    "export function item() { return 'item'; }",
                ),
            ],
            support_files: vec![("package.json", r#"{"name":"starter-nest","private":true}"#)],
            edges: vec![(0, 1), (1, 2), (2, 3), (3, 4), (4, 5)],
        },
        Fixture {
            name: "Spring Boot",
            sources: vec![
                (
                    "src/main/java/com/example/Application.java",
                    "composition",
                    "package com.example; import com.example.controller.CatalogController; public class Application { public void run() { CatalogController.run(); } }",
                ),
                (
                    "src/main/java/com/example/controller/CatalogController.java",
                    "controllers",
                    "package com.example.controller; import com.example.service.CatalogService; public class CatalogController { public static void run() { CatalogService.run(); } }",
                ),
                (
                    "src/main/java/com/example/service/CatalogService.java",
                    "services",
                    "package com.example.service; import com.example.repository.CatalogRepository; public class CatalogService { public static void run() { CatalogRepository.load(); } }",
                ),
                (
                    "src/main/java/com/example/repository/CatalogRepository.java",
                    "repositories",
                    "package com.example.repository; import com.example.model.Item; public class CatalogRepository { public static void load() { Item.make(); } }",
                ),
                (
                    "src/main/java/com/example/model/Item.java",
                    "shared",
                    "package com.example.model; public class Item { public static void make() {} }",
                ),
            ],
            support_files: vec![(
                "pom.xml",
                "<project><modelVersion>4.0.0</modelVersion><groupId>com.example</groupId><artifactId>starter</artifactId><version>1</version><build><plugins><plugin><artifactId>spring-boot-maven-plugin</artifactId></plugin></plugins></build></project>",
            )],
            edges: vec![(0, 1), (1, 2), (2, 3), (3, 4)],
        },
        Fixture {
            name: "FastAPI",
            sources: vec![
                (
                    "app/main.py",
                    "bootstrap",
                    "from app.routers.catalog import route\ndef main():\n    return route()\n",
                ),
                (
                    "app/routers/catalog.py",
                    "routers",
                    "from app.services.catalog import service\ndef route():\n    return service()\n",
                ),
                (
                    "app/services/catalog.py",
                    "services",
                    "from app.repositories.catalog import load\ndef service():\n    return load()\n",
                ),
                (
                    "app/repositories/catalog.py",
                    "persistence",
                    "from app.models.item import item\ndef load():\n    return item()\n",
                ),
                (
                    "app/models/item.py",
                    "shared",
                    "def item():\n    return 'item'\n",
                ),
            ],
            support_files: vec![
                (
                    "pyproject.toml",
                    "[project]\nname='starter-fastapi'\nversion='0.1.0'\n",
                ),
                // Empty package markers have no observed edges: only assignment
                // coverage, not their specific layer, is checked by the CLI.
                ("app/__init__.py", ""),
                ("app/routers/__init__.py", ""),
                ("app/services/__init__.py", ""),
                ("app/repositories/__init__.py", ""),
                ("app/models/__init__.py", ""),
            ],
            edges: vec![(0, 1), (1, 2), (2, 3), (3, 4)],
        },
        Fixture {
            name: "Python package layering",
            sources: vec![
                (
                    "src/shop/cli.py",
                    "entry",
                    "from shop.services.catalog import service\ndef main():\n    return service()\n",
                ),
                (
                    "src/shop/services/catalog.py",
                    "services",
                    "from shop.storage.catalog import load\ndef service():\n    return load()\n",
                ),
                (
                    "src/shop/storage/catalog.py",
                    "storage",
                    "from shop.models.item import item\ndef load():\n    return item()\n",
                ),
                (
                    "src/shop/models/item.py",
                    "shared",
                    "def item():\n    return 'item'\n",
                ),
            ],
            support_files: vec![
                (
                    "pyproject.toml",
                    "[project]\nname='starter-shop'\nversion='0.1.0'\n[tool.setuptools.packages.find]\nwhere=['src']\n",
                ),
                ("src/shop/__init__.py", ""),
                ("src/shop/services/__init__.py", ""),
                ("src/shop/storage/__init__.py", ""),
                ("src/shop/models/__init__.py", ""),
            ],
            edges: vec![(0, 1), (1, 2), (2, 3)],
        },
    ]
}

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn cli(home: &Path, root: &Path, args: &[&str]) -> Command {
    let mut command = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")));
    command
        .env("HOME", home)
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_DATA_HOME")
        .env(crate::child::DAEMON_STDERR, home.join("daemon.stderr"))
        .args(args)
        .arg("--workspace")
        .arg(root);
    command
}

#[test]
fn rules_starter_templates_validate_documented_toml_and_observed_edges() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let fixtures = fixtures();
    assert_eq!(fixtures.len(), 7);
    assert_eq!(DOC.matches("```toml\n").count(), fixtures.len());
    assert!(include_str!("../../docs/rules.md").contains("(rules-starter-templates.md)"));

    for (index, fixture) in fixtures.iter().enumerate() {
        let name = fixture.name;
        let heading = format!("\n## {name}\n");
        assert_eq!(DOC.matches(&heading).count(), 1, "{name}: unique heading");
        let section = DOC.split_once(&heading).unwrap().1;
        let section = section.split("\n## ").next().unwrap();
        assert_eq!(
            section.matches("```toml\n").count(),
            1,
            "{name}: one template"
        );
        let config = section.split_once("```toml\n").unwrap().1;
        let config = config.split_once("```").expect("closed TOML fence").0;
        trellis::rules::parse(config).unwrap();
        let root = temp.path().join(format!("project-{index}"));
        for (path, _, text) in &fixture.sources {
            write(&root, path, text);
        }
        for (path, text) in &fixture.support_files {
            write(&root, path, text);
        }
        write(&root, ".trellis/rules.toml", config);
        crate::child::run_cli_json(&mut cli(&home, &root, &["index"]), name);
        let reply = crate::child::run_cli_json(
            &mut cli(&home, &root, &["rules", "check", "--format", "json"]),
            name,
        );
        let data = &reply["payload"];
        assert_eq!(data["counts"]["deviates"], 0, "{name}: {reply}");
        assert_eq!(data["unassignedFileCount"], 0, "{name}: {reply}");
        let rows = data["instances"].as_array().unwrap();
        assert!(
            rows.iter()
                .filter(|row| row["rule"] == "$layers")
                .all(|row| row["status"] == "conforms"),
            "{name}: unknown or deviating layer pair: {reply}"
        );
        for &(source, destination) in &fixture.edges {
            let (source, source_layer, _) = fixture.sources[source];
            let (destination, destination_layer, _) = fixture.sources[destination];
            assert!(
                rows.iter().any(|row| row["rule"] == "$layers"
                    && row["target"]["path"] == source
                    && row["destination"]["path"] == destination
                    && row["status"] == "conforms"
                    && row["sourceLayer"] == source_layer
                    && row["destinationLayer"] == destination_layer),
                "{name}: missing {source} ({source_layer}) -> {destination} ({destination_layer}): {reply}"
            );
        }
        // Negative control: reverse ordering on the same nonempty indexed graph.
        let reversed = config
            .lines()
            .map(|line| {
                if let Some(order) = line.strip_prefix("order = ") {
                    format!("order = {}", 10 - order.parse::<i32>().unwrap())
                } else {
                    line.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        write(&root, ".trellis/rules.toml", &reversed);
        let negative = cli(&home, &root, &["rules", "check", "--format", "json"])
            .output()
            .unwrap();
        assert!(!negative.status.success(), "{name}: reversed order passed");
        let negative: Value = serde_json::from_slice(&negative.stdout).unwrap();
        assert!(negative["payload"]["counts"]["deviates"].as_u64().unwrap() > 0);
        write(&root, ".trellis/rules.toml", config);
        println!(
            "{name}: valid; {} expected pairs observed; no violations; reversed ordering rejected",
            fixture.edges.len()
        );
    }
}

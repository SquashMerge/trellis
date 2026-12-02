# Starter architecture templates

These are **starting points to review**, not framework-prescribed architectures.
Copy one TOML block into `.trellis/rules.toml` in your checkout, adapting the
paths and roles. The [rules contract](rules.md#start-with-reviewed-layers) defines
the supported `version = 1` language.

## Read before copying

- Paths select checkout-relative indexed files, not namespaces, class names or
  framework roles. Matching is case-sensitive; `*` does not cross `/`, while
  `**` covers descendants. Exact files beat globs; a proper-subset glob beats a
  broader glob. Incomparable cross-layer overlaps are errors, not first-match
  wins. These templates avoid cross-layer overlaps.
- Smaller `order` may depend on larger `order`, including skipping levels.
  Same-layer references conform. Separate equal-order layers are peers and
  cannot reference each other by default. Any layer may reference shared;
  shared-to-shared references conform, but shared-to-ordered references are
  forbidden by default. All examples retain `peers = "forbid"` and
  `shared_outbound = "forbid"` by omitting `[layer_policy]`.
- Models, DTOs and utilities are shared **only if independent of the ordered
  implementation**. Persistence entities, API serializers and service-specific
  helpers may belong in their owning ordered layer instead. Do not mark a
  database adapter or application service shared just to suppress violations.
- These layouts assume at most one effective app: in the Rust workspace only
  the CLI is a binary package. With multiple apps, name every ordered layer's
  `app` and review shared `apps` and cross-app permissions separately.
  [App rules](rules.md#amendment-783-apps-and-per-app-layers) explain why
  undeclared cross-app use can be unknown rather than a violation.
- Only observed, resolved structural references are checked. Unassigned or
  unresolved endpoints are unknown; a clean exit does not prove coverage.
  Test-only deviations do not fail the production check. These examples do not
  enforce framework decorators, DI wiring, runtime imports, network boundaries,
  nearest-layer-only calls, feature isolation or browser/server execution.
  Inspect limitations and unknown counts, not just the exit status.
- Adjust directory/package names, source roots, entrypoints, generated code and
  test/tooling paths. There is no catch-all silently assigning future files.
  Tests/tooling can use a hidden ordered layer above runtime code (a **smaller**
  order, such as `0`, with `display = "hidden"`); hiding is presentation only.
  External packages are not assigned by these path-only examples; add reviewed
  external/access policy separately when needed.

## Rust workspace

Assumed layout: root `Cargo.toml` workspace, binary
`crates/cli/src/main.rs`, application library `crates/app/src/lib.rs`,
storage library `crates/storage/src/lib.rs`, independent model library
`crates/model/src/lib.rs`.
Expected direction: CLI → application → storage → shared model.
Crate-wide `src/**` selectors include module files, not just `lib.rs`.
Keep binary composition above libraries; change crate names and split large
libraries into narrower modules as needed. This is implementation layering,
not a dependency-inverted ports-and-adapters mandate.

```toml
version = 1

[layers.binary]
order = 1
paths = ["crates/cli/src/**"]

[layers.application]
order = 2
paths = ["crates/app/src/**"]

[layers.storage]
order = 3
paths = ["crates/storage/src/**"]

[layers.models]
shared = true
paths = ["crates/model/src/**"]
```

## Next.js App Router

Assumed layout: `app/page.tsx` → `features/catalog/view.tsx` →
`components/ui/button.tsx` → `lib/format.ts`; the route also calls
`lib/server/data.ts` → `models/item.ts`.
Routes, layouts and route handlers in `app/` compose features; features may use
UI primitives and data modules; all ordered layers may use independent helpers
and models. `lib/server/` is the data layer, not shared utility code.
`lib/*.ts` deliberately excludes nested `lib/server/`; add explicit directories
for nested helpers. Adapt for `src/app`, colocated components, your data access
strategy and feature boundaries. All features here share one layer.

**Not a server-only guard:** this ordering permits features and even UI to
reference data. Trellis does not interpret `"use client"`, React Server
Components or the `server-only` package as an execution boundary. Use Next.js
build checks and dedicated lint rules for that boundary; do not expose secrets.

```toml
version = 1

[layers.routes]
order = 1
paths = ["app/**"]

[layers.features]
order = 2
paths = ["features/**"]

[layers.ui]
order = 3
paths = ["components/ui/**"]

[layers.data]
order = 4
paths = ["lib/server/**"]

[layers.shared]
shared = true
paths = ["lib/*.ts", "models/**"]
```

## React / Vite

Assumed layout: `src/main.tsx` → `src/App.tsx` →
`src/features/catalog.tsx` → `src/components/ui/button.tsx` →
`src/lib/format.ts`; the feature also calls `src/api/catalog.ts` →
`src/models/item.ts`.
The shell composes feature screens/hooks; features use UI primitives and API
clients; API clients use independent transport models. UI and API are peers:
neither may reference the other. Shared helpers must not import application
state. Adapt router entrypoints, stores, hooks and component directories;
feature-specific components belong with their feature, not automatically in UI.

```toml
version = 1

[layers.shell]
order = 1
paths = ["src/main.tsx", "src/App.tsx"]

[layers.features]
order = 2
paths = ["src/features/**"]

[layers.ui]
order = 3
paths = ["src/components/ui/**"]

[layers.api]
order = 3
paths = ["src/api/**"]

[layers.shared]
shared = true
paths = ["src/models/**", "src/lib/**"]
```

## NestJS

Assumed layout: `src/main.ts` → `src/app.module.ts` →
`src/controllers/catalog.controller.ts` → `src/services/catalog.service.ts` →
`src/repositories/catalog.repository.ts` → `src/dto/item.ts`.
Bootstrap/modules compose controllers/providers, controllers delegate to
services, services use repositories. Independent DTOs, models and utilities
are shared. Adapt for feature-oriented modules such as `src/catalog/`:
`.service.ts` suffixes alone do not match these directory selectors.
Injected providers and module wiring do not prove runtime call direction.

```toml
version = 1

[layers.composition]
order = 1
paths = ["src/main.ts", "src/app.module.ts", "src/modules/**"]

[layers.controllers]
order = 2
paths = ["src/controllers/**"]

[layers.services]
order = 3
paths = ["src/services/**"]

[layers.repositories]
order = 4
paths = ["src/repositories/**"]

[layers.shared]
shared = true
paths = ["src/dto/**", "src/models/**", "src/utils/**"]
```

## Spring Boot

Assumed layout under `src/main/java/com/example/`: `Application.java` →
`controller/CatalogController.java` → `service/CatalogService.java` →
`repository/CatalogRepository.java` → `model/Item.java`.
Application/configuration composes controllers/services, controllers delegate
to services, services use repositories. Independent domain models, DTOs and
utilities are shared; persistence-coupled entities may instead belong with
repositories. Replace the `com/example` package **directory** and adapt for
package-by-feature designs. Spring annotations, proxies and DI do not make
unobserved runtime dependencies enforceable.

```toml
version = 1

[layers.composition]
order = 1
paths = ["src/main/java/com/example/Application.java", "src/main/java/com/example/config/**"]

[layers.controllers]
order = 2
paths = ["src/main/java/com/example/controller/**"]

[layers.services]
order = 3
paths = ["src/main/java/com/example/service/**"]

[layers.repositories]
order = 4
paths = ["src/main/java/com/example/repository/**"]

[layers.shared]
shared = true
paths = ["src/main/java/com/example/model/**", "src/main/java/com/example/dto/**", "src/main/java/com/example/util/**"]
```

## FastAPI

Assumed layout: `app/main.py` → `app/routers/catalog.py` →
`app/services/catalog.py` → `app/repositories/catalog.py` →
`app/models/item.py`.
Bootstrap mounts routers, routers handle HTTP and call services, services use
repositories. Independent Pydantic schemas/DTOs, models and utilities are shared.
Database-session providers belong in `app/db/` beside repositories rather than
shared utilities. Adapt the package name and `Depends` provider placement;
runtime injection is not checked.
Include `__init__.py` in `app/` and each package directory shown. The fixture
uses regular Python packages: missing package markers leave these imports
unresolved in native indexing, even when Python namespace packages could run.

```toml
version = 1

[layers.bootstrap]
order = 1
paths = ["app/main.py", "app/__init__.py"]

[layers.routers]
order = 2
paths = ["app/routers/**"]

[layers.services]
order = 3
paths = ["app/services/**"]

[layers.persistence]
order = 4
paths = ["app/repositories/**", "app/db/**"]

[layers.shared]
shared = true
paths = ["app/schemas/**", "app/models/**", "app/utils/**"]
```

## Python package layering

Assumed src layout: `src/shop/cli.py` → `src/shop/services/catalog.py` →
`src/shop/storage/catalog.py` → `src/shop/models/item.py`.
CLI/public API entrypoints compose services, services use storage adapters,
independent value objects, DTOs and helpers are shared.
Change `shop` and the source root; explicitly assign `__init__.py` files that
re-export implementation APIs. Empty package markers are not a reason to put the
entire package in shared. For dependency inversion, separate inner ports from
outer storage adapters instead of copying this implementation-layer direction.
Include `__init__.py` in `src/shop/`, `services/`, `storage/` and `models/`.
For native import resolution the root `pyproject.toml` declares `src` as a
source root, here with `[tool.setuptools.packages.find]` and `where = ["src"]`.
Trellis does not inspect an installed distribution or runtime `sys.path`;
do not assume namespace packages or arbitrary packaging configuration resolve.

```toml
version = 1

[layers.entry]
order = 1
paths = ["src/shop/cli.py", "src/shop/api.py", "src/shop/__init__.py"]

[layers.services]
order = 2
paths = ["src/shop/services/**"]

[layers.storage]
order = 3
paths = ["src/shop/storage/**"]

[layers.shared]
shared = true
paths = ["src/shop/models/**", "src/shop/dto/**", "src/shop/utils/**"]
```

## Reproduce validation

The integration test `tests/core/rules_starter_templates.rs` materializes the
source files/layouts above in temporary checkouts, copies these **exact seven
TOML blocks** into `.trellis/rules.toml`, indexes each project and runs the CLI:

```sh
cargo test --locked --features test-support --test core rules_starter_templates -- --nocapture
```

For each generated project the CLI operations are:

```sh
trellis index --workspace /path/to/project
trellis rules check --workspace /path/to/project --format json
```

The test source defines all representative files and manifests. These are small
native-indexing fixtures, not runnable framework apps: no framework installation,
compiler, package download or semantic producer is required. Explicit local
imports/calls exercise the documented directions, not framework DI or rendering.
The test checks exact layer assignments on expected production pairs, coverage
of every populated layer, no unassigned files and no unintended deviations.
Reversing the ordered layers must fail on the same graph: an empty or unmatched
project cannot silently pass.

Validation record (2026-12-02):

| Template | Source files | Observed production pairs | Result |
| --- | ---: | --- | --- |
| Rust workspace | 4 | CLI → application → storage → model | Valid rules; no violations |
| Next.js App Router | 6 | route → feature → UI → helper; route → data → model | Valid rules; no violations |
| React / Vite | 7 | main → App → feature → UI → helper; feature → API → model | Valid rules; no violations |
| NestJS | 6 | bootstrap → module → controller → service → repository → DTO | Valid rules; no violations |
| Spring Boot | 5 | composition → controller → service → repository → model | Valid rules; no violations |
| FastAPI | 10 (5 package markers) | bootstrap → router → service → repository → model | Valid rules; no violations |
| Python package | 8 (4 package markers) | entry → service → storage → model | Valid rules; no violations |

Optional selectors (configuration, database, DTO/helper alternatives) show where
to extend the layout. Fixtures populate every layer, not every optional
directory. Results apply to these fixture graphs only, not arbitrary applications
using a framework. The test also verifies the link from `rules.md` and parses
every documented TOML block with the current rules parser.

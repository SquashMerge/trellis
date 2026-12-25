# Starter architecture templates

Copy-paste starting `.trellis/rules.toml` files for seven common project layouts. These are **starting points to review**, not prescribed architectures. Copy one TOML block into `.trellis/rules.toml`, adapt the paths to your repository, and verify it with `trellis rules check` or `trellis_explore {schemaVersion: 1, target: ".", kind: "workspace", aspects: ["rules"]}`.

There is no ASP.NET Core / EF Core template because Trellis does not index C#. For the full rules language (access rules, `within = "forbid_calls"`, apps, exceptions, and reserved `$` rule IDs), see the [Architecture rules guide](rules-guide.md) and the [Rules contract](rules.md#start-with-reviewed-layers).

## Read before copying

- **Path matching:** paths select checkout-relative indexed files (case-sensitive; `*` does not cross `/`; `**` spans descendants). Exact files beat globs; proper-subset globs beat broader globs. Incomparable overlaps across layers are errors. These templates avoid cross-layer overlaps.
- **Layer order and defaults:** smaller `order` may depend on larger `order` (including skipping levels). Same-layer and shared-to-shared references conform. Peer layers (same `order`) and `shared -> ordered` references deviate by default (`[layer_policy]` is omitted in all examples below).
- **Direction:** these templates put implementation layers on top of storage. For dependency inversion (ports and adapters), separate the inner ports from the outer adapters instead of copying the order.
- **Keep `shared` independent:** put models, DTOs, and helpers in `shared = true` only when they do not depend on ordered implementation layers. Persistence entities, API serializers and service helpers often belong in their owning layer. Do not mark a database adapter or service shared just to silence deviations.
- **Single-app assumption:** these layouts assume at most one detected app. With two or more apps, set `app` on ordered layers and `apps` on shared layers ([App rules](rules.md#amendment-783-apps-and-per-app-layers)).
- **What a clean check does not prove:** only observed, resolved structural references are checked. Unassigned files and unresolved imports report `unknown`, and test-only deviations do not fail production checks. The templates do not check framework decorators, dependency injection, runtime imports or network boundaries. Inspect `unknown` counts and `limitations`, not only exit status.
- **Adjust paths and tooling:** there is no silent catch-all layer. Put tests or tooling in a hidden layer above the runtime code (a **smaller** order such as `0`, with `display = "hidden"`, which is presentation only) and add external package or access rules separately ([access rules](amendments/rules/1266-access-rules.md), [reserved `$` prefix](amendments/rules/1263-reserve-dollar-prefix.md)).

## Rust workspace

Assumed layout: root `Cargo.toml` workspace with binary `crates/cli/src/main.rs` -> `crates/app/src/lib.rs` -> `crates/storage/src/lib.rs` -> shared `crates/model/src/lib.rs`. `src/**` includes nested module files, not just `lib.rs`.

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

Assumed layout: `app/page.tsx` -> `features/catalog/view.tsx` -> `components/ui/button.tsx` -> `lib/format.ts`, and `app/page.tsx` -> `lib/server/data.ts` -> `models/item.ts`. `lib/*.ts` deliberately excludes nested directories, so add yours; `lib/server/` is the data layer, not shared code. All features share one layer, so they may use each other. Adapt the paths for `src/app`. `@/` aliases resolve through root `tsconfig.json` `paths` (`extends` is not followed; see [JS/TS reference rules](rules.md#what-a-reference-means)).

**Not a server-only guard:** this ordering permits features and UI to reference `data`. Trellis does not interpret `"use client"`, React Server Components, or `server-only` as execution boundaries; use Next.js build checks and lint rules for that boundary.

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

Assumed layout: `src/main.tsx` -> `src/App.tsx` -> `src/features/catalog.tsx` -> `src/components/ui/button.tsx` -> `src/lib/format.ts`, and `src/features/catalog.tsx` -> `src/api/catalog.ts` -> `src/models/item.ts`. `ui` and `api` are equal-order peers and cannot reference each other. Feature-specific components belong with their feature, and shared helpers must not import application state.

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

Assumed layout: `src/main.ts` -> `src/app.module.ts` -> `src/controllers/catalog.controller.ts` -> `src/services/catalog.service.ts` -> `src/repositories/catalog.repository.ts` -> `src/dto/item.ts`. Adapt paths for feature-directory layouts; `.service.ts` suffixes alone do not match directory globs. DI wiring does not prove runtime call direction.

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

Assumed layout under `src/main/java/com/example/`: `Application.java` -> `controller/CatalogController.java` -> `service/CatalogService.java` -> `repository/CatalogRepository.java` -> `model/Item.java`. Replace `com/example` with your package directory, and adapt the paths for package-by-feature layouts. Put persistence-coupled entities with the repositories, not in `shared`. Spring annotations, proxies, and DI do not make unobserved runtime dependencies enforceable.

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

Assumed layout: `app/main.py` -> `app/routers/catalog.py` -> `app/services/catalog.py` -> `app/repositories/catalog.py` -> `app/models/item.py`. Keep database-session providers under `app/db/` with persistence rather than `shared`. Include `__init__.py` in `app/` and each package directory: without it Trellis leaves these imports unresolved, even where Python would run them as namespace packages; runtime `Depends` injection is not checked.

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

Assumed `src/` layout: `src/shop/cli.py` -> `src/shop/services/catalog.py` -> `src/shop/storage/catalog.py` -> `src/shop/models/item.py`. Include `__init__.py` in `src/shop/` and each subpackage, assign an `__init__.py` that re-exports an implementation to that implementation's layer, and declare `src` as a source root in root `pyproject.toml` (such as `[tool.setuptools.packages.find]` with `where = ["src"]`; Poetry `packages` entries with `from` are not recognized, and runtime `sys.path` or installed distributions are not inspected — see [Python reference rules](rules.md#what-a-reference-means)).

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

## Validation

Every TOML block above is tested directly by [`tests/core/rules_starter_templates.rs`](../tests/core/rules_starter_templates.rs) against synthetic fixtures using `trellis index` and `trellis rules check`, including reversed-order negative controls. These tests validate the example directions, not arbitrary framework applications or runtime wiring.

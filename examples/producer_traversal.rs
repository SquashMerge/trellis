//! #1690 slice 7: measures call graphs with and without producer calls over one index.
//! `HOME` selects the index, so give it a copy. It prints one JSON row per query and mode.

use anyhow::Result;
use clap::Parser;
use std::{path::PathBuf, time::Duration};
use trellis::{
    graph_query::{GraphDirection, GraphQuery},
    store::{
        Store,
        topology::{TopologyRoots, WorkspaceIdentity},
    },
};

#[derive(Parser)]
struct Args {
    #[arg(long)]
    workspace: PathBuf,
    /// Also measure these declarations, by syntax ID.
    #[arg(long)]
    symbol: Vec<String>,
    /// How many of the declarations with the most producer calls to measure, per direction.
    #[arg(long, default_value_t = 20)]
    top: usize,
    #[arg(long, default_value_t = 3)]
    runs: usize,
}

/// The tool's expansion budget and call deadline (#1701).
const SOFT: Duration = Duration::from_millis(3500);
const HARD: Duration = Duration::from_millis(5000);
/// `trellis_call_graph`'s default limits, compact and full.
const LIMITS: [(u64, u64); 2] = [(50, 60), (8, 10)];

fn main() -> Result<()> {
    let args = Args::parse();
    let identity = WorkspaceIdentity::discover(Some(&args.workspace), &args.workspace)?;
    let store = Store::open(TopologyRoots::production()?, identity)?;
    for direction in [GraphDirection::Callers, GraphDirection::Callees] {
        let mut roots = store
            .evidence_response()?
            .most_producer_calls(direction, args.top)?;
        roots.extend(args.symbol.iter().map(|id| (id.clone(), String::new(), 0)));
        for (root, path, producer_calls) in roots {
            for depth in 1..=3 {
                for (max_nodes, max_calls) in LIMITS {
                    for include_tests in [false, true] {
                        for run in 0..args.runs {
                            for with in [false, true] {
                                let measured =
                                    store.evidence_response()?.measure_producer_traversal(
                                        &GraphQuery {
                                            root_syntax_id: root.clone(),
                                            semantic_producer_id: None,
                                            depth,
                                            max_nodes,
                                            max_calls,
                                            include_external: false,
                                            include_tests,
                                            app_paths: None,
                                        },
                                        direction,
                                        with,
                                        SOFT,
                                        HARD,
                                    )?;
                                println!(
                                    "{}",
                                    serde_json::json!({
                                        "direction": format!("{direction:?}"), "root": root,
                                        "path": path, "producerCalls": producer_calls,
                                        "depth": depth, "maxNodes": max_nodes,
                                        "includeTests": include_tests, "run": run,
                                        "withProducerCalls": with, "graph": measured,
                                    })
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

//! Vectorized `DuckDB` relational-algebra pushdown engine for large-subgraph (`(500_000, 10_000_000]` edges)
//! graph algorithms (`Degree`, `ConnectedComponents`, `LabelPropagation`, `07-STEP29` §29.3).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::PathBuf;

use axpoint_domain::AppError;
use axpoint_domain::enums::GraphAlgo;
use axpoint_domain::graph::AlgoTopEntry;
use uuid::Uuid;

/// Maximum edge count processed in-memory by `petgraph` before switching to [`execute_duckdb_pushdown`].
pub const PETGRAPH_MAX_EDGES: usize = 500_000;

/// Hard upper bound on edge count accepted by `DuckDB` relational-algebra pushdown (`07-STEP29` §29.3).
pub const DUCKDB_PUSHDOWN_MAX_EDGES: usize = 10_000_000;

/// Hard iteration cap for relational-algebra graph convergence loops (`07-STEP29` §29.3).
const MAX_PUSHDOWN_ITERATIONS: usize = 20;

/// Per-node algorithm result produced by [`execute_duckdb_pushdown_all`].
#[derive(Debug, Clone)]
pub(crate) struct PushdownNodeOutcome {
    /// Node UUID.
    pub(crate) node_id: Uuid,
    /// Node title.
    pub(crate) title: String,
    /// Centrality score (`Some` for `Degree`, `None` for community algorithms).
    pub(crate) score: Option<f64>,
    /// Community / component label (`Some` for `ConnectedComponents` / `LabelPropagation`).
    pub(crate) community: Option<i64>,
}

struct TempSpillDir(PathBuf);

impl TempSpillDir {
    fn create() -> Result<Self, AppError> {
        let dir =
            std::env::temp_dir().join(format!("axpoint_algo_spill_{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).map_err(|err| {
            AppError::Database(format!("create duckdb algo spill directory failed: {err}"))
        })?;
        Ok(Self(dir))
    }
}

impl Drop for TempSpillDir {
    fn drop(&mut self) {
        if let Err(err) = std::fs::remove_dir_all(&self.0) {
            tracing::debug!(error = %err, "cleanup duckdb algo spill directory");
        }
    }
}

/// Returns `true` if `algo` is supported by the `DuckDB` relational-algebra pushdown engine.
#[must_use]
pub const fn supports_duckdb_pushdown(algo: GraphAlgo) -> bool {
    matches!(
        algo,
        GraphAlgo::Degree
            | GraphAlgo::ConnectedComponents
            | GraphAlgo::WeaklyConnected
            | GraphAlgo::LabelPropagation
            | GraphAlgo::Pagerank
            | GraphAlgo::Kcore
    )
}

/// Executes `algo` via bounded `DuckDB` relational-algebra iterations and returns the Top-50 [`AlgoTopEntry`] items.
///
/// # Errors
/// Returns [`AppError::BadRequest`] (`LIMIT_OUT_OF_RANGE` / `INVALID_ARGUMENT`) if `algo` or parameters
/// are unsupported for pushdown, or [`AppError::Database`] if `DuckDB` execution fails.
pub fn execute_duckdb_pushdown(
    algo: GraphAlgo,
    nodes: &[(Uuid, String)],
    edges: &[(Uuid, Uuid, f64)],
    params: &serde_json::Value,
) -> Result<Vec<AlgoTopEntry>, AppError> {
    let outcomes = execute_duckdb_pushdown_all(algo, nodes, edges, params)?;
    Ok(rank_pushdown_top(&outcomes, 50))
}

/// Returns `true` if `algo` + `params` request `DuckPGQ` CSR acceleration (local clustering
/// coefficient or bounded variable-length shortest paths).
#[must_use]
pub fn supports_duckpgq_csr_algo(algo: GraphAlgo, params: &serde_json::Value) -> bool {
    let explicit_csr = params
        .get("backend")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|b| b.eq_ignore_ascii_case("DUCKPGQ_CSR"));
    let local_clustering = params
        .get("local_clustering")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let shortest_hops = params.get("source_node_id").is_some() && params.get("max_hops").is_some();
    let eligible_algo = matches!(
        algo,
        GraphAlgo::Degree | GraphAlgo::Pagerank | GraphAlgo::BetweennessCentrality
    );
    (explicit_csr || local_clustering || shortest_hops) && (eligible_algo || explicit_csr)
}

/// Executes `DUCKPGQ_CSR` shortest-path or local-clustering graph computation inside an isolated
/// `DuckDB` session, falling back deterministically to pure `DuckDB` SQL when the `duckpgq`
/// binary extension is absent (`03-STEP49` §49.1).
///
/// # Errors
/// Returns [`AppError::BadRequest`] (`LIMIT_OUT_OF_RANGE`) if graph size exceeds limits, or
/// [`AppError::Database`] if `DuckDB` execution fails.
pub(crate) fn execute_duckpgq_csr_algo_all(
    algo: GraphAlgo,
    nodes: &[(Uuid, String)],
    edges: &[(Uuid, Uuid, f64)],
    params: &serde_json::Value,
) -> Result<Vec<PushdownNodeOutcome>, AppError> {
    if edges.len() > DUCKDB_PUSHDOWN_MAX_EDGES {
        return Err(AppError::bad(
            "LIMIT_OUT_OF_RANGE",
            format!(
                "subgraph edge count {} exceeds maximum DuckPGQ CSR limit {DUCKDB_PUSHDOWN_MAX_EDGES}",
                edges.len()
            ),
        ));
    }
    if nodes.is_empty() {
        return Ok(Vec::new());
    }

    let spill = TempSpillDir::create()?;
    let conn = open_isolated_pushdown_conn(&spill)?;
    load_compact_graph_tables(&conn, nodes, edges)?;

    let csr_loaded = conn
        .execute_batch("LOAD duckpgq; SET active_grammar_extensions = ['duckpgq'];")
        .is_ok();
    if csr_loaded && let Ok(csr_outcomes) = try_run_duckpgq_csr_sql(&conn, algo, nodes, params) {
        return Ok(csr_outcomes);
    }

    if params.get("source_node_id").is_some() && params.get("max_hops").is_some() {
        solve_shortest_hop_fallback(&conn, nodes, params)
    } else if params
        .get("local_clustering")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        solve_local_clustering_fallback(&conn, nodes)
    } else if supports_duckdb_pushdown(algo) {
        execute_duckdb_pushdown_all(algo, nodes, edges, params)
    } else {
        solve_local_clustering_fallback(&conn, nodes)
    }
}

fn try_run_duckpgq_csr_sql(
    conn: &duckdb::Connection,
    _algo: GraphAlgo,
    nodes: &[(Uuid, String)],
    params: &serde_json::Value,
) -> Result<Vec<PushdownNodeOutcome>, AppError> {
    conn.execute_batch(
        "CREATE OR REPLACE PROPERTY GRAPH _pg_csr \
         VERTEX TABLES (_tmp_nodes) \
         EDGE TABLES (_tmp_edges SOURCE KEY (src_idx) REFERENCES _tmp_nodes (idx) \
         DESTINATION KEY (dst_idx) REFERENCES _tmp_nodes (idx));",
    )
    .map_err(|e| AppError::Database(e.to_string()))?;

    let use_shortest = params.get("source_node_id").is_some() && params.get("max_hops").is_some();
    let mut scores = vec![0.0_f64; nodes.len()];
    let sql = if use_shortest {
        let src_str = params
            .get("source_node_id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .replace('\'', "''");
        let max_h = params
            .get("max_hops")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(4)
            .clamp(1, 16);
        format!(
            "SELECT idx_dst, MIN(path_len)::DOUBLE AS score \
             FROM GRAPH_TABLE (_pg_csr MATCH ANY SHORTEST \
             (v0:_tmp_nodes WHERE v0.node_id = '{src_str}')-[e:_tmp_edges]{{1,{max_h}}}->(v1:_tmp_nodes) \
             COLUMNS (v1.idx AS idx_dst, path_length(e) AS path_len)) GROUP BY idx_dst"
        )
    } else {
        String::from(
            "SELECT idx_v AS idx_dst, lcc::DOUBLE AS score \
             FROM local_clustering_coefficient(_pg_csr, '_tmp_nodes', '_tmp_edges')",
        )
    };
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| AppError::Database(e.to_string()))?;
    let mut rows = stmt
        .query([])
        .map_err(|e| AppError::Database(e.to_string()))?;
    while let Some(r) = rows.next().map_err(|e| AppError::Database(e.to_string()))? {
        let idx_u32: u32 = r.get(0).map_err(|e| AppError::Database(e.to_string()))?;
        let val: f64 = r.get(1).map_err(|e| AppError::Database(e.to_string()))?;
        if let Ok(pos) = usize::try_from(idx_u32)
            && let Some(slot) = scores.get_mut(pos)
        {
            *slot = val;
        }
    }
    Ok(nodes
        .iter()
        .enumerate()
        .map(|(i, (nid, title))| PushdownNodeOutcome {
            node_id: *nid,
            title: title.clone(),
            score: Some(scores.get(i).copied().unwrap_or(0.0)),
            community: None,
        })
        .collect())
}

fn solve_local_clustering_fallback(
    conn: &duckdb::Connection,
    nodes: &[(Uuid, String)],
) -> Result<Vec<PushdownNodeOutcome>, AppError> {
    let mut scores = vec![0.0_f64; nodes.len()];
    let mut stmt = conn
        .prepare(
            "WITH undir AS (
                 SELECT src_idx AS u, dst_idx AS v FROM _tmp_edges WHERE src_idx <> dst_idx
                 UNION
                 SELECT dst_idx AS u, src_idx AS v FROM _tmp_edges WHERE src_idx <> dst_idx
             ),
             deg AS (
                 SELECT u, COUNT(*)::DOUBLE AS d FROM undir GROUP BY u
             ),
             tri AS (
                 SELECT a.u, COUNT(*)::DOUBLE AS closed_pairs
                   FROM undir a
                   JOIN undir b ON a.u = b.u AND a.v < b.v
                   JOIN undir c ON c.u = a.v AND c.v = b.v
                  GROUP BY a.u
             )
             SELECT n.idx,
                    CASE WHEN COALESCE(d.d, 0.0) >= 2.0
                         THEN (2.0 * COALESCE(t.closed_pairs, 0.0)) / (d.d * (d.d - 1.0))
                         ELSE 0.0 END AS score
               FROM _tmp_nodes n
               LEFT JOIN deg d ON d.u = n.idx
               LEFT JOIN tri t ON t.u = n.idx",
        )
        .map_err(|e| {
            AppError::Database(format!("prepare local clustering fallback failed: {e}"))
        })?;
    let mut rows = stmt
        .query([])
        .map_err(|e| AppError::Database(format!("query local clustering fallback failed: {e}")))?;
    while let Some(r) = rows
        .next()
        .map_err(|e| AppError::Database(format!("read local clustering row failed: {e}")))?
    {
        let idx_u32: u32 = r.get(0).map_err(|e| AppError::Database(e.to_string()))?;
        let val: f64 = r.get(1).map_err(|e| AppError::Database(e.to_string()))?;
        if let Ok(pos) = usize::try_from(idx_u32)
            && let Some(slot) = scores.get_mut(pos)
        {
            *slot = val;
        }
    }
    Ok(nodes
        .iter()
        .enumerate()
        .map(|(i, (nid, title))| PushdownNodeOutcome {
            node_id: *nid,
            title: title.clone(),
            score: Some(scores.get(i).copied().unwrap_or(0.0)),
            community: None,
        })
        .collect())
}

fn solve_shortest_hop_fallback(
    conn: &duckdb::Connection,
    nodes: &[(Uuid, String)],
    params: &serde_json::Value,
) -> Result<Vec<PushdownNodeOutcome>, AppError> {
    let src_str = params
        .get("source_node_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .replace('\'', "''");
    let max_h = params
        .get("max_hops")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(4)
        .clamp(1, 16);
    let mut scores = vec![0.0_f64; nodes.len()];
    let sql = format!(
        "WITH RECURSIVE bfs(node_idx, hops) AS (
             SELECT idx, 0 FROM _tmp_nodes WHERE node_id = '{src_str}'
             UNION ALL
             SELECT e.dst_idx, b.hops + 1
               FROM bfs b
               JOIN _tmp_edges e ON e.src_idx = b.node_idx
              WHERE b.hops < {max_h}
         ),
         best AS (
             SELECT node_idx, MIN(hops) AS min_hops FROM bfs GROUP BY node_idx
         )
         SELECT node_idx,
                CASE WHEN min_hops > 0 THEN 1.0 / min_hops::DOUBLE ELSE 1.0 END AS score
           FROM best"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| AppError::Database(format!("prepare shortest hop fallback failed: {e}")))?;
    let mut rows = stmt
        .query([])
        .map_err(|e| AppError::Database(format!("query shortest hop fallback failed: {e}")))?;
    while let Some(r) = rows
        .next()
        .map_err(|e| AppError::Database(format!("read shortest hop row failed: {e}")))?
    {
        let idx_u32: u32 = r.get(0).map_err(|e| AppError::Database(e.to_string()))?;
        let val: f64 = r.get(1).map_err(|e| AppError::Database(e.to_string()))?;
        if let Ok(pos) = usize::try_from(idx_u32)
            && let Some(slot) = scores.get_mut(pos)
        {
            *slot = val;
        }
    }
    Ok(nodes
        .iter()
        .enumerate()
        .map(|(i, (nid, title))| PushdownNodeOutcome {
            node_id: *nid,
            title: title.clone(),
            score: Some(scores.get(i).copied().unwrap_or(0.0)),
            community: None,
        })
        .collect())
}

/// Executes `algo` via `DuckDB` relational algebra and returns full node outcomes for persistence.
pub(crate) fn execute_duckdb_pushdown_all(
    algo: GraphAlgo,
    nodes: &[(Uuid, String)],
    edges: &[(Uuid, Uuid, f64)],
    params: &serde_json::Value,
) -> Result<Vec<PushdownNodeOutcome>, AppError> {
    if !supports_duckdb_pushdown(algo) {
        return Err(AppError::bad(
            "LIMIT_OUT_OF_RANGE",
            format!(
                "algorithm {} exceeds {PETGRAPH_MAX_EDGES} edges in-memory limit and is not supported by DUCKDB_PUSHDOWN",
                algo.as_str()
            ),
        ));
    }
    if edges.len() > DUCKDB_PUSHDOWN_MAX_EDGES {
        return Err(AppError::bad(
            "LIMIT_OUT_OF_RANGE",
            format!(
                "subgraph edge count {} exceeds maximum pushdown limit {DUCKDB_PUSHDOWN_MAX_EDGES}",
                edges.len()
            ),
        ));
    }
    if nodes.is_empty() {
        return Ok(Vec::new());
    }

    let spill = TempSpillDir::create()?;
    let conn = open_isolated_pushdown_conn(&spill)?;
    load_compact_graph_tables(&conn, nodes, edges)?;

    match algo {
        GraphAlgo::Degree => solve_degree_pushdown(&conn, nodes, params),
        GraphAlgo::ConnectedComponents | GraphAlgo::WeaklyConnected => {
            let max_iters = resolve_pushdown_iters(params);
            solve_connected_components_pushdown(&conn, nodes, max_iters)
        }
        GraphAlgo::LabelPropagation => {
            let max_iters = resolve_pushdown_iters(params);
            solve_label_propagation_pushdown(&conn, nodes, max_iters)
        }
        GraphAlgo::Pagerank => solve_pagerank_pushdown(&conn, nodes, params),
        GraphAlgo::Kcore => solve_kcore_pushdown(&conn, nodes),
        GraphAlgo::StronglyConnected
        | GraphAlgo::Louvain
        | GraphAlgo::BetweennessCentrality
        | GraphAlgo::LeidenMultiplex
        | GraphAlgo::TemporalMotif
        | GraphAlgo::MaxFlowMinCut
        | GraphAlgo::HypergraphCentrality
        | GraphAlgo::NestedSbm
        | GraphAlgo::WeightedBetweennessApprox => Err(AppError::bad(
            "LIMIT_OUT_OF_RANGE",
            "algorithm is not supported by DUCKDB_PUSHDOWN",
        )),
    }
}

fn open_isolated_pushdown_conn(spill: &TempSpillDir) -> Result<duckdb::Connection, AppError> {
    let conn = duckdb::Connection::open_in_memory()
        .map_err(|err| AppError::Database(format!("open duckdb pushdown session failed: {err}")))?;
    let escaped_dir = spill.0.to_string_lossy().replace('\'', "''");
    conn.execute_batch(&format!(
        "SET autoinstall_known_extensions = false;
         SET temp_directory = '{escaped_dir}';
         SET memory_limit = '1GB';
         SET max_temp_directory_size = '2GB';
         SET enable_external_access = false;"
    ))
    .map_err(|err| AppError::Database(format!("configure duckdb pushdown limits failed: {err}")))?;
    Ok(conn)
}

fn load_compact_graph_tables(
    conn: &duckdb::Connection,
    nodes: &[(Uuid, String)],
    edges: &[(Uuid, Uuid, f64)],
) -> Result<(), AppError> {
    conn.execute_batch(
        "CREATE TABLE _tmp_nodes (idx UINTEGER NOT NULL, node_id VARCHAR NOT NULL, title VARCHAR NOT NULL);
         CREATE TABLE _tmp_edges (src_idx UINTEGER NOT NULL, dst_idx UINTEGER NOT NULL, weight DOUBLE NOT NULL);",
    )
    .map_err(|err| AppError::Database(format!("create _tmp_nodes/_tmp_edges failed: {err}")))?;

    let mut idx_by_uuid: HashMap<Uuid, u32> = HashMap::with_capacity(nodes.len());
    {
        let mut node_app = conn
            .appender("_tmp_nodes")
            .map_err(|err| AppError::Database(format!("open _tmp_nodes appender failed: {err}")))?;
        for (pos, (nid, title)) in nodes.iter().enumerate() {
            let idx = u32::try_from(pos).map_err(|_| {
                AppError::bad("LIMIT_OUT_OF_RANGE", "node count exceeds u32 capacity")
            })?;
            idx_by_uuid.insert(*nid, idx);
            let nid_str = nid.to_string();
            node_app
                .append_row(duckdb::params![idx, nid_str.as_str(), title.as_str()])
                .map_err(|err| AppError::Database(format!("append _tmp_nodes failed: {err}")))?;
        }
        node_app
            .flush()
            .map_err(|err| AppError::Database(format!("flush _tmp_nodes failed: {err}")))?;
    }

    {
        let mut edge_app = conn
            .appender("_tmp_edges")
            .map_err(|err| AppError::Database(format!("open _tmp_edges appender failed: {err}")))?;
        for &(src, dst, raw_w) in edges {
            if let (Some(&u), Some(&v)) = (idx_by_uuid.get(&src), idx_by_uuid.get(&dst)) {
                let w = if raw_w.is_finite() {
                    raw_w.max(1e-9)
                } else {
                    1.0
                };
                edge_app
                    .append_row(duckdb::params![u, v, w])
                    .map_err(|err| {
                        AppError::Database(format!("append _tmp_edges failed: {err}"))
                    })?;
            }
        }
        edge_app
            .flush()
            .map_err(|err| AppError::Database(format!("flush _tmp_edges failed: {err}")))?;
    }
    Ok(())
}

fn resolve_pushdown_iters(params: &serde_json::Value) -> usize {
    params
        .get("max_iter")
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .map_or(MAX_PUSHDOWN_ITERATIONS, |v| {
            v.clamp(1, MAX_PUSHDOWN_ITERATIONS)
        })
}

fn solve_degree_pushdown(
    conn: &duckdb::Connection,
    nodes: &[(Uuid, String)],
    params: &serde_json::Value,
) -> Result<Vec<PushdownNodeOutcome>, AppError> {
    let dir_str = params
        .get("direction")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("BOTH")
        .to_ascii_uppercase();

    let sql = match dir_str.as_str() {
        "OUT" => {
            "WITH deg AS (
                 SELECT n.idx, COALESCE(o.cnt, 0)::DOUBLE AS d
                   FROM _tmp_nodes n
                   LEFT JOIN (SELECT src_idx AS idx, COUNT(*) AS cnt FROM _tmp_edges GROUP BY src_idx) o
                     ON o.idx = n.idx
             )
             SELECT idx, COALESCE(d / NULLIF(MAX(d) OVER (), 0.0), 0.0) AS score
               FROM deg
              ORDER BY idx ASC"
        }
        "IN" => {
            "WITH deg AS (
                 SELECT n.idx, COALESCE(i.cnt, 0)::DOUBLE AS d
                   FROM _tmp_nodes n
                   LEFT JOIN (SELECT dst_idx AS idx, COUNT(*) AS cnt FROM _tmp_edges GROUP BY dst_idx) i
                     ON i.idx = n.idx
             )
             SELECT idx, COALESCE(d / NULLIF(MAX(d) OVER (), 0.0), 0.0) AS score
               FROM deg
              ORDER BY idx ASC"
        }
        "BOTH" => {
            "WITH deg AS (
                 SELECT n.idx, (COALESCE(o.cnt, 0) + COALESCE(i.cnt, 0))::DOUBLE AS d
                   FROM _tmp_nodes n
                   LEFT JOIN (SELECT src_idx AS idx, COUNT(*) AS cnt FROM _tmp_edges GROUP BY src_idx) o
                     ON o.idx = n.idx
                   LEFT JOIN (SELECT dst_idx AS idx, COUNT(*) AS cnt FROM _tmp_edges GROUP BY dst_idx) i
                     ON i.idx = n.idx
             )
             SELECT idx, COALESCE(d / NULLIF(MAX(d) OVER (), 0.0), 0.0) AS score
               FROM deg
              ORDER BY idx ASC"
        }
        other => {
            return Err(AppError::bad(
                "INVALID_ARGUMENT",
                format!("invalid degree direction '{other}' (expected IN, OUT, or BOTH)"),
            ));
        }
    };

    let mut stmt = conn
        .prepare(sql)
        .map_err(|err| AppError::Database(format!("prepare degree pushdown SQL failed: {err}")))?;
    let mut rows = stmt
        .query([])
        .map_err(|err| AppError::Database(format!("execute degree pushdown SQL failed: {err}")))?;

    let mut scores = vec![0.0_f64; nodes.len()];
    while let Some(row) = rows
        .next()
        .map_err(|err| AppError::Database(format!("read degree row failed: {err}")))?
    {
        let idx_u32: u32 = row
            .get(0)
            .map_err(|err| AppError::Database(format!("decode degree idx failed: {err}")))?;
        let score: f64 = row
            .get(1)
            .map_err(|err| AppError::Database(format!("decode degree score failed: {err}")))?;
        if let Ok(pos) = usize::try_from(idx_u32)
            && let Some(slot) = scores.get_mut(pos)
        {
            *slot = score.clamp(0.0, 1.0);
        }
    }

    Ok(nodes
        .iter()
        .enumerate()
        .map(|(i, (nid, title))| PushdownNodeOutcome {
            node_id: *nid,
            title: title.clone(),
            score: Some(scores.get(i).copied().unwrap_or(0.0)),
            community: None,
        })
        .collect())
}

fn solve_connected_components_pushdown(
    conn: &duckdb::Connection,
    nodes: &[(Uuid, String)],
    max_iters: usize,
) -> Result<Vec<PushdownNodeOutcome>, AppError> {
    conn.execute_batch(
        "CREATE TABLE _sym_edges AS
         SELECT DISTINCT src_idx AS u, dst_idx AS v FROM _tmp_edges WHERE src_idx <> dst_idx
         UNION
         SELECT DISTINCT dst_idx AS u, src_idx AS v FROM _tmp_edges WHERE src_idx <> dst_idx;
         CREATE TABLE _labels AS SELECT idx, idx AS label FROM _tmp_nodes;",
    )
    .map_err(|err| AppError::Database(format!("init CC pushdown tables failed: {err}")))?;

    for _ in 0..max_iters {
        conn.execute_batch(
            "DROP TABLE IF EXISTS _nbr_step;
             CREATE TABLE _nbr_step AS
             SELECT cur.idx,
                    LEAST(cur.label, COALESCE(nbr.min_lbl, cur.label)) AS label
               FROM _labels cur
               LEFT JOIN (
                    SELECT e.u AS idx, MIN(l.label) AS min_lbl
                      FROM _sym_edges e
                      JOIN _labels l ON l.idx = e.v
                     GROUP BY e.u
               ) nbr ON nbr.idx = cur.idx;
             DROP TABLE IF EXISTS _next_labels;
             CREATE TABLE _next_labels AS
             SELECT s.idx, p.label AS label
               FROM _nbr_step s
               JOIN _nbr_step p ON p.idx = s.label;",
        )
        .map_err(|err| AppError::Database(format!("iterate CC pushdown step failed: {err}")))?;

        let changed = count_changed_labels(conn)?;
        conn.execute_batch("DROP TABLE _labels; ALTER TABLE _next_labels RENAME TO _labels;")
            .map_err(|err| AppError::Database(format!("swap CC _labels failed: {err}")))?;
        if changed == 0 {
            break;
        }
    }

    read_canonical_communities(conn, nodes)
}

fn solve_label_propagation_pushdown(
    conn: &duckdb::Connection,
    nodes: &[(Uuid, String)],
    max_iters: usize,
) -> Result<Vec<PushdownNodeOutcome>, AppError> {
    conn.execute_batch(
        "CREATE TABLE _w_edges AS
         SELECT u, v, SUM(weight) AS weight
           FROM (
               SELECT src_idx AS u, dst_idx AS v, weight FROM _tmp_edges WHERE src_idx <> dst_idx
               UNION ALL
               SELECT dst_idx AS u, src_idx AS v, weight FROM _tmp_edges WHERE src_idx <> dst_idx
               UNION ALL
               SELECT idx AS u, idx AS v, 1e-6 AS weight FROM _tmp_nodes
           ) raw
          GROUP BY u, v;
         CREATE TABLE _labels AS SELECT idx, idx AS label FROM _tmp_nodes;",
    )
    .map_err(|err| AppError::Database(format!("init LPA pushdown tables failed: {err}")))?;

    for _ in 0..max_iters {
        conn.execute_batch(
            "DROP TABLE IF EXISTS _next_labels;
             CREATE TABLE _next_labels AS
             WITH ranked AS (
                 SELECT e.v AS dst_idx,
                        l.label AS cand_label
                   FROM _w_edges e
                   JOIN _labels l ON l.idx = e.u
                  GROUP BY e.v, l.label
                QUALIFY ROW_NUMBER() OVER (
                    PARTITION BY e.v
                    ORDER BY SUM(e.weight) DESC, l.label ASC
                ) = 1
             )
             SELECT cur.idx,
                    COALESCE(r.cand_label, cur.label) AS label
               FROM _labels cur
               LEFT JOIN ranked r ON r.dst_idx = cur.idx;",
        )
        .map_err(|err| AppError::Database(format!("iterate LPA pushdown step failed: {err}")))?;

        let changed = count_changed_labels(conn)?;
        conn.execute_batch("DROP TABLE _labels; ALTER TABLE _next_labels RENAME TO _labels;")
            .map_err(|err| AppError::Database(format!("swap LPA _labels failed: {err}")))?;
        if changed == 0 {
            break;
        }
    }

    read_canonical_communities(conn, nodes)
}

fn pushdown_usize_to_f64(val: usize) -> f64 {
    u32::try_from(val).map_or_else(|_| val.to_string().parse::<f64>().unwrap_or(0.0), f64::from)
}

fn pushdown_i64_to_f64(val: i64) -> f64 {
    i32::try_from(val).map_or_else(|_| val.to_string().parse::<f64>().unwrap_or(0.0), f64::from)
}

fn parse_pagerank_pushdown_params(
    params: &serde_json::Value,
) -> Result<(f64, usize, f64), AppError> {
    let damping = params
        .get("damping")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.85);
    if !(0.0 < damping && damping < 1.0 && damping.is_finite()) {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "damping must be finite in (0.0, 1.0)",
        ));
    }

    let max_iter = match params.get("max_iter").and_then(serde_json::Value::as_u64) {
        Some(raw) => {
            let parsed = usize::try_from(raw).map_err(|_| {
                AppError::bad("INVALID_ARGUMENT", "max_iter exceeds usize capacity")
            })?;
            if !(1..=10_000).contains(&parsed) {
                return Err(AppError::bad(
                    "INVALID_ARGUMENT",
                    "max_iter must be in 1..=10000",
                ));
            }
            parsed.min(200)
        }
        None => 50,
    };

    let tol = params
        .get("tol")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(1e-6);
    if !(tol > 0.0 && tol.is_finite()) {
        return Err(AppError::bad("INVALID_ARGUMENT", "tol must be positive"));
    }
    Ok((damping, max_iter, tol))
}

fn read_pagerank_pushdown_outcomes(
    conn: &duckdb::Connection,
    nodes: &[(Uuid, String)],
    init_rank: f64,
) -> Result<Vec<PushdownNodeOutcome>, AppError> {
    let mut stmt = conn
        .prepare("SELECT idx, rank FROM _pr_rank ORDER BY idx ASC")
        .map_err(|err| AppError::Database(format!("prepare PageRank output SQL failed: {err}")))?;
    let mut rows = stmt
        .query([])
        .map_err(|err| AppError::Database(format!("query PageRank output failed: {err}")))?;

    let mut scores = vec![init_rank; nodes.len()];
    while let Some(row) = rows
        .next()
        .map_err(|err| AppError::Database(format!("read PageRank row failed: {err}")))?
    {
        let idx_u32: u32 = row
            .get(0)
            .map_err(|err| AppError::Database(format!("decode PageRank idx failed: {err}")))?;
        let rank: f64 = row
            .get(1)
            .map_err(|err| AppError::Database(format!("decode PageRank score failed: {err}")))?;
        if let Ok(pos) = usize::try_from(idx_u32)
            && let Some(slot) = scores.get_mut(pos)
        {
            *slot = rank.max(0.0);
        }
    }

    Ok(nodes
        .iter()
        .enumerate()
        .map(|(i, (nid, title))| PushdownNodeOutcome {
            node_id: *nid,
            title: title.clone(),
            score: Some(scores.get(i).copied().unwrap_or(0.0)),
            community: None,
        })
        .collect())
}

fn solve_pagerank_pushdown(
    conn: &duckdb::Connection,
    nodes: &[(Uuid, String)],
    params: &serde_json::Value,
) -> Result<Vec<PushdownNodeOutcome>, AppError> {
    let (damping, max_iter, tol) = parse_pagerank_pushdown_params(params)?;
    let n_f64 = pushdown_usize_to_f64(nodes.len());
    let init_rank = 1.0 / n_f64;
    let teleport = (1.0 - damping) / n_f64;

    conn.execute_batch(&format!(
        "CREATE TABLE _pr_out AS
         SELECT src_idx, SUM(weight) AS out_w FROM _tmp_edges GROUP BY src_idx;
         CREATE TABLE _pr_trans AS
         SELECT e.src_idx, e.dst_idx, SUM(e.weight) / o.out_w AS prob
           FROM _tmp_edges e
           JOIN _pr_out o ON o.src_idx = e.src_idx
          WHERE o.out_w > 0.0
          GROUP BY e.src_idx, e.dst_idx, o.out_w;
         CREATE TABLE _pr_dangling AS
         SELECT n.idx
           FROM _tmp_nodes n
           LEFT JOIN _pr_out o ON o.src_idx = n.idx
          WHERE COALESCE(o.out_w, 0.0) <= 0.0;
         CREATE TABLE _pr_rank AS
         SELECT idx, {init_rank}::DOUBLE AS rank FROM _tmp_nodes;"
    ))
    .map_err(|err| AppError::Database(format!("init PageRank pushdown tables failed: {err}")))?;

    for _ in 0..max_iter {
        let dangling_mass: f64 = conn
            .query_row(
                "SELECT COALESCE(SUM(r.rank), 0.0)::DOUBLE
                   FROM _pr_dangling d
                   JOIN _pr_rank r ON r.idx = d.idx",
                [],
                |row| row.get(0),
            )
            .map_err(|err| {
                AppError::Database(format!("sum PageRank dangling mass failed: {err}"))
            })?;
        let base = teleport + damping * (dangling_mass / n_f64);

        conn.execute_batch(&format!(
            "DROP TABLE IF EXISTS _pr_next;
             CREATE TABLE _pr_next AS
             SELECT n.idx,
                    ({base}::DOUBLE + {damping}::DOUBLE * COALESCE(inc.mass, 0.0)) AS rank
               FROM _tmp_nodes n
               LEFT JOIN (
                   SELECT t.dst_idx AS idx, SUM(r.rank * t.prob) AS mass
                     FROM _pr_trans t
                     JOIN _pr_rank r ON r.idx = t.src_idx
                    GROUP BY t.dst_idx
               ) inc ON inc.idx = n.idx;"
        ))
        .map_err(|err| {
            AppError::Database(format!("iterate PageRank pushdown step failed: {err}"))
        })?;

        let l1_diff: f64 = conn
            .query_row(
                "SELECT COALESCE(SUM(ABS(n.rank - c.rank)), 0.0)::DOUBLE
                   FROM _pr_next n
                   JOIN _pr_rank c ON c.idx = n.idx",
                [],
                |row| row.get(0),
            )
            .map_err(|err| AppError::Database(format!("compute PageRank L1 diff failed: {err}")))?;

        conn.execute_batch("DROP TABLE _pr_rank; ALTER TABLE _pr_next RENAME TO _pr_rank;")
            .map_err(|err| AppError::Database(format!("swap PageRank _pr_rank failed: {err}")))?;

        if l1_diff <= tol {
            break;
        }
    }

    read_pagerank_pushdown_outcomes(conn, nodes, init_rank)
}

fn solve_kcore_pushdown(
    conn: &duckdb::Connection,
    nodes: &[(Uuid, String)],
) -> Result<Vec<PushdownNodeOutcome>, AppError> {
    conn.execute_batch(
        "CREATE TABLE _kc_edges AS
         SELECT DISTINCT src_idx AS u, dst_idx AS v FROM _tmp_edges WHERE src_idx <> dst_idx
         UNION
         SELECT DISTINCT dst_idx AS u, src_idx AS v FROM _tmp_edges WHERE src_idx <> dst_idx;
         CREATE TABLE _kc_active AS
         SELECT n.idx, COALESCE(d.deg, 0)::BIGINT AS deg
           FROM _tmp_nodes n
           LEFT JOIN (SELECT u AS idx, COUNT(*) AS deg FROM _kc_edges GROUP BY u) d
             ON d.idx = n.idx;
         CREATE TABLE _kc_core (idx UINTEGER NOT NULL, core BIGINT NOT NULL);",
    )
    .map_err(|err| AppError::Database(format!("init KCore pushdown tables failed: {err}")))?;

    let mut cur_k: i64 = 0;
    let max_outer = nodes.len().saturating_add(1);
    for _ in 0..max_outer {
        let min_deg: Option<i64> = conn
            .query_row("SELECT MIN(deg)::BIGINT FROM _kc_active", [], |row| {
                row.get(0)
            })
            .map_err(|err| AppError::Database(format!("query KCore min degree failed: {err}")))?;
        let Some(min_d) = min_deg else {
            break;
        };
        if min_d > cur_k {
            cur_k = min_d;
        }

        for _ in 0..max_outer {
            let peel_cnt: i64 = conn
                .query_row(
                    "SELECT COUNT(*)::BIGINT FROM _kc_active WHERE deg <= ?",
                    duckdb::params![cur_k],
                    |row| row.get(0),
                )
                .map_err(|err| {
                    AppError::Database(format!("count KCore peel wave failed: {err}"))
                })?;
            if peel_cnt == 0 {
                break;
            }
            conn.execute_batch(&format!(
                "DROP TABLE IF EXISTS _kc_peel;
                 CREATE TABLE _kc_peel AS SELECT idx FROM _kc_active WHERE deg <= {cur_k};
                 INSERT INTO _kc_core SELECT idx, {cur_k}::BIGINT FROM _kc_peel;
                 DELETE FROM _kc_active WHERE idx IN (SELECT idx FROM _kc_peel);
                 DROP TABLE IF EXISTS _kc_dec;
                 CREATE TABLE _kc_dec AS
                 SELECT e.v AS idx, COUNT(*)::BIGINT AS drop_cnt
                   FROM _kc_edges e
                   JOIN _kc_peel p ON p.idx = e.u
                   JOIN _kc_active a ON a.idx = e.v
                  GROUP BY e.v;
                 UPDATE _kc_active
                    SET deg = GREATEST(deg - d.drop_cnt, 0)
                   FROM _kc_dec d
                  WHERE _kc_active.idx = d.idx;"
            ))
            .map_err(|err| AppError::Database(format!("peel KCore wave failed: {err}")))?;
        }
        cur_k = cur_k.saturating_add(1);
    }

    let mut stmt = conn
        .prepare("SELECT idx, core FROM _kc_core ORDER BY idx ASC")
        .map_err(|err| AppError::Database(format!("prepare KCore output SQL failed: {err}")))?;
    let mut rows = stmt
        .query([])
        .map_err(|err| AppError::Database(format!("query KCore output failed: {err}")))?;

    let mut cores = vec![0_i64; nodes.len()];
    while let Some(row) = rows
        .next()
        .map_err(|err| AppError::Database(format!("read KCore row failed: {err}")))?
    {
        let idx_u32: u32 = row
            .get(0)
            .map_err(|err| AppError::Database(format!("decode KCore idx failed: {err}")))?;
        let core_val: i64 = row
            .get(1)
            .map_err(|err| AppError::Database(format!("decode KCore value failed: {err}")))?;
        if let Ok(pos) = usize::try_from(idx_u32)
            && let Some(slot) = cores.get_mut(pos)
        {
            *slot = core_val.max(0);
        }
    }

    Ok(nodes
        .iter()
        .enumerate()
        .map(|(i, (nid, title))| {
            let core_num = cores.get(i).copied().unwrap_or(0);
            let core_score = pushdown_i64_to_f64(core_num);
            PushdownNodeOutcome {
                node_id: *nid,
                title: title.clone(),
                score: Some(core_score),
                community: Some(core_num),
            }
        })
        .collect())
}

fn count_changed_labels(conn: &duckdb::Connection) -> Result<i64, AppError> {
    conn.query_row(
        "SELECT COUNT(*) FROM _next_labels n JOIN _labels c ON c.idx = n.idx WHERE n.label <> c.label",
        [],
        |row| row.get::<_, i64>(0),
    )
    .map_err(|err| AppError::Database(format!("count changed pushdown labels failed: {err}")))
}

fn read_canonical_communities(
    conn: &duckdb::Connection,
    nodes: &[(Uuid, String)],
) -> Result<Vec<PushdownNodeOutcome>, AppError> {
    let mut stmt = conn
        .prepare(
            "WITH comp_stats AS (
                 SELECT label, COUNT(*) AS comp_size, MIN(idx) AS first_idx
                   FROM _labels
                  GROUP BY label
             ),
             comp_remap AS (
                 SELECT label,
                        (ROW_NUMBER() OVER (ORDER BY comp_size DESC, first_idx ASC) - 1)::BIGINT AS comm_id
                   FROM comp_stats
             )
             SELECT l.idx, r.comm_id
               FROM _labels l
               JOIN comp_remap r ON r.label = l.label
              ORDER BY l.idx ASC",
        )
        .map_err(|err| AppError::Database(format!("prepare canonical community SQL failed: {err}")))?;

    let mut rows = stmt
        .query([])
        .map_err(|err| AppError::Database(format!("query canonical communities failed: {err}")))?;
    let mut comms = vec![0_i64; nodes.len()];
    while let Some(row) = rows
        .next()
        .map_err(|err| AppError::Database(format!("read community row failed: {err}")))?
    {
        let idx_u32: u32 = row
            .get(0)
            .map_err(|err| AppError::Database(format!("decode community idx failed: {err}")))?;
        let comm_id: i64 = row
            .get(1)
            .map_err(|err| AppError::Database(format!("decode community id failed: {err}")))?;
        if let Ok(pos) = usize::try_from(idx_u32)
            && let Some(slot) = comms.get_mut(pos)
        {
            *slot = comm_id;
        }
    }

    Ok(nodes
        .iter()
        .enumerate()
        .map(|(i, (nid, title))| PushdownNodeOutcome {
            node_id: *nid,
            title: title.clone(),
            score: None,
            community: Some(comms.get(i).copied().unwrap_or(0)),
        })
        .collect())
}

pub(crate) fn rank_pushdown_top(
    outcomes: &[PushdownNodeOutcome],
    limit: usize,
) -> Vec<AlgoTopEntry> {
    let mut entries: Vec<AlgoTopEntry> = outcomes
        .iter()
        .map(|o| AlgoTopEntry {
            node_id: o.node_id,
            title: o.title.clone(),
            score: o.score,
            community: o.community,
        })
        .collect();

    entries.sort_by(|a, b| match (a.score, b.score) {
        (Some(sa), Some(sb)) => sb.total_cmp(&sa).then_with(|| a.node_id.cmp(&b.node_id)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a
            .community
            .cmp(&b.community)
            .then_with(|| a.node_id.cmp(&b.node_id)),
    });
    entries.truncate(limit);
    entries
}

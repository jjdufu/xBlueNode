//! `DuckLake` Arrow panel streaming extractor, `Rayon` multi-core `ALL_ORIGINS` replay executor,
//! and trajectory series materializer (`01-STEP36` §36.0, §36.2).

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::time::Instant;

use arrow::array::{
    Array, ArrayRef, BooleanArray, Float32Array, Float64Array, Int8Array, Int16Array, Int32Array,
    Int64Array, LargeStringArray, RecordBatch, StringArray, StringViewArray, UInt8Array,
    UInt16Array, UInt32Array, UInt64Array,
};
use arrow::datatypes::SchemaRef;
use arrow::util::display::{ArrayFormatter, FormatOptions};
use axpoint_domain::AppError;
use axpoint_domain::analytics::rayon::prelude::*;
use axpoint_domain::enums::ReplayOriginMode;
use axpoint_domain::guard::PolicyContext;
use axpoint_domain::sim::{
    PanelEntityBar, PanelReplayExecutionOutput, PanelReplaySpec, PanelStepSlice,
    ReplaySlotSnapshot, ReplayStepPoint, SimReplaySeriesResponse, SingleOriginReplayResult,
    eligible_origin_indices, run_single_origin_replay, summarize_cohort_runs,
};
use uuid::Uuid;

use crate::profiling::format_tenant_lake_table;
use crate::session::{LiveConnectionSpec, MAX_QUERY_TIMEOUT_MS, SessionPool, TenantDb};
use crate::sql_guard::{GuardOptions, REPLAY_MAX_ROWS, TenantCatalog, guard_for_replay};

const INSERT_CHUNK_SIZE: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum StepSortKey {
    Int(i64),
    Text(String),
}

struct PanelColIndices {
    time_idx: usize,
    entity_idx: usize,
    rank_score_idx: usize,
    entry_price_idx: usize,
    mark_price_idx: usize,
    group_idx: Option<usize>,
    regime_idx: Option<usize>,
    entry_blocked_idx: Option<usize>,
    exit_blocked_idx: Option<usize>,
    wide_benchmarks: Vec<(String, usize)>,
}

/// Executes `SINGLE_ORIGIN` or multi-core `Rayon` `ALL_ORIGINS` panel-slot replay over in-memory
/// [`PanelStepSlice`]s (`01-STEP36` §36.2).
///
/// # Errors
/// Returns [`AppError::BadRequest`] (`INVALID_ARGUMENT`) when `spec` is invalid, `origin_step`
/// is missing, or the panel has fewer steps than `spec.effective_tenure_steps()`.
pub fn execute_replay_parallel(
    spec: &PanelReplaySpec,
    steps: &[PanelStepSlice],
) -> Result<PanelReplayExecutionOutput, AppError> {
    let started = Instant::now();
    spec.validate()?;

    match spec.origin_mode {
        ReplayOriginMode::SingleOrigin => {
            let origin_idx = if let Some(target_key) = &spec.origin_step {
                steps
                    .iter()
                    .position(|s| &s.step_key == target_key)
                    .ok_or_else(|| {
                        AppError::bad(
                            "INVALID_ARGUMENT",
                            format!("origin_step '{target_key}' not found in panel"),
                        )
                    })?
            } else {
                0
            };
            let primary = run_single_origin_replay(spec, steps, origin_idx)?;
            let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            Ok(PanelReplayExecutionOutput {
                origin_mode: ReplayOriginMode::SingleOrigin,
                primary,
                cohort: None,
                duration_ms,
            })
        }
        ReplayOriginMode::AllOrigins => {
            let origins = eligible_origin_indices(spec, steps.len());
            if origins.is_empty() {
                return Err(AppError::bad(
                    "INVALID_ARGUMENT",
                    format!(
                        "panel length {} is shorter than effective tenure_steps {}",
                        steps.len(),
                        spec.effective_tenure_steps()
                    ),
                ));
            }
            let first_origin = origins.first().copied().unwrap_or(0);
            let runs: Vec<SingleOriginReplayResult> = origins
                .par_iter()
                .map(|&idx| {
                    let mut res = run_single_origin_replay(spec, steps, idx)?;
                    if idx != first_origin {
                        res.series = Vec::new();
                        res.final_slots = Vec::new();
                    }
                    Ok(res)
                })
                .collect::<Result<Vec<_>, AppError>>()?;

            let cohort = summarize_cohort_runs(&runs);
            let primary = runs.into_iter().next().ok_or_else(|| {
                AppError::bad("INVALID_ARGUMENT", "no replay origin results produced")
            })?;
            let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            Ok(PanelReplayExecutionOutput {
                origin_mode: ReplayOriginMode::AllOrigins,
                primary,
                cohort: Some(cohort),
                duration_ms,
            })
        }
    }
}

/// Streams panel and optional benchmark datasets from `DuckLake` under `catalog` and `policy`,
/// runs [`execute_replay_parallel`], and optionally materializes the primary trajectory into
/// `lake."tenant_<id>"."<output_series_lake_table>"` (`01-STEP36` §36.0).
///
/// # Errors
/// Returns `INVALID_ARGUMENT`, `SQL_REJECTED`, `POLICY_DENIED`, `PAYLOAD_TOO_LARGE`,
/// `QUERY_TIMEOUT`, or `Database`.
pub async fn execute_panel_replay_with_pool(
    pool: &SessionPool,
    tenant_id: &str,
    catalog: TenantCatalog,
    live_sources: &[LiveConnectionSpec],
    policy: Option<&PolicyContext>,
    spec: &PanelReplaySpec,
    output_series_lake_table: Option<&str>,
) -> Result<PanelReplayExecutionOutput, AppError> {
    let started = Instant::now();
    spec.validate()?;

    let clean_out_table = match output_series_lake_table
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(tbl) => {
            validate_lake_table_ident(tbl)?;
            Some(String::from(tbl))
        }
        None => None,
    };

    let session = pool
        .get_or_try_init(tenant_id, catalog.clone(), live_sources)
        .await?;
    let steps = extract_panel_and_benchmarks(&session, &catalog, policy, spec).await?;

    let spec_owned = spec.clone();
    let mut output =
        tokio::task::spawn_blocking(move || execute_replay_parallel(&spec_owned, &steps))
            .await
            .map_err(|err| {
                AppError::Database(format!("panel replay worker join failed: {err}"))
            })??;

    if let Some(ref tbl) = clean_out_table {
        let write_sql = build_series_materialize_sql(
            tenant_id,
            tbl,
            &output.primary.series,
            &output.primary.final_slots,
        )?;
        pool.write_ducklake_batch(tenant_id, write_sql).await?;
    }

    output.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(output)
}

/// Loads persisted trajectory points and final slot holdings from `series_lake_table` (`03-STEP38` §38.0).
///
/// # Errors
/// Returns `INVALID_ARGUMENT` if `series_lake_table` is malformed, `NotFound` (`REPLAY_SERIES_NOT_FOUND`)
/// if the table does not exist, or `Database` if reading fails.
pub async fn load_replay_series_with_pool(
    pool: &SessionPool,
    tenant_id: &str,
    replay_id: Uuid,
    series_lake_table: &str,
) -> Result<SimReplaySeriesResponse, AppError> {
    let tbl = series_lake_table.trim();
    validate_lake_table_ident(tbl)?;
    let lake_ref = format_tenant_lake_table(tenant_id, tbl)?;
    let sql = format!(
        "SELECT step_index, step_key, regime_code, is_halted, active_slots, \
                cash, equity, nav_multiple, drawdown, benchmarks_json, excess_json, final_slots_json \
           FROM {lake_ref} \
          ORDER BY step_index ASC"
    );

    let max_rows = usize::try_from(REPLAY_MAX_ROWS).unwrap_or(2_000_000);
    let qr = pool
        .run_internal(tenant_id, &sql, max_rows)
        .await
        .map_err(|err| map_series_load_error(err, tbl))?;

    decode_replay_series_rows(replay_id, &qr.rows)
}

fn map_series_load_error(err: AppError, tbl: &str) -> AppError {
    let msg = err.to_string().to_ascii_lowercase();
    if msg.contains("does not exist")
        || msg.contains("catalog error")
        || msg.contains(&format!("table with name {tbl}"))
    {
        AppError::NotFound("REPLAY_SERIES_NOT_FOUND")
    } else {
        err
    }
}

async fn extract_panel_and_benchmarks(
    session: &TenantDb,
    catalog: &TenantCatalog,
    policy: Option<&PolicyContext>,
    spec: &PanelReplaySpec,
) -> Result<Vec<PanelStepSlice>, AppError> {
    let guard_opts = GuardOptions {
        max_rows: REPLAY_MAX_ROWS,
        allow_live: false,
        params: BTreeMap::new(),
        policy: policy.cloned(),
        strict_ontology_join: false,
        allowed_joins: catalog.allowed_joins.clone(),
    };

    let panel_sql = build_source_select_sql(&spec.panel_dataset, "panel_dataset")?;
    let guarded_panel = guard_for_replay(&panel_sql, catalog, &guard_opts)?;
    let (panel_schema, panel_batches) = session
        .query_arrow_guarded(&guarded_panel, Some(MAX_QUERY_TIMEOUT_MS))
        .await?;

    let mut step_map = assemble_panel_step_map(&panel_schema, &panel_batches, spec)?;

    if let Some(bench_src) = spec
        .benchmark_dataset
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let bench_sql = build_source_select_sql(bench_src, "benchmark_dataset")?;
        let guarded_bench = guard_for_replay(&bench_sql, catalog, &guard_opts)?;
        let (bench_schema, bench_batches) = session
            .query_arrow_guarded(&guarded_bench, Some(MAX_QUERY_TIMEOUT_MS))
            .await?;
        merge_benchmark_batches(&bench_schema, &bench_batches, spec, &mut step_map)?;
    }

    Ok(step_map.into_values().collect())
}

fn build_source_select_sql(source: &str, field_label: &str) -> Result<String, AppError> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("{field_label} cannot be empty"),
        ));
    }
    if starts_with_query_keyword(trimmed, "SELECT") || starts_with_query_keyword(trimmed, "WITH") {
        return Ok(String::from(trimmed));
    }
    validate_dataset_ident(trimmed, field_label)?;
    let escaped = trimmed.replace('"', "\"\"");
    Ok(format!("SELECT * FROM \"{escaped}\""))
}

fn starts_with_query_keyword(sql: &str, kw: &str) -> bool {
    let bytes = sql.as_bytes();
    let kw_bytes = kw.as_bytes();
    let Some(prefix) = bytes.get(..kw_bytes.len()) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case(kw_bytes) {
        return false;
    }
    bytes
        .get(kw_bytes.len())
        .is_some_and(|b| b.is_ascii_whitespace() || *b == b'(')
}

fn validate_dataset_ident(raw: &str, label: &str) -> Result<(), AppError> {
    let bytes = raw.as_bytes();
    let ok = !bytes.is_empty()
        && bytes.len() <= 63
        && bytes
            .first()
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_');
    if !ok {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("invalid {label} identifier '{raw}'"),
        ));
    }
    Ok(())
}

fn validate_lake_table_ident(raw: &str) -> Result<(), AppError> {
    let bytes = raw.as_bytes();
    let ok = !bytes.is_empty()
        && bytes.len() <= 63
        && bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_');
    if !ok {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("series lake table '{raw}' must match ^[a-z][a-z0-9_]{{0,62}}$"),
        ));
    }
    Ok(())
}

fn resolve_panel_col_indices(
    schema: &SchemaRef,
    spec: &PanelReplaySpec,
) -> Result<PanelColIndices, AppError> {
    let find_opt = |name: &str| -> Option<usize> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return None;
        }
        schema
            .fields()
            .iter()
            .position(|f| f.name().eq_ignore_ascii_case(trimmed))
    };
    let find_req = |name: &str, role: &str| -> Result<usize, AppError> {
        find_opt(name).ok_or_else(|| {
            AppError::bad(
                "INVALID_ARGUMENT",
                format!("missing required {role} column '{name}' in panel result"),
            )
        })
    };

    let mut wide_benchmarks = Vec::new();
    if spec.benchmark_dataset.is_none() {
        for bk in &spec.benchmark_keys {
            if let Some(idx) = find_opt(bk) {
                wide_benchmarks.push((bk.clone(), idx));
            }
        }
    }

    Ok(PanelColIndices {
        time_idx: find_req(&spec.columns.time_col, "time_col")?,
        entity_idx: find_req(&spec.columns.entity_col, "entity_col")?,
        rank_score_idx: find_req(&spec.columns.rank_score_col, "rank_score_col")?,
        entry_price_idx: find_req(&spec.columns.entry_price_col, "entry_price_col")?,
        mark_price_idx: find_req(&spec.columns.mark_price_col, "mark_price_col")?,
        group_idx: spec.columns.group_col.as_deref().and_then(find_opt),
        regime_idx: spec.columns.regime_col.as_deref().and_then(find_opt),
        entry_blocked_idx: spec.columns.entry_blocked_col.as_deref().and_then(find_opt),
        exit_blocked_idx: spec.columns.exit_blocked_col.as_deref().and_then(find_opt),
        wide_benchmarks,
    })
}

fn assemble_panel_step_map(
    schema: &SchemaRef,
    batches: &[RecordBatch],
    spec: &PanelReplaySpec,
) -> Result<BTreeMap<(StepSortKey, String), PanelStepSlice>, AppError> {
    let cols = resolve_panel_col_indices(schema, spec)?;
    let fmt_opts = FormatOptions::default();
    let mut step_map: BTreeMap<(StepSortKey, String), PanelStepSlice> = BTreeMap::new();

    for batch in batches {
        if batch.num_rows() == 0 {
            continue;
        }
        let time_col = batch_col(batch, cols.time_idx)?;
        let entity_col = batch_col(batch, cols.entity_idx)?;
        let score_col = batch_col(batch, cols.rank_score_idx)?;
        let entry_col = batch_col(batch, cols.entry_price_idx)?;
        let mark_col = batch_col(batch, cols.mark_price_idx)?;
        let time_fmt = ArrayFormatter::try_new(time_col.as_ref(), &fmt_opts).ok();
        let entity_fmt = ArrayFormatter::try_new(entity_col.as_ref(), &fmt_opts).ok();
        let group_col = cols.group_idx.and_then(|i| batch.columns().get(i));
        let group_fmt = group_col.and_then(|c| ArrayFormatter::try_new(c.as_ref(), &fmt_opts).ok());
        let regime_col = cols.regime_idx.and_then(|i| batch.columns().get(i));
        let regime_fmt =
            regime_col.and_then(|c| ArrayFormatter::try_new(c.as_ref(), &fmt_opts).ok());

        for row in 0..batch.num_rows() {
            let (sort_key, step_key) =
                read_required_key_cell(time_col, time_fmt.as_ref(), row, "time_col")?;
            let (_, entity_key) =
                read_required_key_cell(entity_col, entity_fmt.as_ref(), row, "entity_col")?;
            let entry_price = read_opt_f64_cell(entry_col, row)?.unwrap_or(0.0);
            let mark_price = read_opt_f64_cell(mark_col, row)?.unwrap_or(entry_price);
            let rank_score = read_opt_f64_cell(score_col, row)?;
            let group_key =
                group_col.map_or_default(|c| read_opt_string_cell(c, group_fmt.as_ref(), row));
            let regime_val =
                regime_col.map_or_default(|c| read_opt_string_cell(c, regime_fmt.as_ref(), row));
            let entry_blocked = cols
                .entry_blocked_idx
                .and_then(|i| batch.columns().get(i))
                .is_some_and(|c| read_bool_cell(c, row));
            let exit_blocked = cols
                .exit_blocked_idx
                .and_then(|i| batch.columns().get(i))
                .is_some_and(|c| read_bool_cell(c, row));

            let slice = step_map
                .entry((sort_key, step_key.clone()))
                .or_insert_with(|| PanelStepSlice {
                    step_key,
                    regime_code: String::new(),
                    entities: Vec::new(),
                    benchmarks: BTreeMap::new(),
                });
            if slice.regime_code.is_empty() && !regime_val.is_empty() {
                slice.regime_code = regime_val;
            }
            for (bk, b_idx) in &cols.wide_benchmarks {
                if !slice.benchmarks.contains_key(bk)
                    && let Some(b_col) = batch.columns().get(*b_idx)
                    && let Some(val) = read_opt_f64_cell(b_col, row)?
                    && val.is_finite()
                {
                    slice.benchmarks.insert(bk.clone(), val);
                }
            }
            slice.entities.push(PanelEntityBar {
                entity_key,
                group_key,
                rank_score,
                entry_price,
                mark_price,
                entry_blocked,
                exit_blocked,
            });
        }
    }

    Ok(step_map)
}

fn merge_benchmark_batches(
    schema: &SchemaRef,
    batches: &[RecordBatch],
    spec: &PanelReplaySpec,
    step_map: &mut BTreeMap<(StepSortKey, String), PanelStepSlice>,
) -> Result<(), AppError> {
    if batches.iter().all(|b| b.num_rows() == 0) {
        return Ok(());
    }
    let find_any = |candidates: &[&str]| -> Option<usize> {
        for cand in candidates {
            if let Some(pos) = schema
                .fields()
                .iter()
                .position(|f| f.name().eq_ignore_ascii_case(cand))
            {
                return Some(pos);
            }
        }
        None
    };

    let time_idx = find_any(&[
        spec.columns.time_col.as_str(),
        "step_key",
        "step_label",
        "obs_ts",
        "ts",
        "date",
    ])
    .ok_or_else(|| {
        AppError::bad(
            "INVALID_ARGUMENT",
            "benchmark_dataset missing step/time column",
        )
    })?;

    let key_col_idx = find_any(&["benchmark_key", "bench_key", "series_key", "index_key"]);
    let level_col_idx = find_any(&["level", "index_level", "value", "close", "close_val", "nav"]);
    let ret_col_idx = find_any(&["step_return", "return", "ret"]);

    let mut by_step_levels: HashMap<String, BTreeMap<String, f64>> = HashMap::new();
    if let Some(k_idx) = key_col_idx {
        extract_tall_benchmarks(
            batches,
            time_idx,
            k_idx,
            level_col_idx,
            ret_col_idx,
            &mut by_step_levels,
        )?;
    } else {
        extract_wide_benchmarks(
            schema,
            batches,
            time_idx,
            &spec.benchmark_keys,
            &mut by_step_levels,
        )?;
    }

    for slice in step_map.values_mut() {
        if let Some(bm_map) = by_step_levels.get(&slice.step_key) {
            for (bk, &lvl) in bm_map {
                if spec.benchmark_keys.is_empty() || spec.benchmark_keys.contains(bk) {
                    slice.benchmarks.insert(bk.clone(), lvl);
                }
            }
        }
    }
    Ok(())
}

fn extract_tall_benchmarks(
    batches: &[RecordBatch],
    time_idx: usize,
    key_idx: usize,
    level_idx: Option<usize>,
    ret_idx: Option<usize>,
    out_levels: &mut HashMap<String, BTreeMap<String, f64>>,
) -> Result<(), AppError> {
    if level_idx.is_none() && ret_idx.is_none() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "tall benchmark_dataset requires a level/value or step_return column",
        ));
    }
    let fmt_opts = FormatOptions::default();
    let mut raw_returns: BTreeMap<(StepSortKey, String), Vec<(String, f64)>> = BTreeMap::new();

    for batch in batches {
        let t_col = batch_col(batch, time_idx)?;
        let k_col = batch_col(batch, key_idx)?;
        let t_fmt = ArrayFormatter::try_new(t_col.as_ref(), &fmt_opts).ok();
        let k_fmt = ArrayFormatter::try_new(k_col.as_ref(), &fmt_opts).ok();

        for row in 0..batch.num_rows() {
            let (sk, step_str) = read_required_key_cell(t_col, t_fmt.as_ref(), row, "bench_time")?;
            let (_, bench_key) = read_required_key_cell(k_col, k_fmt.as_ref(), row, "bench_key")?;
            if let Some(l_i) = level_idx
                && let Some(l_col) = batch.columns().get(l_i)
                && let Some(lvl) = read_opt_f64_cell(l_col, row)?
                && lvl.is_finite()
                && lvl > 0.0
            {
                out_levels
                    .entry(step_str)
                    .or_default()
                    .insert(bench_key, lvl);
            } else if let Some(r_i) = ret_idx
                && let Some(r_col) = batch.columns().get(r_i)
                && let Some(ret) = read_opt_f64_cell(r_col, row)?
                && ret.is_finite()
            {
                raw_returns
                    .entry((sk, step_str))
                    .or_default()
                    .push((bench_key, ret));
            }
        }
    }

    let mut running_level: HashMap<String, f64> = HashMap::new();
    for ((_, step_str), pairs) in raw_returns {
        let step_entry = out_levels.entry(step_str).or_default();
        for (bk, ret) in pairs {
            let cur = running_level.entry(bk.clone()).or_insert(100.0);
            *cur *= (1.0 + ret).max(1e-6);
            step_entry.insert(bk, *cur);
        }
    }
    Ok(())
}

fn extract_wide_benchmarks(
    schema: &SchemaRef,
    batches: &[RecordBatch],
    time_idx: usize,
    requested_keys: &[String],
    out_levels: &mut HashMap<String, BTreeMap<String, f64>>,
) -> Result<(), AppError> {
    let mut val_cols = Vec::new();
    for (idx, field) in schema.fields().iter().enumerate() {
        if idx == time_idx {
            continue;
        }
        let name = field.name();
        if requested_keys.is_empty() || requested_keys.iter().any(|k| k.eq_ignore_ascii_case(name))
        {
            let canonical = requested_keys
                .iter()
                .find(|k| k.eq_ignore_ascii_case(name))
                .cloned()
                .unwrap_or_else(|| name.clone());
            val_cols.push((canonical, idx));
        }
    }

    let fmt_opts = FormatOptions::default();
    for batch in batches {
        let t_col = batch_col(batch, time_idx)?;
        let t_fmt = ArrayFormatter::try_new(t_col.as_ref(), &fmt_opts).ok();
        for row in 0..batch.num_rows() {
            let (_, step_str) = read_required_key_cell(t_col, t_fmt.as_ref(), row, "bench_time")?;
            let step_entry = out_levels.entry(step_str).or_default();
            for (bk, c_idx) in &val_cols {
                if let Some(c_arr) = batch.columns().get(*c_idx)
                    && let Some(v) = read_opt_f64_cell(c_arr, row)?
                    && v.is_finite()
                    && v > 0.0
                {
                    step_entry.insert(bk.clone(), v);
                }
            }
        }
    }
    Ok(())
}

fn batch_col(batch: &RecordBatch, idx: usize) -> Result<&ArrayRef, AppError> {
    batch
        .columns()
        .get(idx)
        .ok_or_else(|| AppError::Database(format!("Arrow batch missing column at index {idx}")))
}

fn read_required_key_cell(
    col: &ArrayRef,
    fmt: Option<&ArrayFormatter<'_>>,
    row: usize,
    role: &str,
) -> Result<(StepSortKey, String), AppError> {
    if col.is_null(row) {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("NULL value in required {role} column at row {row}"),
        ));
    }
    if let Some(arr) = col.as_any().downcast_ref::<Int64Array>() {
        let v = arr.value(row);
        return Ok((StepSortKey::Int(v), v.to_string()));
    }
    if let Some(arr) = col.as_any().downcast_ref::<Int32Array>() {
        let v = i64::from(arr.value(row));
        return Ok((StepSortKey::Int(v), v.to_string()));
    }
    if let Some(arr) = col.as_any().downcast_ref::<Int16Array>() {
        let v = i64::from(arr.value(row));
        return Ok((StepSortKey::Int(v), v.to_string()));
    }
    let text = read_opt_string_cell(col, fmt, row);
    if text.is_empty() {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("empty value in required {role} column at row {row}"),
        ));
    }
    Ok((StepSortKey::Text(text.clone()), text))
}

fn read_opt_string_cell(col: &ArrayRef, fmt: Option<&ArrayFormatter<'_>>, row: usize) -> String {
    if col.is_null(row) {
        return String::new();
    }
    if let Some(arr) = col.as_any().downcast_ref::<StringArray>() {
        return String::from(arr.value(row).trim());
    }
    if let Some(arr) = col.as_any().downcast_ref::<LargeStringArray>() {
        return String::from(arr.value(row).trim());
    }
    if let Some(arr) = col.as_any().downcast_ref::<StringViewArray>() {
        return String::from(arr.value(row).trim());
    }
    fmt.map_or_else(String::new, |f| f.value(row).to_string().trim().to_owned())
}

fn read_opt_f64_cell(col: &ArrayRef, row: usize) -> Result<Option<f64>, AppError> {
    if col.is_null(row) {
        return Ok(None);
    }
    if let Some(arr) = col.as_any().downcast_ref::<Float64Array>() {
        return Ok(Some(arr.value(row)));
    }
    if let Some(arr) = col.as_any().downcast_ref::<Float32Array>() {
        return Ok(Some(f64::from(arr.value(row))));
    }
    if let Some(arr) = col.as_any().downcast_ref::<Int32Array>() {
        return Ok(Some(f64::from(arr.value(row))));
    }
    if let Some(arr) = col.as_any().downcast_ref::<Int16Array>() {
        return Ok(Some(f64::from(arr.value(row))));
    }
    if let Some(arr) = col.as_any().downcast_ref::<Int8Array>() {
        return Ok(Some(f64::from(arr.value(row))));
    }
    if let Some(arr) = col.as_any().downcast_ref::<UInt32Array>() {
        return Ok(Some(f64::from(arr.value(row))));
    }
    if let Some(arr) = col.as_any().downcast_ref::<UInt16Array>() {
        return Ok(Some(f64::from(arr.value(row))));
    }
    if let Some(arr) = col.as_any().downcast_ref::<UInt8Array>() {
        return Ok(Some(f64::from(arr.value(row))));
    }
    if let Some(arr) = col.as_any().downcast_ref::<Int64Array>() {
        let v = arr.value(row);
        return v
            .to_string()
            .parse::<f64>()
            .map(Some)
            .map_err(|err| AppError::Database(format!("Int64 to f64 parse failed: {err}")));
    }
    if let Some(arr) = col.as_any().downcast_ref::<UInt64Array>() {
        let v = arr.value(row);
        return v
            .to_string()
            .parse::<f64>()
            .map(Some)
            .map_err(|err| AppError::Database(format!("UInt64 to f64 parse failed: {err}")));
    }
    let fmt = ArrayFormatter::try_new(col.as_ref(), &FormatOptions::default())
        .map_err(|err| AppError::Database(format!("numeric Arrow formatter failed: {err}")))?;
    let raw = fmt.value(row).to_string();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed.parse::<f64>().map(Some).map_err(|err| {
        AppError::bad(
            "INVALID_ARGUMENT",
            format!("non-numeric panel value '{trimmed}': {err}"),
        )
    })
}

fn read_bool_cell(col: &ArrayRef, row: usize) -> bool {
    if col.is_null(row) {
        return false;
    }
    if let Some(arr) = col.as_any().downcast_ref::<BooleanArray>() {
        return arr.value(row);
    }
    if let Some(arr) = col.as_any().downcast_ref::<Int64Array>() {
        return arr.value(row) != 0;
    }
    if let Some(arr) = col.as_any().downcast_ref::<Int32Array>() {
        return arr.value(row) != 0;
    }
    if let Some(arr) = col.as_any().downcast_ref::<Float64Array>() {
        return arr.value(row).abs() > 0.0;
    }
    if let Some(arr) = col.as_any().downcast_ref::<StringArray>() {
        let s = arr.value(row).trim();
        return s.eq_ignore_ascii_case("true") || s == "1" || s.eq_ignore_ascii_case("t");
    }
    false
}

fn build_series_materialize_sql(
    tenant_id: &str,
    lake_table: &str,
    series: &[ReplayStepPoint],
    final_slots: &[ReplaySlotSnapshot],
) -> Result<String, AppError> {
    let read_lake_ref = format_tenant_lake_table(tenant_id, lake_table)?;
    let writable_lake_ref = read_lake_ref
        .strip_prefix("lake.")
        .map(|rest| format!("lake_rw.{rest}"))
        .ok_or_else(|| AppError::Database(String::from("unexpected tenant lake table prefix")))?;
    let schema_ident = writable_lake_ref
        .strip_prefix("lake_rw.")
        .and_then(|s| s.split('.').next())
        .ok_or_else(|| AppError::Database(String::from("missing tenant schema segment")))?;

    let slots_json = serde_json::to_string(final_slots)
        .map_err(|err| AppError::Database(format!("serialize final_slots failed: {err}")))?;

    let mut sql = format!(
        "CREATE SCHEMA IF NOT EXISTS lake_rw.{schema_ident};\n\
         CREATE OR REPLACE TABLE {writable_lake_ref} (\n\
             step_index INTEGER NOT NULL,\n\
             step_key VARCHAR NOT NULL,\n\
             regime_code VARCHAR NOT NULL,\n\
             is_halted BOOLEAN NOT NULL,\n\
             active_slots INTEGER NOT NULL,\n\
             cash DOUBLE NOT NULL,\n\
             equity DOUBLE NOT NULL,\n\
             nav_multiple DOUBLE NOT NULL,\n\
             drawdown DOUBLE NOT NULL,\n\
             benchmarks_json VARCHAR NOT NULL,\n\
             excess_json VARCHAR NOT NULL,\n\
             final_slots_json VARCHAR NOT NULL\n\
         );\n"
    );

    for (chunk_idx, chunk) in series.chunks(INSERT_CHUNK_SIZE).enumerate() {
        let _hdr = writeln!(sql, "INSERT INTO {writable_lake_ref} VALUES");
        for (i, pt) in chunk.iter().enumerate() {
            let bm_json = serde_json::to_string(&pt.benchmark_multiples)
                .map_err(|err| AppError::Database(format!("serialize benchmarks failed: {err}")))?;
            let ex_json = serde_json::to_string(&pt.excess_multiples)
                .map_err(|err| AppError::Database(format!("serialize excess failed: {err}")))?;
            let row_slots = if chunk_idx == 0 && i == 0 {
                slots_json.as_str()
            } else {
                "[]"
            };
            let sep = if i.saturating_add(1) == chunk.len() {
                ";"
            } else {
                ","
            };
            let _row_ok = writeln!(
                sql,
                "({}, '{}', '{}', {}, {}, {}, {}, {}, {}, '{}', '{}', '{}'){sep}",
                pt.step_index,
                escape_sql_literal(&pt.step_key),
                escape_sql_literal(&pt.regime_code),
                if pt.is_halted { "TRUE" } else { "FALSE" },
                pt.active_slots,
                finite_or_zero(pt.cash),
                finite_or_zero(pt.equity),
                finite_or_zero(pt.nav_multiple),
                finite_or_zero(pt.drawdown),
                escape_sql_literal(&bm_json),
                escape_sql_literal(&ex_json),
                escape_sql_literal(row_slots),
            );
        }
    }

    Ok(sql)
}

fn escape_sql_literal(raw: &str) -> String {
    raw.replace('\'', "''")
}

fn finite_or_zero(val: f64) -> f64 {
    if val.is_finite() { val } else { 0.0 }
}

fn decode_replay_series_rows(
    replay_id: Uuid,
    rows: &[serde_json::Map<String, serde_json::Value>],
) -> Result<SimReplaySeriesResponse, AppError> {
    let mut series = Vec::with_capacity(rows.len());
    let mut final_slots = Vec::new();

    for (idx, row) in rows.iter().enumerate() {
        if idx == 0
            && let Some(slots_str) = row.get("final_slots_json").and_then(|v| v.as_str())
            && !slots_str.trim().is_empty()
        {
            final_slots = serde_json::from_str(slots_str).map_err(|err| {
                AppError::Database(format!("decode final_slots_json failed: {err}"))
            })?;
        }
        let bm_map: BTreeMap<String, f64> = row
            .get("benchmarks_json")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map_or_else(
                || Ok(BTreeMap::new()),
                |s| {
                    serde_json::from_str(s).map_err(|err| {
                        AppError::Database(format!("decode benchmarks_json failed: {err}"))
                    })
                },
            )?;
        let ex_map: BTreeMap<String, f64> = row
            .get("excess_json")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map_or_else(
                || Ok(BTreeMap::new()),
                |s| {
                    serde_json::from_str(s).map_err(|err| {
                        AppError::Database(format!("decode excess_json failed: {err}"))
                    })
                },
            )?;

        series.push(ReplayStepPoint {
            step_index: json_u32(row.get("step_index")),
            step_key: json_str(row.get("step_key")),
            regime_code: json_str(row.get("regime_code")),
            is_halted: row
                .get("is_halted")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            active_slots: json_u32(row.get("active_slots")),
            cash: json_f64(row.get("cash")),
            equity: json_f64(row.get("equity")),
            nav_multiple: json_f64(row.get("nav_multiple")),
            drawdown: json_f64(row.get("drawdown")),
            benchmark_multiples: bm_map,
            excess_multiples: ex_map,
        });
    }

    Ok(SimReplaySeriesResponse {
        replay_id,
        series,
        final_slots,
    })
}

fn json_u32(val: Option<&serde_json::Value>) -> u32 {
    val.and_then(serde_json::Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0)
}

fn json_f64(val: Option<&serde_json::Value>) -> f64 {
    val.and_then(serde_json::Value::as_f64).unwrap_or(0.0)
}

fn json_str(val: Option<&serde_json::Value>) -> String {
    val.and_then(serde_json::Value::as_str)
        .map_or_else(String::new, String::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axpoint_domain::sim::execute_replay_sequential;

    fn build_synthetic_panel(step_count: u32, entities_per_step: u32) -> Vec<PanelStepSlice> {
        let mut steps = Vec::with_capacity(usize::try_from(step_count).unwrap_or(0));
        for t in 0..step_count {
            let mut entities = Vec::with_capacity(usize::try_from(entities_per_step).unwrap_or(0));
            let t_f64 = f64::from(t);
            for e in 0..entities_per_step {
                let e_f64 = f64::from(e);
                let drift = 1.0 + 0.0005 * t_f64 + 0.0001 * e_f64;
                let wave = ((t_f64 * 0.07 + e_f64 * 0.5).sin()) * 0.5;
                let price = (20.0 * drift + wave).max(1.0);
                let score = 100.0 + ((t + e * 3) % 17).into_f64_helper() - e_f64 * 0.25;
                entities.push(PanelEntityBar {
                    entity_key: format!("ENT_{e:02}"),
                    group_key: format!("GRP_{}", e % 4),
                    rank_score: Some(score),
                    entry_price: price,
                    mark_price: price * 1.001,
                    entry_blocked: (t + e).is_multiple_of(53),
                    exit_blocked: (t + e).is_multiple_of(97),
                });
            }
            let regime = if t.is_multiple_of(120) && t > 0 {
                "STANDBY"
            } else {
                "NORMAL"
            };
            steps.push(PanelStepSlice {
                step_key: format!("step_{t:04}"),
                regime_code: String::from(regime),
                entities,
                benchmarks: BTreeMap::from([(String::from("BM_MAIN"), 100.0 + t_f64 * 0.04)]),
            });
        }
        steps
    }

    trait IntoF64Helper {
        fn into_f64_helper(self) -> f64;
    }

    impl IntoF64Helper for u32 {
        fn into_f64_helper(self) -> f64 {
            f64::from(self)
        }
    }

    #[test]
    fn rayon_all_origins_1500_over_1600_steps_is_deterministic() -> Result<(), AppError> {
        let steps = build_synthetic_panel(1_600, 8);
        let spec = PanelReplaySpec {
            origin_mode: ReplayOriginMode::AllOrigins,
            eval_window_steps: Some(101),
            slot_count: 6,
            rebalance_interval_steps: 5,
            tenure_steps: 101,
            initial_budget: 120_000.0,
            unit_quantum: 10.0,
            group_capacity_limit: 2,
            retain_top_k: 4,
            halt_regimes: vec![String::from("STANDBY")],
            min_backfill_remaining_steps: 5,
            entry_fee_bps: 10.0,
            exit_fee_bps: 15.0,
            slippage_bps: 5.0,
            benchmark_keys: vec![String::from("BM_MAIN")],
            ..PanelReplaySpec::default()
        };

        // 1600 - 101 + 1 = 1500 eligible origins!
        let run_a = execute_replay_parallel(&spec, &steps)?;
        let run_b = execute_replay_parallel(&spec, &steps)?;
        let seq = execute_replay_sequential(&spec, &steps)?;

        let cohort_a = run_a
            .cohort
            .as_ref()
            .ok_or_else(|| AppError::bad("TEST_FAIL", "missing cohort stats"))?;
        assert_eq!(cohort_a.origin_count, 1_500);
        assert_eq!(run_a.cohort, run_b.cohort);
        assert_eq!(run_a.primary, run_b.primary);
        assert_eq!(run_a.cohort, seq.cohort);
        assert_eq!(run_a.primary, seq.primary);
        Ok(())
    }
}

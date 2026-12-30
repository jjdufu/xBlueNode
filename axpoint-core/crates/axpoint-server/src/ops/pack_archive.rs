//! Subgraph full-asset `.axpack.zip` secret-stripped archive exporter, pure-Rust Stored `PKZIP`
//! codec, `SHA-256` manifest verifier, and idempotent offline/sandbox importer (`04-STEP44` §44.0, §44.2).

use std::collections::{BTreeMap, BTreeSet};

use axpoint_domain::AppError;
use axpoint_domain::agent::{AgentRecord, AgentSpec, CreateAgentRequest};
use axpoint_domain::analytics::{
    CreateDataApiRequest, CreateSavedQueryRequest, DataApiEndpoint, MetricDef, SavedQuery,
};
use axpoint_domain::axhub::DatasetListQuery;
use axpoint_domain::builder::{CompetencyQuestionSpec, UpsertCompetencySuiteRequest};
use axpoint_domain::enums::{MaskRule, PiiCategory};
use axpoint_domain::graph::NodeListQuery;
use axpoint_domain::ops::{
    PackArchiveFileEntry, PackArchiveManifest, PackConnectionSlotSpec, PackExportRequest,
    PackImportResponse,
};
use axpoint_domain::ports::{
    AgentRepository, AnalyticsRepository, ConnectionRepository, DatasetRepository, FlowRepository,
    GraphStorePort, StudioRepository, ViewRepository,
};
use axpoint_domain::rules::SimplePageQuery;
use axpoint_domain::studio::{
    CreateDraftRequest, CreateSubgraphRequest, DraftSource, MappingSpec, PropertyKind,
    PublishDraftRequest, SchemaDoc,
};
use axpoint_domain::topology::{AxFlowDef, CreateAxFlowRequest};
use axpoint_domain::view::{
    CanvasConfig, CreateDashboardRequest, CreateWidgetRecordParams, DashboardTheme, FilterDef,
    SaveChartRequest, SavedChartRecord, WidgetDeps, WidgetRecord,
};
use axpoint_security::masking::{MaskKeyRing, apply_mask_rule, mask_text_spans};
use axpoint_security::pii_local::analyze_pii_local;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

/// Hard upper bound (`50 MiB`) enforced on compressed and uncompressed `.axpack.zip` payloads (`HTTP 413 ARCHIVE_BOMB`).
pub const MAX_PACK_ARCHIVE_BYTES: usize = 50 * 1024 * 1024;

/// Maximum number of file entries permitted inside a single `.axpack.zip` archive.
const MAX_PACK_ARCHIVE_FILES: usize = 512;

const ZIP_LOCAL_HEADER_SIG: u32 = 0x0403_4b50;
const ZIP_CENTRAL_HEADER_SIG: u32 = 0x0201_4b50;
const ZIP_EOCD_SIG: u32 = 0x0605_4b50;
const ZIP_UTF8_FLAG: u16 = 0x0800;
const ZIP_DOS_DATE_1980_01_01: u16 = 0x0021;

/// Dedicated error returned when [`export_subgraph_pack`] trips the zero-secret byte/JSON scanner.
#[derive(Debug)]
pub enum PackExportError {
    /// Physical secret-leak scanner matched a forbidden credential key or token literal (`HTTP 500 SECRET_LEAK_GUARD_TRIPPED`).
    SecretLeakGuardTripped(String),
    /// Standard domain or repository error.
    Domain(AppError),
}

impl From<AppError> for PackExportError {
    fn from(value: AppError) -> Self {
        Self::Domain(value)
    }
}

/// Completed `.axpack.zip` export artifact ready for HTTP download or Capability Registry storage.
#[derive(Debug, Clone)]
pub struct ExportedPackArchive {
    /// Suggested download filename (`<slug>-v<ver>.axpack.zip`).
    pub filename: String,
    /// Parsed `manifest.json` embedded inside the archive.
    pub manifest: PackArchiveManifest,
    /// Raw `PKZIP` bytes.
    pub zip_bytes: Vec<u8>,
    /// Lowercase hex `SHA-256` digest of `zip_bytes`.
    pub archive_sha256: String,
}

/// Request payload for `POST /api/axops/templates/import` (`04-STEP44` §44.0).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackImportRequest {
    /// Standard Base64-encoded `.axpack.zip` bytes.
    pub archive_base64: String,
    /// Target subgraph slug where assets will be planned or imported.
    pub target_subgraph_slug: String,
    /// When `true`, verifies checksums and computes asset counts without mutating storage.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SlotAnnotatedMapping {
    slot_name: Option<String>,
    mapping: MappingSpec,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BundledDashboard {
    name: String,
    slug: String,
    description: String,
    filters: Vec<FilterDef>,
    theme: DashboardTheme,
    canvas: CanvasConfig,
    widgets: Vec<BundledWidget>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BundledWidget {
    widget_kind: axpoint_domain::enums::WidgetKind,
    title: String,
    position: axpoint_domain::view::WidgetPosition,
    data_source: axpoint_domain::view::WidgetDataSource,
    encoding: serde_json::Value,
    options: serde_json::Value,
    drill: Vec<axpoint_domain::view::DrillLevel>,
    refresh_mode: axpoint_domain::view::RefreshMode,
    refresh_seconds: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BundledAgent {
    name: String,
    description: String,
    spec: AgentSpec,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MaskedSampleNode {
    type_name: String,
    node_key: String,
    title: String,
    properties: BTreeMap<String, serde_json::Value>,
    metrics: BTreeMap<String, f64>,
}

/// Computes lowercase hex `SHA-256` digest of `bytes`.
#[must_use]
pub fn sha256_hex_bytes(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Computes standard IEEE 802.3 `CRC-32` (`0xEDB8_8320`) without lookup tables or `unsafe`.
#[must_use]
pub fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = if (crc & 1) != 0 { 0xEDB8_8320 } else { 0 };
            crc = (crc >> 1) ^ mask;
        }
    }
    !crc
}

/// Encodes `(relative_path, raw_bytes)` entries into a standard Stored (`method = 0`) `PKZIP` archive.
///
/// # Errors
/// Returns [`AppError::PayloadTooLarge`] (`"ARCHIVE_BOMB"`) if total bytes exceed [`MAX_PACK_ARCHIVE_BYTES`]
/// or [`AppError::BadRequest`] on invalid entry paths.
pub fn write_stored_zip(entries: &[(String, Vec<u8>)]) -> Result<Vec<u8>, AppError> {
    if entries.len() > MAX_PACK_ARCHIVE_FILES {
        return Err(AppError::PayloadTooLarge("ARCHIVE_BOMB"));
    }
    let entry_count =
        u16::try_from(entries.len()).map_err(|_| AppError::PayloadTooLarge("ARCHIVE_BOMB"))?;

    let mut local_buf: Vec<u8> = Vec::new();
    let mut central_buf: Vec<u8> = Vec::new();
    let mut cumulative_bytes: usize = 0;

    for (path, data) in entries {
        validate_archive_entry_path(path)?;
        cumulative_bytes = cumulative_bytes.saturating_add(data.len());
        if cumulative_bytes > MAX_PACK_ARCHIVE_BYTES {
            return Err(AppError::PayloadTooLarge("ARCHIVE_BOMB"));
        }
        let name_bytes = path.as_bytes();
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| AppError::bad("INVALID_ARGUMENT", "zip entry path too long"))?;
        let data_len =
            u32::try_from(data.len()).map_err(|_| AppError::PayloadTooLarge("ARCHIVE_BOMB"))?;
        let local_offset = u32::try_from(local_buf.len())
            .map_err(|_| AppError::PayloadTooLarge("ARCHIVE_BOMB"))?;
        let crc = crc32_ieee(data);

        append_local_header(&mut local_buf, name_bytes, name_len, crc, data_len);
        local_buf.extend_from_slice(data);
        append_central_header(
            &mut central_buf,
            name_bytes,
            name_len,
            crc,
            data_len,
            local_offset,
        );
    }

    let cd_offset =
        u32::try_from(local_buf.len()).map_err(|_| AppError::PayloadTooLarge("ARCHIVE_BOMB"))?;
    let cd_size =
        u32::try_from(central_buf.len()).map_err(|_| AppError::PayloadTooLarge("ARCHIVE_BOMB"))?;

    local_buf.extend_from_slice(&central_buf);
    local_buf.extend_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
    local_buf.extend_from_slice(&0_u16.to_le_bytes());
    local_buf.extend_from_slice(&0_u16.to_le_bytes());
    local_buf.extend_from_slice(&entry_count.to_le_bytes());
    local_buf.extend_from_slice(&entry_count.to_le_bytes());
    local_buf.extend_from_slice(&cd_size.to_le_bytes());
    local_buf.extend_from_slice(&cd_offset.to_le_bytes());
    local_buf.extend_from_slice(&0_u16.to_le_bytes());

    if local_buf.len() > MAX_PACK_ARCHIVE_BYTES {
        return Err(AppError::PayloadTooLarge("ARCHIVE_BOMB"));
    }
    Ok(local_buf)
}

fn append_local_header(
    buf: &mut Vec<u8>,
    name_bytes: &[u8],
    name_len: u16,
    crc: u32,
    data_len: u32,
) {
    buf.extend_from_slice(&ZIP_LOCAL_HEADER_SIG.to_le_bytes());
    buf.extend_from_slice(&20_u16.to_le_bytes());
    buf.extend_from_slice(&ZIP_UTF8_FLAG.to_le_bytes());
    buf.extend_from_slice(&0_u16.to_le_bytes());
    buf.extend_from_slice(&0_u16.to_le_bytes());
    buf.extend_from_slice(&ZIP_DOS_DATE_1980_01_01.to_le_bytes());
    buf.extend_from_slice(&crc.to_le_bytes());
    buf.extend_from_slice(&data_len.to_le_bytes());
    buf.extend_from_slice(&data_len.to_le_bytes());
    buf.extend_from_slice(&name_len.to_le_bytes());
    buf.extend_from_slice(&0_u16.to_le_bytes());
    buf.extend_from_slice(name_bytes);
}

fn append_central_header(
    buf: &mut Vec<u8>,
    name_bytes: &[u8],
    name_len: u16,
    crc: u32,
    data_len: u32,
    local_offset: u32,
) {
    buf.extend_from_slice(&ZIP_CENTRAL_HEADER_SIG.to_le_bytes());
    buf.extend_from_slice(&20_u16.to_le_bytes());
    buf.extend_from_slice(&20_u16.to_le_bytes());
    buf.extend_from_slice(&ZIP_UTF8_FLAG.to_le_bytes());
    buf.extend_from_slice(&0_u16.to_le_bytes());
    buf.extend_from_slice(&0_u16.to_le_bytes());
    buf.extend_from_slice(&ZIP_DOS_DATE_1980_01_01.to_le_bytes());
    buf.extend_from_slice(&crc.to_le_bytes());
    buf.extend_from_slice(&data_len.to_le_bytes());
    buf.extend_from_slice(&data_len.to_le_bytes());
    buf.extend_from_slice(&name_len.to_le_bytes());
    buf.extend_from_slice(&0_u16.to_le_bytes());
    buf.extend_from_slice(&0_u16.to_le_bytes());
    buf.extend_from_slice(&0_u16.to_le_bytes());
    buf.extend_from_slice(&0_u16.to_le_bytes());
    buf.extend_from_slice(&0_u32.to_le_bytes());
    buf.extend_from_slice(&local_offset.to_le_bytes());
    buf.extend_from_slice(name_bytes);
}

/// Decodes a Stored `PKZIP` archive into a `path -> bytes` map while enforcing [`MAX_PACK_ARCHIVE_BYTES`]
/// and `CRC-32` integrity.
///
/// # Errors
/// - [`AppError::PayloadTooLarge`] (`"ARCHIVE_BOMB"`) when compressed/uncompressed bytes exceed `50 MiB`;
/// - [`AppError::Unprocessable`] (`"ARCHIVE_CHECKSUM_MISMATCH"` or `"INVALID_ARCHIVE"`) on corrupt headers or `CRC-32`.
pub fn read_stored_zip(raw: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, AppError> {
    if raw.len() > MAX_PACK_ARCHIVE_BYTES {
        return Err(AppError::PayloadTooLarge("ARCHIVE_BOMB"));
    }
    let eocd_pos = locate_eocd(raw)?;
    let total_entries = usize::from(read_u16_le(raw, eocd_pos.saturating_add(10))?);
    if total_entries > MAX_PACK_ARCHIVE_FILES {
        return Err(AppError::PayloadTooLarge("ARCHIVE_BOMB"));
    }
    let cd_size = usize::try_from(read_u32_le(raw, eocd_pos.saturating_add(12))?)
        .map_err(|_| AppError::PayloadTooLarge("ARCHIVE_BOMB"))?;
    let cd_offset = usize::try_from(read_u32_le(raw, eocd_pos.saturating_add(16))?)
        .map_err(|_| AppError::PayloadTooLarge("ARCHIVE_BOMB"))?;
    if cd_offset.saturating_add(cd_size) > eocd_pos {
        return Err(AppError::unprocessable(
            "INVALID_ARCHIVE",
            "central directory bounds exceed EOCD offset",
        ));
    }

    let mut files = BTreeMap::new();
    let mut cursor = cd_offset;
    let mut cumulative_uncompressed: usize = 0;

    for _ in 0..total_entries {
        let sig = read_u32_le(raw, cursor)?;
        if sig != ZIP_CENTRAL_HEADER_SIG {
            return Err(AppError::unprocessable(
                "INVALID_ARCHIVE",
                "corrupt central directory file header signature",
            ));
        }
        let method = read_u16_le(raw, cursor.saturating_add(10))?;
        if method != 0 {
            return Err(AppError::unprocessable(
                "INVALID_ARCHIVE",
                format!("unsupported zip compression method {method}; expected Stored (0)"),
            ));
        }
        let expected_crc = read_u32_le(raw, cursor.saturating_add(16))?;
        let comp_size = usize::try_from(read_u32_le(raw, cursor.saturating_add(20))?)
            .map_err(|_| AppError::PayloadTooLarge("ARCHIVE_BOMB"))?;
        let uncomp_size = usize::try_from(read_u32_le(raw, cursor.saturating_add(24))?)
            .map_err(|_| AppError::PayloadTooLarge("ARCHIVE_BOMB"))?;
        if uncomp_size > MAX_PACK_ARCHIVE_BYTES || comp_size != uncomp_size {
            return Err(AppError::PayloadTooLarge("ARCHIVE_BOMB"));
        }
        cumulative_uncompressed = cumulative_uncompressed.saturating_add(uncomp_size);
        if cumulative_uncompressed > MAX_PACK_ARCHIVE_BYTES {
            return Err(AppError::PayloadTooLarge("ARCHIVE_BOMB"));
        }

        let name_len = usize::from(read_u16_le(raw, cursor.saturating_add(28))?);
        let extra_len = usize::from(read_u16_le(raw, cursor.saturating_add(30))?);
        let comment_len = usize::from(read_u16_le(raw, cursor.saturating_add(32))?);
        let local_offset = usize::try_from(read_u32_le(raw, cursor.saturating_add(42))?)
            .map_err(|_| AppError::PayloadTooLarge("ARCHIVE_BOMB"))?;

        let name_start = cursor.saturating_add(46);
        let name_slice = raw
            .get(name_start..name_start.saturating_add(name_len))
            .ok_or_else(|| AppError::unprocessable("INVALID_ARCHIVE", "truncated central entry"))?;
        let entry_path = std::str::from_utf8(name_slice)
            .map_err(|_| AppError::unprocessable("INVALID_ARCHIVE", "non-UTF8 zip entry path"))?;
        validate_archive_entry_path(entry_path)?;

        let data = extract_local_entry_bytes(raw, local_offset, comp_size, expected_crc)?;
        files.insert(String::from(entry_path), data);
        cursor = name_start
            .saturating_add(name_len)
            .saturating_add(extra_len)
            .saturating_add(comment_len);
    }
    Ok(files)
}

fn extract_local_entry_bytes(
    raw: &[u8],
    local_offset: usize,
    comp_size: usize,
    expected_crc: u32,
) -> Result<Vec<u8>, AppError> {
    let local_sig = read_u32_le(raw, local_offset)?;
    if local_sig != ZIP_LOCAL_HEADER_SIG {
        return Err(AppError::unprocessable(
            "INVALID_ARCHIVE",
            "missing local file header signature",
        ));
    }
    let local_name_len = usize::from(read_u16_le(raw, local_offset.saturating_add(26))?);
    let local_extra_len = usize::from(read_u16_le(raw, local_offset.saturating_add(28))?);
    let data_start = local_offset
        .saturating_add(30)
        .saturating_add(local_name_len)
        .saturating_add(local_extra_len);
    let data_end = data_start.saturating_add(comp_size);
    let slice = raw
        .get(data_start..data_end)
        .ok_or_else(|| AppError::unprocessable("INVALID_ARCHIVE", "truncated local entry data"))?;
    if crc32_ieee(slice) != expected_crc {
        return Err(AppError::unprocessable(
            "ARCHIVE_CHECKSUM_MISMATCH",
            "zip entry CRC-32 does not match header",
        ));
    }
    Ok(slice.to_vec())
}

fn locate_eocd(raw: &[u8]) -> Result<usize, AppError> {
    if raw.len() < 22 {
        return Err(AppError::unprocessable(
            "INVALID_ARCHIVE",
            "archive shorter than 22-byte PKZIP EOCD record",
        ));
    }
    let max_back = raw.len().min(65_557);
    let min_pos = raw.len().saturating_sub(max_back);
    let mut pos = raw.len().saturating_sub(22);
    loop {
        if read_u32_le(raw, pos).ok() == Some(ZIP_EOCD_SIG) {
            return Ok(pos);
        }
        if pos <= min_pos {
            break;
        }
        pos = pos.saturating_sub(1);
    }
    Err(AppError::unprocessable(
        "INVALID_ARCHIVE",
        "PKZIP End-of-Central-Directory signature not found",
    ))
}

fn read_u16_le(raw: &[u8], offset: usize) -> Result<u16, AppError> {
    let slice = raw
        .get(offset..offset.saturating_add(2))
        .ok_or_else(|| AppError::unprocessable("INVALID_ARCHIVE", "unexpected EOF reading u16"))?;
    let arr: [u8; 2] = slice
        .try_into()
        .map_err(|_| AppError::unprocessable("INVALID_ARCHIVE", "u16 slice conversion failed"))?;
    Ok(u16::from_le_bytes(arr))
}

fn read_u32_le(raw: &[u8], offset: usize) -> Result<u32, AppError> {
    let slice = raw
        .get(offset..offset.saturating_add(4))
        .ok_or_else(|| AppError::unprocessable("INVALID_ARCHIVE", "unexpected EOF reading u32"))?;
    let arr: [u8; 4] = slice
        .try_into()
        .map_err(|_| AppError::unprocessable("INVALID_ARCHIVE", "u32 slice conversion failed"))?;
    Ok(u32::from_le_bytes(arr))
}

fn validate_archive_entry_path(path: &str) -> Result<(), AppError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(AppError::unprocessable(
            "INVALID_ARCHIVE",
            format!("unsafe archive entry path '{path}'"),
        ));
    }
    Ok(())
}

/// Scans a JSON value recursively for forbidden credential field names or secret token prefixes
/// (`password`, `client_secret`, `private_key`, `secret_key`, `sk-`, `axp_`, `axe_`, `axs_`, `Bearer `).
///
/// # Errors
/// Returns [`PackExportError::SecretLeakGuardTripped`] immediately upon matching any secret indicator.
pub fn scan_json_for_secret_leak(
    file_path: &str,
    value: &serde_json::Value,
) -> Result<(), PackExportError> {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                let lower_key = k.to_ascii_lowercase();
                if matches!(
                    lower_key.as_str(),
                    "password"
                        | "passwd"
                        | "client_secret"
                        | "private_key"
                        | "secret_key"
                        | "api_key"
                        | "ciphertext"
                ) && !v.is_null()
                    && v.as_str() != Some("")
                {
                    return Err(PackExportError::SecretLeakGuardTripped(format!(
                        "forbidden credential key '{k}' detected in '{file_path}'"
                    )));
                }
                scan_json_for_secret_leak(file_path, v)?;
            }
            Ok(())
        }
        serde_json::Value::Array(items) => {
            for item in items {
                scan_json_for_secret_leak(file_path, item)?;
            }
            Ok(())
        }
        serde_json::Value::String(s) => scan_string_literal_for_secret(file_path, s),
        _ => Ok(()),
    }
}

fn scan_string_literal_for_secret(file_path: &str, text: &str) -> Result<(), PackExportError> {
    let trimmed = text.trim();
    let lower = trimmed.to_ascii_lowercase();
    for forbidden_prefix in ["sk-", "axp_", "axe_", "axs_", "bearer "] {
        if lower.starts_with(forbidden_prefix) || lower.contains(&format!(" {forbidden_prefix}")) {
            return Err(PackExportError::SecretLeakGuardTripped(format!(
                "forbidden secret token literal ('{forbidden_prefix}...') detected in '{file_path}'"
            )));
        }
    }
    if lower.contains("-----begin ") && lower.contains("private key-----") {
        return Err(PackExportError::SecretLeakGuardTripped(format!(
            "PEM private key block detected in '{file_path}'"
        )));
    }
    Ok(())
}

/// Collects all assets belonging to `req.subgraph_slug`, replaces every connection UUID with symbolic
/// `PackConnectionSlotSpec` entries, runs the zero-secret guard, and builds a `.axpack.zip` archive.
///
/// # Errors
/// Returns [`PackExportError::SecretLeakGuardTripped`] if any entry trips the secret scanner, or
/// [`PackExportError::Domain`] (`404 SUBGRAPH_NOT_FOUND`, DB errors, or invalid `AXPOINT_MASK_KEYS`).
pub async fn export_subgraph_pack<S>(
    store: &S,
    tenant_id: &str,
    viewer_user_id: Uuid,
    req: &PackExportRequest,
) -> Result<ExportedPackArchive, PackExportError>
where
    S: StudioRepository
        + ConnectionRepository
        + DatasetRepository
        + AnalyticsRepository
        + FlowRepository
        + ViewRepository
        + AgentRepository
        + GraphStorePort
        + Sync,
{
    export_subgraph_pack_inner(store, tenant_id, viewer_user_id, req, None).await
}

/// Same as [`export_subgraph_pack`] using an explicitly injected [`MaskKeyRing`].
///
/// # Errors
/// Returns [`PackExportError::SecretLeakGuardTripped`] if any entry trips the secret scanner, or
/// [`PackExportError::Domain`] (`404 SUBGRAPH_NOT_FOUND`, DB errors).
pub async fn export_subgraph_pack_with_keys<S>(
    store: &S,
    tenant_id: &str,
    viewer_user_id: Uuid,
    req: &PackExportRequest,
    mask_keys: &MaskKeyRing,
) -> Result<ExportedPackArchive, PackExportError>
where
    S: StudioRepository
        + ConnectionRepository
        + DatasetRepository
        + AnalyticsRepository
        + FlowRepository
        + ViewRepository
        + AgentRepository
        + GraphStorePort
        + Sync,
{
    export_subgraph_pack_inner(store, tenant_id, viewer_user_id, req, Some(mask_keys)).await
}

async fn export_subgraph_pack_inner<S>(
    store: &S,
    tenant_id: &str,
    viewer_user_id: Uuid,
    req: &PackExportRequest,
    mask_keys: Option<&MaskKeyRing>,
) -> Result<ExportedPackArchive, PackExportError>
where
    S: StudioRepository
        + ConnectionRepository
        + DatasetRepository
        + AnalyticsRepository
        + FlowRepository
        + ViewRepository
        + AgentRepository
        + GraphStorePort
        + Sync,
{
    let slug = req.subgraph_slug.trim();
    if slug.is_empty() {
        return Err(AppError::bad("INVALID_ARGUMENT", "subgraph_slug cannot be empty").into());
    }
    let (mut schema_doc, schema_version) =
        load_subgraph_schema_for_export(store, tenant_id, slug).await?;
    let (slots, slot_mappings) =
        strip_connections_to_slots(store, tenant_id, &mut schema_doc).await?;

    let mut raw_files: Vec<(String, serde_json::Value)> = Vec::new();
    raw_files.push((
        String::from("schema.json"),
        to_json(&schema_doc, "schema.json")?,
    ));
    raw_files.push((
        String::from("mappings.json"),
        to_json(&slot_mappings, "mappings.json")?,
    ));

    collect_analytics_and_flow_files(store, tenant_id, viewer_user_id, &mut raw_files).await?;
    collect_view_and_agent_files(store, tenant_id, viewer_user_id, slug, &mut raw_files).await?;

    if req.include_sample_rows {
        let max_rows = req.max_sample_rows.clamp(1, 5_000);
        let samples =
            collect_masked_sample_nodes(store, tenant_id, slug, &schema_doc, max_rows, mask_keys)
                .await?;
        raw_files.push((
            String::from("samples/nodes.json"),
            to_json(&samples, "samples/nodes.json")?,
        ));
    }

    let mut encoded_entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(raw_files.len() + 1);
    let mut manifest_files: Vec<PackArchiveFileEntry> = Vec::with_capacity(raw_files.len());

    for (rel_path, json_val) in &raw_files {
        scan_json_for_secret_leak(rel_path, json_val)?;
        let pretty = serde_json::to_vec_pretty(json_val)
            .map_err(|e| AppError::Config(format!("serialize {rel_path}: {e}")))?;
        manifest_files.push(PackArchiveFileEntry {
            path: rel_path.clone(),
            sha256: sha256_hex_bytes(&pretty),
            bytes: pretty.len(),
        });
        encoded_entries.push((rel_path.clone(), pretty));
    }

    let manifest = PackArchiveManifest {
        format_version: 1,
        subgraph_slug: String::from(slug),
        schema_version,
        exported_at: Utc::now(),
        connection_slots: slots,
        files: manifest_files,
    };
    let manifest_val = to_json(&manifest, "manifest.json")?;
    scan_json_for_secret_leak("manifest.json", &manifest_val)?;
    let manifest_bytes = serde_json::to_vec_pretty(&manifest_val)
        .map_err(|e| AppError::Config(format!("serialize manifest.json: {e}")))?;
    encoded_entries.insert(0, (String::from("manifest.json"), manifest_bytes));

    let zip_bytes = write_stored_zip(&encoded_entries)?;
    let archive_sha256 = sha256_hex_bytes(&zip_bytes);
    let ver_tag = schema_version.max(1);
    let filename = format!("{slug}-v{ver_tag}.axpack.zip");

    Ok(ExportedPackArchive {
        filename,
        manifest,
        zip_bytes,
        archive_sha256,
    })
}

fn to_json<T: Serialize>(val: &T, label: &str) -> Result<serde_json::Value, AppError> {
    serde_json::to_value(val).map_err(|e| AppError::Config(format!("encode {label} JSON: {e}")))
}

async fn load_subgraph_schema_for_export<S: StudioRepository + ?Sized>(
    store: &S,
    tenant_id: &str,
    slug: &str,
) -> Result<(SchemaDoc, i32), AppError> {
    if slug != "main" {
        let subgraphs = store.list_subgraphs(tenant_id).await?;
        if !subgraphs.iter().any(|sg| sg.slug == slug) {
            return Err(AppError::NotFound("SUBGRAPH_NOT_FOUND"));
        }
    }
    let published = store.get_published_schema(tenant_id, slug).await?;
    if published.version > 0 || !published.doc.node_types.is_empty() {
        return Ok((published.doc, published.version));
    }
    let drafts = store.list_drafts(tenant_id, slug, None).await?;
    if let Some(first_draft) = drafts.into_iter().next() {
        return Ok((first_draft.schema_doc, 0));
    }
    Ok((published.doc, published.version))
}

async fn strip_connections_to_slots<S>(
    store: &S,
    tenant_id: &str,
    schema_doc: &mut SchemaDoc,
) -> Result<(Vec<PackConnectionSlotSpec>, Vec<SlotAnnotatedMapping>), AppError>
where
    S: ConnectionRepository + DatasetRepository + ?Sized,
{
    // Note: Only `Connection` metadata (`connector_type`) is read; `ds_credentials` is NEVER unsealed or read.
    let conn_types: BTreeMap<Uuid, String> = store
        .list_connections(tenant_id)
        .await?
        .into_iter()
        .map(|(c, _)| (c.id, String::from(c.connector_type.as_str())))
        .collect();

    let ds_page = store
        .list_datasets(
            tenant_id,
            DatasetListQuery {
                limit: Some(500),
                ..DatasetListQuery::default()
            },
        )
        .await?;
    let ds_conn_map: BTreeMap<String, Option<Uuid>> = ds_page
        .items
        .into_iter()
        .map(|d| (d.name, d.connection_id))
        .collect();

    let mut slot_by_conn: BTreeMap<Uuid, (String, String, BTreeSet<String>)> = BTreeMap::new();
    let mut annotated = Vec::with_capacity(schema_doc.mappings.len());

    for mapping in &mut schema_doc.mappings {
        let conn_opt = mapping
            .live_connection_id
            .or_else(|| ds_conn_map.get(&mapping.dataset).copied().flatten());
        mapping.live_connection_id = None;

        let slot_name = if let Some(cid) = conn_opt {
            let next_idx = slot_by_conn.len().saturating_add(1);
            let ctype = conn_types
                .get(&cid)
                .cloned()
                .unwrap_or_else(|| String::from("POSTGRES"));
            let entry = slot_by_conn
                .entry(cid)
                .or_insert_with(|| (format!("slot_{next_idx}"), ctype, BTreeSet::new()));
            let table_ref = mapping
                .live_object_ref
                .clone()
                .unwrap_or_else(|| mapping.dataset.clone());
            if !table_ref.is_empty() {
                entry.2.insert(table_ref);
            }
            Some(entry.0.clone())
        } else {
            None
        };

        annotated.push(SlotAnnotatedMapping {
            slot_name,
            mapping: mapping.clone(),
        });
    }

    let slots = slot_by_conn
        .into_values()
        .map(
            |(slot_name, connector_type, tables)| PackConnectionSlotSpec {
                slot_name,
                connector_type,
                required_tables: tables.into_iter().collect(),
            },
        )
        .collect();
    Ok((slots, annotated))
}

async fn collect_analytics_and_flow_files<S>(
    store: &S,
    tenant_id: &str,
    viewer_user_id: Uuid,
    out: &mut Vec<(String, serde_json::Value)>,
) -> Result<(), AppError>
where
    S: AnalyticsRepository + FlowRepository + ?Sized,
{
    let metrics = store.list_metrics(tenant_id).await?;
    let saved_queries = store
        .list_saved_queries(tenant_id, viewer_user_id, true)
        .await?;
    let data_apis = store.list_data_apis(tenant_id).await?;
    let flows = store
        .list_flows(
            tenant_id,
            axpoint_domain::flow::FlowListQuery {
                q: None,
                limit: Some(200),
                cursor: None,
            },
        )
        .await?
        .items;

    out.push((
        String::from("analytics/metrics.json"),
        to_json(&metrics, "analytics/metrics.json")?,
    ));
    out.push((
        String::from("analytics/saved_queries.json"),
        to_json(&saved_queries, "analytics/saved_queries.json")?,
    ));
    out.push((
        String::from("analytics/data_apis.json"),
        to_json(&data_apis, "analytics/data_apis.json")?,
    ));
    out.push((
        String::from("flows/flows.json"),
        to_json(&flows, "flows/flows.json")?,
    ));
    Ok(())
}

async fn collect_view_and_agent_files<S>(
    store: &S,
    tenant_id: &str,
    viewer_user_id: Uuid,
    subgraph_slug: &str,
    out: &mut Vec<(String, serde_json::Value)>,
) -> Result<(), AppError>
where
    S: ViewRepository + AgentRepository + StudioRepository + ?Sized,
{
    let charts = store
        .list_saved_charts(
            tenant_id,
            viewer_user_id,
            true,
            SimplePageQuery {
                limit: Some(200),
                cursor: None,
            },
        )
        .await
        .map_or_else(|_| Vec::new(), |p| p.items);
    let dash_list = store
        .list_dashboards(
            tenant_id,
            false,
            SimplePageQuery {
                limit: Some(100),
                cursor: None,
            },
        )
        .await?
        .items;

    let mut bundled_dashboards = Vec::with_capacity(dash_list.len());
    for d in dash_list {
        if let Some(detail) = store.get_dashboard(tenant_id, d.id, false).await? {
            bundled_dashboards.push(to_bundled_dashboard(detail));
        }
    }

    let agents: Vec<BundledAgent> = store
        .list_agents(tenant_id)
        .await?
        .into_iter()
        .map(|a: AgentRecord| {
            let mut clean_spec = a.spec;
            clean_spec.provider_id = None;
            clean_spec
                .tools
                .retain(|t| matches!(t, axpoint_domain::agent::ToolRef::Builtin { .. }));
            BundledAgent {
                name: a.name,
                description: a.description,
                spec: clean_spec,
            }
        })
        .collect();

    let competency_questions: Vec<CompetencyQuestionSpec> = store
        .get_competency_suite(tenant_id, subgraph_slug)
        .await
        .map_or_default(|s| s.questions);

    out.push((
        String::from("views/charts.json"),
        to_json(&charts, "views/charts.json")?,
    ));
    out.push((
        String::from("views/dashboards.json"),
        to_json(&bundled_dashboards, "views/dashboards.json")?,
    ));
    out.push((
        String::from("agents/agents.json"),
        to_json(&agents, "agents/agents.json")?,
    ));
    out.push((
        String::from("competency_suites.json"),
        to_json(&competency_questions, "competency_suites.json")?,
    ));
    Ok(())
}

fn to_bundled_dashboard(detail: axpoint_domain::view::DashboardDetail) -> BundledDashboard {
    let widgets = detail
        .widgets
        .into_iter()
        .map(|w: WidgetRecord| BundledWidget {
            widget_kind: w.widget_kind,
            title: w.title,
            position: w.position,
            data_source: w.data_source,
            encoding: w.encoding,
            options: w.options,
            drill: w.drill,
            refresh_mode: w.refresh_mode,
            refresh_seconds: w.refresh_seconds,
        })
        .collect();
    BundledDashboard {
        name: detail.dashboard.name,
        slug: detail.dashboard.slug,
        description: detail.dashboard.description,
        filters: detail.dashboard.filters,
        theme: detail.dashboard.theme,
        canvas: detail.dashboard.canvas,
        widgets,
    }
}

async fn collect_masked_sample_nodes<S: GraphStorePort + ?Sized>(
    store: &S,
    tenant_id: &str,
    subgraph_slug: &str,
    schema_doc: &SchemaDoc,
    max_rows: u32,
    mask_keys: Option<&MaskKeyRing>,
) -> Result<Vec<MaskedSampleNode>, AppError> {
    let tenant_key = if let Some(ring) = mask_keys {
        ring.tenant_key(tenant_id)
    } else {
        MaskKeyRing::from_env()?.tenant_key(tenant_id)
    };
    let page = store
        .list_nodes(
            tenant_id,
            NodeListQuery {
                subgraph: Some(String::from(subgraph_slug)),
                limit: Some(max_rows.min(500)),
                reveal_pii: false,
                ..NodeListQuery::default()
            },
        )
        .await?;

    let empty_rules = BTreeMap::new();
    let mut out = Vec::with_capacity(page.items.len());
    for node in page.items {
        let nt_opt = schema_doc
            .node_types
            .iter()
            .find(|n| n.name == node.type_name);
        let mut props = BTreeMap::new();
        for (k, v) in node.properties {
            if k.starts_with("__") {
                continue;
            }
            let declared_cat = nt_opt
                .and_then(|nt| {
                    nt.properties
                        .iter()
                        .find(|p| p.kind == PropertyKind::Attribute && p.name == k)
                })
                .map_or(PiiCategory::None, |p| p.pii_category);
            let masked_val = mask_json_sample_value(v, declared_cat, &empty_rules, &tenant_key);
            props.insert(k, masked_val);
        }
        let title_spans = analyze_pii_local(&node.title);
        let masked_title = mask_text_spans(&node.title, &title_spans, &empty_rules, &tenant_key);
        out.push(MaskedSampleNode {
            type_name: node.type_name,
            node_key: node.node_key,
            title: masked_title,
            properties: props,
            metrics: node.metrics,
        });
    }
    Ok(out)
}

fn mask_json_sample_value(
    val: serde_json::Value,
    declared_cat: PiiCategory,
    empty_rules: &BTreeMap<PiiCategory, MaskRule>,
    tenant_key: &[u8; 32],
) -> serde_json::Value {
    if declared_cat != PiiCategory::None {
        let raw = match &val {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let rule = MaskRule::from_pii_category(declared_cat);
        return serde_json::Value::String(apply_mask_rule(rule, &raw, tenant_key));
    }
    match val {
        serde_json::Value::String(s) => {
            let spans = analyze_pii_local(&s);
            if spans.is_empty() {
                serde_json::Value::String(s)
            } else {
                serde_json::Value::String(mask_text_spans(&s, &spans, empty_rules, tenant_key))
            }
        }
        other => other,
    }
}

/// Decodes and verifies a `.axpack.zip` archive, returning `(PackArchiveManifest, files_map)`.
///
/// # Errors
/// - [`AppError::PayloadTooLarge`] (`"ARCHIVE_BOMB"`) when size exceeds `50 MiB`;
/// - [`AppError::Unprocessable`] (`"ARCHIVE_CHECKSUM_MISMATCH"` or `"INVALID_ARCHIVE"`) on tamper or missing files.
pub fn verify_and_unpack_archive(
    raw_zip: &[u8],
) -> Result<(PackArchiveManifest, BTreeMap<String, Vec<u8>>), AppError> {
    if raw_zip.len() > MAX_PACK_ARCHIVE_BYTES {
        return Err(AppError::PayloadTooLarge("ARCHIVE_BOMB"));
    }
    let files = read_stored_zip(raw_zip)?;
    let manifest_bytes = files
        .get("manifest.json")
        .ok_or_else(|| AppError::unprocessable("INVALID_ARCHIVE", "missing manifest.json"))?;
    let manifest: PackArchiveManifest = serde_json::from_slice(manifest_bytes).map_err(|e| {
        AppError::unprocessable("INVALID_ARCHIVE", format!("malformed manifest.json: {e}"))
    })?;

    for entry in &manifest.files {
        let actual = files.get(&entry.path).ok_or_else(|| {
            AppError::unprocessable(
                "ARCHIVE_CHECKSUM_MISMATCH",
                format!("manifest file '{}' is missing from archive", entry.path),
            )
        })?;
        if actual.len() != entry.bytes {
            return Err(AppError::unprocessable(
                "ARCHIVE_CHECKSUM_MISMATCH",
                format!(
                    "byte length mismatch for '{}': expected {}, got {}",
                    entry.path,
                    entry.bytes,
                    actual.len()
                ),
            ));
        }
        let digest = sha256_hex_bytes(actual);
        if !digest.eq_ignore_ascii_case(entry.sha256.trim()) {
            return Err(AppError::unprocessable(
                "ARCHIVE_CHECKSUM_MISMATCH",
                format!(
                    "SHA-256 mismatch for '{}': expected {}, got {digest}",
                    entry.path, entry.sha256
                ),
            ));
        }
    }
    Ok((manifest, files))
}

/// Validates and plans or imports a `.axpack.zip` archive into `req.target_subgraph_slug` (`04-STEP44` §44.0).
///
/// # Errors
/// Returns `413 ARCHIVE_BOMB`, `422 ARCHIVE_CHECKSUM_MISMATCH`, `400 INVALID_ARGUMENT`, or storage errors.
pub async fn import_subgraph_pack<S>(
    store: &S,
    tenant_id: &str,
    actor: Option<Uuid>,
    req: &PackImportRequest,
) -> Result<PackImportResponse, AppError>
where
    S: StudioRepository
        + DatasetRepository
        + AnalyticsRepository
        + FlowRepository
        + ViewRepository
        + AgentRepository
        + Sync,
{
    let target_slug = req.target_subgraph_slug.trim();
    validate_target_subgraph_slug(target_slug)?;

    // Fast Base64 length guard before allocating decoded bytes (`4/3 * 50 MiB` ~= `67 MiB`).
    if req.archive_base64.len()
        > (MAX_PACK_ARCHIVE_BYTES / 3)
            .saturating_mul(4)
            .saturating_add(1024)
    {
        return Err(AppError::PayloadTooLarge("ARCHIVE_BOMB"));
    }
    let raw_bytes = BASE64_STD
        .decode(req.archive_base64.trim())
        .map_err(|e| AppError::bad("INVALID_ARGUMENT", format!("invalid archive_base64: {e}")))?;

    import_subgraph_pack_bytes(
        store,
        tenant_id,
        actor,
        &raw_bytes,
        target_slug,
        req.dry_run,
    )
    .await
}

/// Verifies and imports raw `.axpack.zip` bytes into `target_slug` (used by both `/templates/import` and Registry `APP_PACK` cloning).
///
/// # Errors
/// Propagates archive verification, validation, or repository errors.
pub async fn import_subgraph_pack_bytes<S>(
    store: &S,
    tenant_id: &str,
    actor: Option<Uuid>,
    raw_zip: &[u8],
    target_slug: &str,
    dry_run: bool,
) -> Result<PackImportResponse, AppError>
where
    S: StudioRepository
        + DatasetRepository
        + AnalyticsRepository
        + FlowRepository
        + ViewRepository
        + AgentRepository
        + Sync,
{
    validate_target_subgraph_slug(target_slug)?;
    let (manifest, files) = verify_and_unpack_archive(raw_zip)?;

    let schema_doc: SchemaDoc = parse_opt_json(&files, "schema.json")?.unwrap_or_default();
    let metrics: Vec<MetricDef> =
        parse_opt_json(&files, "analytics/metrics.json")?.unwrap_or_default();
    let saved_queries: Vec<SavedQuery> =
        parse_opt_json(&files, "analytics/saved_queries.json")?.unwrap_or_default();
    let data_apis: Vec<DataApiEndpoint> =
        parse_opt_json(&files, "analytics/data_apis.json")?.unwrap_or_default();
    let flows: Vec<AxFlowDef> = parse_opt_json(&files, "flows/flows.json")?.unwrap_or_default();
    let charts: Vec<SavedChartRecord> =
        parse_opt_json(&files, "views/charts.json")?.unwrap_or_default();
    let dashboards: Vec<BundledDashboard> =
        parse_opt_json(&files, "views/dashboards.json")?.unwrap_or_default();
    let agents: Vec<BundledAgent> =
        parse_opt_json(&files, "agents/agents.json")?.unwrap_or_default();
    let competency: Vec<CompetencyQuestionSpec> =
        parse_opt_json(&files, "competency_suites.json")?.unwrap_or_default();

    let summary = PackImportResponse {
        dry_run,
        target_subgraph_slug: String::from(target_slug),
        manifest,
        node_types_count: schema_doc.node_types.len(),
        edge_types_count: schema_doc.edge_types.len(),
        mappings_count: schema_doc.mappings.len(),
        analytics_assets_count: metrics
            .len()
            .saturating_add(saved_queries.len())
            .saturating_add(data_apis.len()),
        flows_count: flows.len(),
        views_count: charts.len().saturating_add(dashboards.len()),
        agents_count: agents.len(),
    };

    if dry_run {
        return Ok(summary);
    }

    let created_new_subgraph = ensure_target_subgraph(store, tenant_id, actor, target_slug).await?;
    apply_schema_and_competency(
        store,
        tenant_id,
        actor,
        target_slug,
        schema_doc,
        competency,
        created_new_subgraph,
    )
    .await?;
    apply_analytics_and_flows(
        store,
        tenant_id,
        actor,
        target_slug,
        &saved_queries,
        &data_apis,
        &flows,
    )
    .await?;
    apply_views_and_agents(
        store,
        tenant_id,
        actor,
        target_slug,
        &charts,
        &dashboards,
        &agents,
    )
    .await?;

    Ok(summary)
}

fn parse_opt_json<T: serde::de::DeserializeOwned>(
    files: &BTreeMap<String, Vec<u8>>,
    path: &str,
) -> Result<Option<T>, AppError> {
    let Some(bytes) = files.get(path) else {
        return Ok(None);
    };
    let parsed = serde_json::from_slice::<T>(bytes)
        .map_err(|e| AppError::unprocessable("INVALID_ARCHIVE", format!("invalid {path}: {e}")))?;
    Ok(Some(parsed))
}

fn validate_target_subgraph_slug(slug: &str) -> Result<(), AppError> {
    let bytes = slug.as_bytes();
    let Some(&first) = bytes.first() else {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            "target_subgraph_slug cannot be empty",
        ));
    };
    if bytes.len() > 63
        || !first.is_ascii_lowercase()
        || !bytes
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(AppError::bad(
            "INVALID_ARGUMENT",
            format!("invalid target_subgraph_slug '{slug}'"),
        ));
    }
    Ok(())
}

async fn ensure_target_subgraph<S: StudioRepository + ?Sized>(
    store: &S,
    tenant_id: &str,
    actor: Option<Uuid>,
    target_slug: &str,
) -> Result<bool, AppError> {
    if target_slug == "main" {
        return Ok(false);
    }
    let existing = store.list_subgraphs(tenant_id).await?;
    if existing.iter().any(|sg| sg.slug == target_slug) {
        return Ok(false);
    }
    let _created = store
        .create_subgraph(
            tenant_id,
            actor,
            CreateSubgraphRequest {
                slug: String::from(target_slug),
                display_name: format!("Imported Pack ({target_slug})"),
                description: String::from("Isolated subgraph imported from .axpack.zip"),
                owner_dept: String::from("default"),
                seed_from_main: false,
                seed_node_types: None,
                is_dev_sandbox: true,
                source_template_id: Some(String::from("axpack_import")),
            },
        )
        .await?;
    Ok(true)
}

async fn apply_schema_and_competency<S: StudioRepository + ?Sized>(
    store: &S,
    tenant_id: &str,
    actor: Option<Uuid>,
    target_slug: &str,
    schema_doc: SchemaDoc,
    competency: Vec<CompetencyQuestionSpec>,
    publish_if_fresh: bool,
) -> Result<(), AppError> {
    let draft = store
        .create_draft(
            tenant_id,
            target_slug,
            actor,
            CreateDraftRequest {
                subgraph_slug: Some(String::from(target_slug)),
                title: format!("Pack Import ({target_slug})"),
                schema_doc,
                base_version: None,
                source: Some(DraftSource::Template),
                ai_context: None,
            },
        )
        .await?;

    if publish_if_fresh
        && let Err(err) = store
            .publish_draft(
                tenant_id,
                draft.id,
                actor,
                PublishDraftRequest {
                    change_summary: String::from(
                        "Initial schema published from .axpack.zip import",
                    ),
                    force: true,
                    cascade: false,
                },
            )
            .await
    {
        tracing::warn!(
            tenant_id,
            target_slug,
            error = %err,
            "imported pack schema retained as DRAFT (auto-publish skipped)"
        );
    }

    if !competency.is_empty()
        && let Err(err) = store
            .upsert_competency_suite(
                tenant_id,
                target_slug,
                actor,
                UpsertCompetencySuiteRequest {
                    questions: competency,
                },
            )
            .await
    {
        tracing::warn!(tenant_id, target_slug, error = %err, "competency suite import skipped");
    }
    Ok(())
}

async fn apply_analytics_and_flows<S>(
    store: &S,
    tenant_id: &str,
    actor: Option<Uuid>,
    target_slug: &str,
    saved_queries: &[SavedQuery],
    data_apis: &[DataApiEndpoint],
    flows: &[AxFlowDef],
) -> Result<(), AppError>
where
    S: AnalyticsRepository + FlowRepository + ?Sized,
{
    let viewer = actor.unwrap_or_else(Uuid::nil);
    let existing_sq: BTreeSet<String> = store
        .list_saved_queries(tenant_id, viewer, true)
        .await?
        .into_iter()
        .map(|s| s.name)
        .collect();
    for sq in saved_queries {
        let name = disambiguate_name(&sq.name, target_slug, &existing_sq);
        if existing_sq.contains(&name) {
            continue;
        }
        if let Err(err) = store
            .create_saved_query(
                tenant_id,
                actor,
                CreateSavedQueryRequest {
                    name,
                    kind: sq.kind,
                    spec: sq.spec.clone(),
                    parameters: sq.parameters.clone(),
                    shared: sq.shared,
                },
            )
            .await
        {
            tracing::warn!(error = %err, "saved query import skipped");
        }
    }

    let existing_apis: BTreeSet<String> = store
        .list_data_apis(tenant_id)
        .await?
        .into_iter()
        .map(|a| a.slug)
        .collect();
    for api in data_apis {
        let slug = disambiguate_slug(&api.slug, target_slug, &existing_apis);
        if existing_apis.contains(&slug) {
            continue;
        }
        if let Err(err) = store
            .create_data_api(
                tenant_id,
                actor,
                CreateDataApiRequest {
                    slug,
                    name: format!("{} ({target_slug})", api.name),
                    description: api.description.clone(),
                    sql_template: api.sql_template.clone(),
                    params_schema: api.params_schema.clone(),
                    rate_limit_rpm: api.rate_limit_rpm,
                    max_rows: api.max_rows,
                    enabled: false,
                },
            )
            .await
        {
            tracing::warn!(error = %err, "data api import skipped");
        }
    }

    import_bundled_flows(store, tenant_id, actor, target_slug, flows).await
}

async fn import_bundled_flows<S: FlowRepository + ?Sized>(
    store: &S,
    tenant_id: &str,
    actor: Option<Uuid>,
    target_slug: &str,
    flows: &[AxFlowDef],
) -> Result<(), AppError> {
    let existing_flows: BTreeSet<String> = store
        .list_flows(
            tenant_id,
            axpoint_domain::flow::FlowListQuery {
                q: None,
                limit: Some(200),
                cursor: None,
            },
        )
        .await?
        .items
        .into_iter()
        .map(|f| f.name)
        .collect();
    for fl in flows {
        let name = disambiguate_name(&fl.name, target_slug, &existing_flows);
        if existing_flows.contains(&name) {
            continue;
        }
        if let Err(err) = store
            .create_flow(
                tenant_id,
                actor,
                CreateAxFlowRequest {
                    name,
                    description: fl.description.clone(),
                    slug: None,
                    nodes: fl.nodes.clone(),
                    edges: fl.edges.clone(),
                    trigger_cfg: fl.trigger_cfg.clone(),
                    steps: None,
                },
            )
            .await
        {
            tracing::warn!(error = %err, "flow draft import skipped");
        }
    }
    Ok(())
}

async fn apply_views_and_agents<S>(
    store: &S,
    tenant_id: &str,
    actor: Option<Uuid>,
    target_slug: &str,
    charts: &[SavedChartRecord],
    dashboards: &[BundledDashboard],
    agents: &[BundledAgent],
) -> Result<(), AppError>
where
    S: ViewRepository + AgentRepository + ?Sized,
{
    let viewer = actor.unwrap_or_else(Uuid::nil);
    let existing_charts: BTreeSet<String> = store
        .list_saved_charts(
            tenant_id,
            viewer,
            true,
            SimplePageQuery {
                limit: Some(200),
                cursor: None,
            },
        )
        .await
        .map_or_else(|_| Vec::new(), |p| p.items)
        .into_iter()
        .map(|c| c.name)
        .collect();
    for ch in charts {
        let name = disambiguate_name(&ch.name, target_slug, &existing_charts);
        if existing_charts.contains(&name) {
            continue;
        }
        if let Err(err) = store
            .create_saved_chart(
                tenant_id,
                actor,
                "default",
                SaveChartRequest {
                    name,
                    description: ch.description.clone(),
                    widget_kind: ch.widget_kind,
                    data_source: ch.data_source.clone(),
                    encoding: ch.encoding.clone(),
                    options: ch.options.clone(),
                    sensitivity: ch.sensitivity,
                    shared: ch.shared,
                },
            )
            .await
        {
            tracing::warn!(error = %err, "saved chart import skipped");
        }
    }

    import_bundled_dashboards(store, tenant_id, actor, target_slug, dashboards).await?;
    import_bundled_agents(store, tenant_id, actor, target_slug, agents).await?;
    Ok(())
}

async fn import_bundled_dashboards<S: ViewRepository + ?Sized>(
    store: &S,
    tenant_id: &str,
    actor: Option<Uuid>,
    target_slug: &str,
    dashboards: &[BundledDashboard],
) -> Result<(), AppError> {
    let existing_slugs: BTreeSet<String> = store
        .list_dashboards(
            tenant_id,
            false,
            SimplePageQuery {
                limit: Some(200),
                cursor: None,
            },
        )
        .await?
        .items
        .into_iter()
        .map(|d| d.slug)
        .collect();

    for dash in dashboards {
        let slug = disambiguate_dashboard_slug(&dash.slug, target_slug, &existing_slugs);
        if existing_slugs.contains(&slug) {
            continue;
        }
        let name = if target_slug == "main" {
            dash.name.clone()
        } else {
            format!("{} ({target_slug})", dash.name)
        };
        let created = match store
            .create_dashboard(
                tenant_id,
                actor,
                CreateDashboardRequest {
                    name,
                    slug,
                    description: dash.description.clone(),
                    filters: dash.filters.clone(),
                    theme: dash.theme,
                    canvas: dash.canvas.clone(),
                    zone_layout: Some(dash.canvas.zone_layout),
                },
            )
            .await
        {
            Ok(d) => d,
            Err(err) => {
                tracing::warn!(error = %err, "dashboard draft import skipped");
                continue;
            }
        };
        for w in &dash.widgets {
            if let Err(err) = store
                .create_widget(
                    tenant_id,
                    CreateWidgetRecordParams {
                        dashboard_id: created.dashboard.id,
                        widget_kind: w.widget_kind,
                        title: w.title.clone(),
                        position: w.position.clone(),
                        data_source: w.data_source.clone(),
                        encoding: w.encoding.clone(),
                        options: w.options.clone(),
                        drill: w.drill.clone(),
                        refresh_mode: w.refresh_mode,
                        refresh_seconds: w.refresh_seconds.clamp(5, 86_400),
                        deps: WidgetDeps::default(),
                    },
                )
                .await
            {
                tracing::warn!(error = %err, "dashboard widget import skipped");
            }
        }
    }
    Ok(())
}

async fn import_bundled_agents<S: AgentRepository + ?Sized>(
    store: &S,
    tenant_id: &str,
    actor: Option<Uuid>,
    target_slug: &str,
    agents: &[BundledAgent],
) -> Result<(), AppError> {
    let existing_names: BTreeSet<String> = store
        .list_agents(tenant_id)
        .await?
        .into_iter()
        .map(|a| a.name)
        .collect();
    for ag in agents {
        let name = disambiguate_name(&ag.name, target_slug, &existing_names);
        if existing_names.contains(&name) {
            continue;
        }
        if let Err(err) = store
            .create_agent(
                tenant_id,
                actor,
                CreateAgentRequest {
                    name,
                    description: ag.description.clone(),
                    spec: ag.spec.clone(),
                },
            )
            .await
        {
            tracing::warn!(error = %err, "agent draft import skipped");
        }
    }
    Ok(())
}

fn disambiguate_name(base: &str, target_slug: &str, existing: &BTreeSet<String>) -> String {
    if !existing.contains(base) {
        return String::from(base);
    }
    let candidate = format!("{base}_{target_slug}");
    let truncated: String = candidate.chars().take(63).collect();
    truncated
}

fn disambiguate_slug(base: &str, target_slug: &str, existing: &BTreeSet<String>) -> String {
    if !existing.contains(base) {
        return String::from(base);
    }
    let clean_target = target_slug.replace('_', "-");
    let candidate = format!("{base}-{clean_target}");
    candidate
        .chars()
        .take(62)
        .collect::<String>()
        .trim_end_matches('-')
        .to_owned()
}

fn disambiguate_dashboard_slug(
    base: &str,
    target_slug: &str,
    existing: &BTreeSet<String>,
) -> String {
    let clean_base: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed_base = clean_base.trim_matches('-');
    let seed = if trimmed_base.is_empty() {
        "imported-dash"
    } else {
        trimmed_base
    };
    if !existing.contains(seed) {
        return String::from(seed);
    }
    let clean_target = target_slug.replace('_', "-");
    format!("{seed}-{clean_target}")
        .chars()
        .take(62)
        .collect::<String>()
        .trim_end_matches('-')
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_ieee_matches_standard_check_vector() {
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn stored_zip_round_trips_and_detects_checksum_tamper() {
        let entries = vec![
            (
                String::from("manifest.json"),
                serde_json::to_vec(&PackArchiveManifest {
                    format_version: 1,
                    subgraph_slug: String::from("fin_risk"),
                    schema_version: 2,
                    exported_at: Utc::now(),
                    connection_slots: Vec::new(),
                    files: vec![PackArchiveFileEntry {
                        path: String::from("schema.json"),
                        sha256: sha256_hex_bytes(b"{}"),
                        bytes: 2,
                    }],
                })
                .unwrap_or_default(),
            ),
            (String::from("schema.json"), b"{}".to_vec()),
        ];

        let zip = write_stored_zip(&entries);
        assert!(zip.is_ok());
        let raw = zip.unwrap_or_default();
        let unpacked = verify_and_unpack_archive(&raw);
        assert!(unpacked.is_ok());

        // Flip a byte inside schema.json payload to verify tamper rejection (`ARCHIVE_CHECKSUM_MISMATCH`).
        let mut tampered = raw;
        if let Some(pos) = tampered.windows(2).rposition(|w| w == b"{}")
            && let Some(slot) = tampered.get_mut(pos)
        {
            *slot = b'[';
        }
        let err = verify_and_unpack_archive(&tampered);
        assert!(err.is_err());
        if let Err(e) = err {
            assert_eq!(e.error_code(), "ARCHIVE_CHECKSUM_MISMATCH");
        }
    }

    #[test]
    fn secret_leak_scanner_rejects_credential_keys_and_token_prefixes() {
        let leaked_key = serde_json::json!({
            "config": { "client_secret": "s3cr3t" }
        });
        assert!(matches!(
            scan_json_for_secret_leak("mappings.json", &leaked_key),
            Err(PackExportError::SecretLeakGuardTripped(_))
        ));

        let leaked_tok = serde_json::json!({
            "header": "Bearer axp_deadbeef_1234567890"
        });
        assert!(matches!(
            scan_json_for_secret_leak("flows/flows.json", &leaked_tok),
            Err(PackExportError::SecretLeakGuardTripped(_))
        ));

        let clean = serde_json::json!({
            "slot_name": "slot_1",
            "connector_type": "POSTGRES",
            "required_tables": ["orders"]
        });
        assert!(scan_json_for_secret_leak("manifest.json", &clean).is_ok());
    }
}
